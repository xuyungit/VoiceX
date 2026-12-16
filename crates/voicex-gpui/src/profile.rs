//! One identity for both daily build profiles. Plain cargo builds and test
//! harnesses stay in the Lab, including cargo test --all-features.
use std::path::{Path, PathBuf};

pub const DAILY: bool = cfg!(all(feature = "daily", not(test)));
// Only release packaging enables this feature. Local dev and release builds
// share user data but must not take ownership of an existing login entry.
pub const OFFICIAL: bool = DAILY && cfg!(all(feature = "official-updater", not(debug_assertions)));
pub const NAME: &str = if DAILY { "VoiceX" } else { "VoiceX Lab" };
pub const ID: &str = if DAILY {
    "com.voicex.app"
} else {
    "com.voicex.gpui-lab"
};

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

/// Lab historically nested its DB below dictation/. VoiceX uses the root
/// itself, alongside device identity, sync credentials, models and recordings.
pub fn database_dir(root: &Path) -> anyhow::Result<PathBuf> {
    if DAILY {
        Ok(root.to_path_buf())
    } else {
        crate::storage::private_dir(root, "dictation")
    }
}
