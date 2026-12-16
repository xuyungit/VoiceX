//! Disk accounting for local ASR models. Installed files and resumable downloads
//! live in separate directories. Only the latter can be reclaimed on restart.

use super::model_manager::ModelFile;
use std::{fs, path::Path};

#[derive(Clone, Default)]
pub(super) struct ModelFiles {
    pub installed: bool,
    pub downloaded_bytes: u64,
    pub error: Option<String>,
    installed_bytes: u64,
    partial_bytes: u64,
}

impl ModelFiles {
    pub fn read(
        directory: &Path,
        staging: &Path,
        files: &[ModelFile],
        installation: Result<bool, String>,
    ) -> Result<Self, String> {
        let (installed, error) = match installation {
            Ok(value) => (value, None),
            Err(error) => (false, Some(error)),
        };
        Ok(Self {
            installed,
            error,
            downloaded_bytes: downloaded_bytes(staging, files)?,
            installed_bytes: disk_bytes(directory)?,
            partial_bytes: disk_bytes(staging)?,
        })
    }

    pub fn disk_bytes(&self) -> u64 {
        self.installed_bytes + self.partial_bytes
    }

    pub fn record_progress(&mut self, downloaded: u64) {
        // Verification reads existing bytes again. Never count them twice.
        let added = downloaded.saturating_sub(self.downloaded_bytes);
        self.downloaded_bytes += added;
        self.partial_bytes += added;
    }
}

fn downloaded_bytes(staging: &Path, files: &[ModelFile]) -> Result<u64, String> {
    let mut bytes = 0;
    for file in files {
        bytes += metadata_len(&staging.join(&file.name))?.min(file.bytes);
    }
    Ok(bytes)
}

pub(super) fn prepare_download(
    staging: &Path,
    files: &[ModelFile],
    required: u64,
    restart: bool,
    mut available: impl FnMut() -> Result<u64, String>,
) -> Result<(), String> {
    let shortfall = required.saturating_sub(available()?);
    if shortfall > 0 {
        let credit = if restart {
            disk_bytes(staging)?
        } else {
            downloaded_bytes(staging, files)?
        };
        if credit < shortfall {
            return Err("insufficient_space".into());
        }
    }
    if restart {
        remove_directory(staging)?;
        // Logical file lengths can overestimate reclaimed space (e.g. hard links).
        if shortfall > 0 && available()? < required {
            return Err("insufficient_space".into());
        }
    }
    fs::create_dir_all(staging).map_err(|e| e.to_string())
}

pub(super) fn metadata_len(path: &Path) -> Result<u64, String> {
    match fs::metadata(path) {
        Ok(m) => Ok(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.to_string()),
    }
}

fn disk_bytes(path: &Path) -> Result<u64, String> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.to_string()),
    };
    let mut total = 0;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            total += disk_bytes(&entry.path())?;
        } else if kind.is_file() {
            total += entry.metadata().map_err(|e| e.to_string())?.len();
        }
    }
    Ok(total)
}

pub(super) fn remove_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err("Managed model directory is a symbolic link".into())
        }
        Ok(_) => fs::remove_dir_all(path).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(target_os = "macos")]
pub(super) fn available_space(path: &Path) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let info = unsafe { info.assume_init() };
    Ok(u64::from(info.f_bavail) * info.f_frsize)
}

#[cfg(target_os = "windows")]
pub(super) fn available_space(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_bytes_available: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes_available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(free_bytes_available)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) fn available_space(_: &Path) -> Result<u64, String> {
    Err("unsupported_platform".into())
}

// Match the bundled lengths without downloading weights. These fixtures test
// installation and leases after verification, never model inference or SHA-256.
#[cfg(any(test, feature = "test-support"))]
pub fn stage_files(staging: &Path, files: &[ModelFile]) {
    fs::create_dir_all(staging).unwrap();
    for file in files {
        fs::File::create(staging.join(&file.name))
            .unwrap()
            .set_len(file.bytes)
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{managed_models, model_manager::LocalModel, transcribe_models};

    #[test]
    fn both_catalogs_reserve_room_for_new_resumed_and_restarted_downloads() {
        let qwen = &managed_models::catalog().models[0];
        let gguf = &transcribe_models::catalog().models[0];
        for (files, required, reserve) in [
            (
                &qwen.files,
                qwen.required_space(),
                qwen.files.iter().map(|f| f.bytes).sum::<u64>() / 2,
            ),
            (&gguf.files, gguf.required_space(), 64 * 1024 * 1024),
        ] {
            assert_eq!(
                required,
                files.iter().map(|f| f.bytes).sum::<u64>() + reserve
            );
            for restart in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let staging = dir.path().join("partial");
                let path = staging.join(&files[0].name);
                let prepare = |free| {
                    prepare_download(&staging, files, required, restart, || {
                        Ok(if staging.exists() { free } else { required })
                    })
                };
                let insufficient = Err("insufficient_space".to_owned());
                assert_eq!(
                    prepare_download(&staging, files, required, restart, || Ok(required - 1)),
                    insufficient
                );
                assert!(!staging.exists());
                prepare(required).unwrap();
                fs::write(&path, b"data").unwrap();
                assert_eq!(prepare(required - 5), insufficient);
                assert_eq!(fs::read(&path).unwrap(), b"data");
                prepare(required - 4).unwrap();
                assert_eq!(path.exists(), !restart);
            }
        }
    }

    #[test]
    fn unrelated_files_are_not_resume_credit_and_restart_needs_real_free_space() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("partial");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("unlisted"), b"data").unwrap();
        let spec = &managed_models::catalog().models[0];
        let required = spec.required_space();
        for restart in [false, true] {
            assert_eq!(
                prepare_download(
                    &staging,
                    &spec.files,
                    required,
                    restart,
                    || Ok(required - 1)
                )
                .unwrap_err(),
                "insufficient_space"
            );
            assert_eq!(staging.exists(), !restart);
        }
    }

    #[test]
    fn failed_staging_removal_stops_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("partial");
        fs::write(&staging, b"not a directory").unwrap();
        let spec = &transcribe_models::catalog().models[0];
        let required = spec.required_space();
        assert!(prepare_download(&staging, &spec.files, required, true, || Ok(required)).is_err());
        assert_eq!(fs::read(staging).unwrap(), b"not a directory");
    }
}
