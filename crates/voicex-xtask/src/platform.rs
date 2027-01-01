use super::*;

/// The machine running xtask and the binaries it ships may differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacArm,
    MacIntel,
    Windows,
}

impl Platform {
    pub const HOST: Self = if cfg!(windows) {
        Self::Windows
    } else if cfg!(target_arch = "x86_64") {
        Self::MacIntel
    } else {
        Self::MacArm
    };

    pub fn packages(with_intel: bool) -> Result<&'static [Self]> {
        if with_intel {
            ensure!(
                cfg!(target_os = "macos") && Self::HOST == Self::MacArm,
                "dual packaging requires Apple Silicon"
            );
            Ok(&[Self::MacArm, Self::MacIntel])
        } else {
            Ok(&[Self::HOST])
        }
    }

    pub fn arch(self) -> &'static str {
        match self {
            Self::MacArm => "aarch64",
            Self::MacIntel | Self::Windows => "x86_64",
        }
    }

    pub fn keys(self) -> [&'static str; 2] {
        match self {
            Self::MacArm => ["darwin-aarch64", "darwin-aarch64-app"],
            Self::MacIntel => ["darwin-x86_64", "darwin-x86_64-app"],
            Self::Windows => ["windows-x86_64", "windows-x86_64-nsis"],
        }
    }

    pub fn filename(self, v: &Version) -> String {
        match self {
            Self::Windows => format!("VoiceX_{v}_x64-setup.exe"),
            _ => format!("VoiceX_{v}_{}.app.tar.gz", self.arch()),
        }
    }

    pub fn dmg(self, v: &Version) -> String {
        format!("VoiceX_{v}_{}.dmg", self.arch())
    }
}
