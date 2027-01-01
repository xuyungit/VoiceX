//! Downloaded data is disposable. Re-read and authenticate the exact file at
//! handoff, including after a failed attempt or a long stay on the About page.
use super::{Failure, Package, client};
use std::{
    fs::File,
    io::{Read, Write},
    sync::Arc,
};
use tempfile::TempPath;

pub(super) type Cache = Arc<TempPath>;

const CACHE_DIR: &str = "updater-cache";
const PREFIX: &str = "VoiceX-update-";
const SUFFIX: &str = if cfg!(windows) { ".exe" } else { ".tar.gz" };

// Windows locks a running installer, so dropping TempPath during shutdown
// may leave a file behind. Clean only our own cache after taking the app lock.
pub fn cleanup(root: &std::path::Path) {
    if !root.join(CACHE_DIR).exists() {
        return;
    }
    let Ok(dir) = crate::storage::private_dir(root, CACHE_DIR) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX))
            && entry.file_type().is_ok_and(|t| t.is_file())
            && let Err(e) = std::fs::remove_file(entry.path())
        {
            log::debug!("Update cache cleanup deferred: {:?}", e.kind());
        }
    }
}

pub(super) fn cache(
    root: &std::path::Path,
    package: &Package,
    data: &[u8],
) -> Result<Cache, Failure> {
    client::verify(package, data)?;
    let dir = crate::storage::private_dir(root, CACHE_DIR).map_err(|_| Failure::Disk)?;
    let mut file = tempfile::Builder::new()
        .prefix(PREFIX)
        .suffix(SUFFIX)
        .tempfile_in(dir)
        .map_err(|_| Failure::Disk)?;
    file.write_all(data).map_err(|_| Failure::Disk)?;
    Ok(Arc::new(file.into_temp_path()))
}

pub(super) fn prepare(package: &Package, path: Cache) -> Result<Prepared, Failure> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Keep the installer locked against writes and replacement through CreateProcess.
        options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
    }
    let file = options.open(&*path).map_err(|_| Failure::Cache)?;
    let mut data = Vec::new();
    (&file)
        .take(client::MAX_PACKAGE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| Failure::Cache)?;
    if data.len() > client::MAX_PACKAGE {
        return Err(Failure::Cache);
    }
    client::verify(package, &data)?;
    #[cfg(target_os = "macos")]
    let result = platform::stage(&data, &package.version);
    #[cfg(windows)]
    let result = platform::stage(path, file, &package.version);
    result.map_err(|error| {
        log::error!("Update preparation failed: {error:#}");
        #[cfg(windows)]
        return Failure::Signature;
        #[cfg(target_os = "macos")]
        if error.is::<platform::InvalidBundle>() {
            Failure::Signature
        } else {
            Failure::Install
        }
    })
}

pub use platform::Prepared;

#[cfg(target_os = "macos")]
mod platform {
    use anyhow::{Result, ensure};
    use flate2::read::GzDecoder;
    use semver::Version;
    use std::{
        ffi::CString,
        io,
        os::unix::ffi::OsStrExt,
        path::{Component, Path, PathBuf},
        process::Command,
    };
    use tempfile::TempDir;

    pub struct Prepared {
        stage: TempDir,
        installed: PathBuf,
    }

