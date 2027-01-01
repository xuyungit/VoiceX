//! One identity for both daily build profiles. Plain cargo builds and test
//! harnesses stay in the Lab, including cargo test --all-features.
use std::path::{Path, PathBuf};

pub const DAILY: bool = cfg!(all(feature = "daily", not(test)));
// Only release packaging enables this feature. Local dev and release builds
// share user data but must not take ownership of an existing login entry.
pub const OFFICIAL: bool = DAILY && cfg!(all(feature = "official-updater", not(debug_assertions)));
pub const NAME: &str = if DAILY { "VoiceX" } else { "VoiceX Lab" };
const APP_ID: &str = "com.voicex.app";
pub const ID: &str = if DAILY { APP_ID } else { "com.voicex.gpui-lab" };

pub fn validate_args(args: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(
        !args.iter().any(|arg| arg == "--sync-lab"),
        "The temporary sync profile was retired. Use cargo xtask integration."
    );
    if DAILY {
        anyhow::ensure!(
            args.is_empty()
                || (args.len() == 1
                    && matches!(
                        args[0].as_str(),
                        "--restart" | crate::autostart::AUTOSTART_ARG | "--check-package"
                    )),
            "Diagnostic arguments require a Lab build"
        );
        if cfg!(debug_assertions) {
            anyhow::ensure!(
                std::env::var_os("VOICEX_DATA_DIR").is_none_or(|v| v.is_empty()),
                "VOICEX_DATA_DIR is set. Use cargo xtask lab for isolated development."
            );
        }
    }
    Ok(())
}

pub struct Paths {
    pub root: PathBuf,
    pub logs: PathBuf,
}

impl Paths {
    pub fn resolve(temporary: Option<&Path>) -> anyhow::Result<Self> {
        if let Some(base) = temporary {
            let root = base.join(ID);
            return Ok(Self {
                logs: root.join("logs"),
                root,
            });
        }
        #[cfg(target_os = "macos")]
        let (data, logs) = {
            let library = PathBuf::from(std::env::var("HOME")?).join("Library");
            (
                library.join("Application Support"),
                library.join("Logs").join(ID),
            )
        };
        #[cfg(windows)]
        let (data, logs) = {
            let local = PathBuf::from(std::env::var("LOCALAPPDATA")?);
            let data = if DAILY {
                PathBuf::from(std::env::var("APPDATA")?)
            } else {
                local.clone()
            };
            (data, local.join(ID).join("logs"))
        };
        anyhow::ensure!(
            data.is_absolute() && logs.is_absolute(),
            "Invalid profile location"
        );
        let root = data.join(ID);
        Ok(Self {
            logs: if DAILY { logs } else { root.join("logs") },
            root,
        })
    }
}

/// Resolve once under the instance lock, before registering any local engine.
/// On macOS a Gatekeeper scan of downloaded code under a *.app directory can
/// revoke open files throughout that tree, including SQLite's mapped WAL index.
pub fn models_dir(root: &Path) -> anyhow::Result<PathBuf> {
    #[cfg(target_os = "macos")]
    if root.file_name().is_some_and(|name| name == APP_ID) {
        const MODELS: &str = "com.voicex.models";
        let parent = root.parent().unwrap();
        let target = parent.join(MODELS);
        let old = root.join("models");
        if old.try_exists()? {
            crate::storage::private_dir(root, "models")?;
            // A downgrade may have recreated the old directory. Never merge
            // or overwrite two independent sets of installation receipts.
            if !target.try_exists()? || std::fs::read_dir(&target)?.next().is_none() {
                std::fs::rename(&old, &target)?;
                log::info!("Moved local models out of the macOS application profile");
            } else if std::fs::read_dir(&old)?.next().is_some() {
                log::warn!(
                    "Both model directories exist. Using {MODELS}, leaving the old files untouched"
                );
            }
        }
        return crate::storage::private_dir(parent, MODELS);
    }
    crate::storage::private_dir(root, "models")
}

/// Lab historically nested its DB below dictation/. VoiceX uses the root
/// itself, alongside device identity, sync credentials and recordings.
pub fn database_dir(root: &Path) -> anyhow::Result<PathBuf> {
    if DAILY {
        Ok(root.to_path_buf())
    } else {
        crate::storage::private_dir(root, "dictation")
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::MetadataExt};

    #[test]
    fn upgrade_moves_downloads_intact_outside_the_app_tree() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join(APP_ID);
        let old = root.join("models");
        let part = "neutts/.downloads/voice.part";
        fs::create_dir_all(old.join("neutts/.downloads"))?;
        fs::write(old.join(part), b"partial")?;
        let inode = old.metadata()?.ino();
        fs::write(root.join("voicex.db"), b"original")?;

        let models = models_dir(&root)?;
        assert_eq!(models, temp.path().join("com.voicex.models"));
        assert_eq!(models.metadata()?.ino(), inode);
        assert_eq!(fs::read(models.join(part))?, b"partial");
        assert_eq!(fs::read(root.join("voicex.db"))?, b"original");
        assert_eq!(models_dir(&root)?, models);
        assert!(!old.exists());
        Ok(())
    }

    #[test]
    fn new_profile_is_isolated_from_lab_and_preserves_downgrade_files() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join(APP_ID);
        let models = models_dir(&root)?;
        assert_eq!(models, temp.path().join("com.voicex.models"));
        let lab = temp.path().join("com.voicex.gpui-lab");
        assert_eq!(models_dir(&lab)?, lab.join("models"));
        fs::write(models.join("current"), b"new")?;
        let old = root.join("models");
        fs::create_dir_all(&old)?;
        fs::write(old.join("current"), b"old")?;
        assert_eq!(fs::read(models_dir(&root)?.join("current"))?, b"new");
        assert_eq!(fs::read(old.join("current"))?, b"old");
        Ok(())
    }

    #[test]
    fn failed_move_keeps_downloads_for_retry() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join(APP_ID);
        let old = root.join("models");
        fs::create_dir_all(&old)?;
        fs::write(old.join("weights"), b"saved")?;
        let target = temp.path().join("com.voicex.models");
        fs::write(&target, b"conflict")?;
        assert!(models_dir(&root).is_err());
        assert_eq!(fs::read(&target)?, b"conflict");
        fs::remove_file(&target)?;
        fs::create_dir(&target)?;
        assert_eq!(fs::read(models_dir(&root)?.join("weights"))?, b"saved");
        Ok(())
    }
}