    fn unpack(bytes: &[u8], dir: &Path) -> Result<()> {
        let mut archive = tar::Archive::new(GzDecoder::new(bytes));
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?;
            ensure!(
                path.starts_with("VoiceX.app")
                    && path.components().all(|c| matches!(c, Component::Normal(_)))
            );
            let kind = entry.header().entry_type();
            ensure!(kind.is_dir() || kind.is_file());
            ensure!(entry.unpack_in(dir)?);
        }
        Ok(())
    }

    #[derive(Debug)]
    pub(super) struct InvalidBundle;
    impl std::fmt::Display for InvalidBundle {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("invalid VoiceX bundle")
        }
    }

    pub(super) fn stage(bytes: &[u8], version: &Version) -> Result<Prepared> {
        let exe = std::env::current_exe()?;
        let installed = exe.ancestors().nth(3).unwrap_or(Path::new(""));
        ensure!(
            installed.is_absolute()
                && installed.ends_with("VoiceX.app")
                && exe == installed.join("Contents/MacOS/VoiceX")
        );
        let stage = tempfile::Builder::new()
            .prefix(".voicex-update-")
            .tempdir_in(installed.parent().unwrap())?;
        unpack(bytes, stage.path())?;
        let bundle = stage.path().join("VoiceX.app");
        validate(&bundle, version).map_err(|e| e.context(InvalidBundle))?;
        Ok(Prepared {
            stage,
            installed: installed.to_owned(),
        })
    }

    fn validate(bundle: &Path, version: &Version) -> Result<()> {
        let plist = bundle.join("Contents/Info.plist");
        let field = |name: &str| -> Result<String> {
            let output = Command::new("/usr/bin/plutil")
                .args(["-extract", name, "raw", "-o", "-"])
                .arg(&plist)
                .output()?;
            ensure!(
                output.status.success(),
                "plutil failed reading {name}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8(output.stdout)?.trim().to_owned())
        };
        ensure!(field("CFBundleIdentifier")? == crate::profile::ID);
        ensure!(field("CFBundleExecutable")? == "VoiceX");
        ensure!(field("CFBundleShortVersionString")? == version.to_string());
        super::super::macho::check(
            &bundle.join("Contents/MacOS/VoiceX"),
            std::env::consts::ARCH,
        )?;
        let check = Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(bundle)
            .output()?;
        ensure!(
            check.status.success(),
            "codesign: {}",
            String::from_utf8_lossy(&check.stderr)
        );
        Ok(())
    }

    fn swap(a: &Path, b: &Path) -> io::Result<()> {
        let a = CString::new(a.as_os_str().as_bytes())?;
        let b = CString::new(b.as_os_str().as_bytes())?;
        // Both paths are on the same volume. Neither disappears during exchange.
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    impl Prepared {
        pub fn launch(self) -> io::Result<()> {
            let staged = self.stage.path().join("VoiceX.app");
            swap(&staged, &self.installed)?;
            if let Err(err) = crate::platform::restart(self.installed.join("Contents/MacOS/VoiceX"))
            {
                if swap(&staged, &self.installed).is_err() {
                    // Never drop the only backup if rollback itself failed.
                    let _ = self.stage.keep();
                    log::error!(
                        "Could not restore previous VoiceX bundle. Backup retained beside the application"
                    );
                }
                return Err(err);
            }
            Ok(())
        }
    }

    #[test]
    fn failed_relaunch_restores_the_original_bundle() {
        let root = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        let installed = root.path().join("VoiceX.app");
        std::fs::create_dir(&installed).unwrap();
        std::fs::write(installed.join("original"), "old").unwrap();
        std::fs::create_dir(stage.path().join("VoiceX.app")).unwrap();
        assert!(
            Prepared {
                stage,
                installed: installed.clone()
            }
            .launch()
            .is_err()
        );
        assert!(installed.join("original").exists());
    }
}

#[cfg(windows)]
mod platform {
    use super::{Cache, File};
    use anyhow::{Result, ensure};
    use std::{io, os::windows::ffi::OsStrExt, process::Command};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };

    pub struct Prepared {
        path: Cache,
        _lock: File,
    }

    pub(super) fn stage(path: Cache, file: File, expected: &semver::Version) -> Result<Prepared> {
        // The NSIS file version also binds legacy signatures without a version field.
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let size = unsafe { GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut()) };
        ensure!(size > 0);
        let mut info = vec![0u8; size as usize];
        let mut buffer = std::ptr::null_mut();
        let mut len = 0;
        unsafe {
            ensure!(GetFileVersionInfoW(name.as_ptr(), 0, size, info.as_mut_ptr().cast()) != 0);
            ensure!(
                VerQueryValueW(
                    info.as_ptr().cast(),
                    windows_sys::w!("\\"),
                    &mut buffer,
                    &mut len
                ) != 0
            );
            ensure!(!buffer.is_null() && len as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>());
            let fixed = buffer.cast::<VS_FIXEDFILEINFO>().read_unaligned();
            let (ms, ls) = (fixed.dwFileVersionMS, fixed.dwFileVersionLS);
            ensure!(
                (
                    u64::from(ms >> 16),
                    u64::from(ms & 0xffff),
                    u64::from(ls >> 16)
                ) == (expected.major, expected.minor, expected.patch)
            );
        }
        Ok(Prepared { path, _lock: file })
    }

    impl Prepared {
        pub fn launch(self) -> io::Result<()> {
            // Match the existing per-user NSIS passive update and restart contract.
            Command::new(&*self.path)
                .args(["/P", "/UPDATE", "/R"])
                .spawn()?;
            Ok(())
        }
    }
}
