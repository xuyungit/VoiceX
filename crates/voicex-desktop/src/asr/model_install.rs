//! Only verified downloads reach publication. The receipt and file sizes are
//! the same fast checks used when acquiring a model for recognition.
use super::model_manager::ModelFile;
use super::model_storage::{metadata_len, remove_directory};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

const RECEIPT: &str = "voicex-model.json";

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let dir = path
        .parent()
        .expect("model metadata has a parent directory");
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut tmp, value).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

pub(super) struct Installation<'a> {
    pub root: &'a Path,
    pub id: &'a str,
    pub revision: &'a str,
    pub files: &'a [ModelFile],
}

fn managed_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(format!(
            "Expected a managed directory at {}",
            path.display()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

enum Health {
    Missing,
    Invalid(String),
    Ready,
}

impl Installation<'_> {
    fn directory(&self) -> PathBuf {
        self.root.join(self.id)
    }

    fn backup(&self) -> PathBuf {
        self.root.join(format!(".backup-{}", self.id))
    }

    fn complete(&self, dir: &Path) -> Result<bool, String> {
        for file in self.files {
            if metadata_len(&dir.join(&file.name))? != file.bytes {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn inspect(&self, dir: &Path) -> Result<Health, String> {
        let bytes = match fs::read(dir.join(RECEIPT)) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Health::Missing),
            Err(e) => return Err(e.to_string()),
        };
        let receipt = match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(receipt) => receipt,
            Err(e) => return Ok(Health::Invalid(e.to_string())),
        };
        if receipt["corrupt"] == true {
            return Ok(Health::Invalid("model_corrupt".into()));
        }
        if receipt["id"] != self.id || receipt["revision"] != self.revision {
            return Ok(Health::Invalid(
                "Model receipt does not match this application; download again".into(),
            ));
        }
        if !self.complete(dir)? {
            return Ok(Health::Invalid(
                "Model files are incomplete; download again".into(),
            ));
        }
        Ok(Health::Ready)
    }

    // A matching length is no longer sufficient after a digest failure.
    // Publication of a replacement writes a fresh receipt.
    pub fn mark_corrupt(&self) -> Result<(), String> {
        write_json(
            &self.directory().join(RECEIPT),
            &serde_json::json!({
                "id": self.id, "revision": self.revision, "corrupt": true
            }),
        )
    }

    pub fn installed(&self) -> Result<bool, String> {
        match self.inspect(&self.directory())? {
            Health::Ready => Ok(true),
            Health::Missing => Ok(false),
            Health::Invalid(error) => Err(error),
        }
    }

    pub fn recover(&self) -> Result<(), String> {
        let backup = self.backup();
        if !managed_directory(&backup)? {
            return Ok(());
        }
        let live = self.directory();
        if managed_directory(&live)? {
            if matches!(self.inspect(&live)?, Health::Ready) {
                return remove_directory(&backup);
            }
            // If neither copy is usable, leave both intact for an explicit
            // redownload. An I/O error must never authorize removing a copy.
            if !matches!(self.inspect(&backup)?, Health::Ready) {
                return Ok(());
            }
            remove_directory(&live)?;
        }
        fs::rename(backup, live).map_err(|e| e.to_string())
    }

    pub fn remove(&self) -> Result<(), String> {
        // An explicit uninstall must not be undone by recovery on next launch.
        remove_directory(&self.backup())?;
        remove_directory(&self.directory())
    }

    pub fn publish(&self, before_replace: impl FnOnce()) -> Result<(), String> {
        let stage = self.root.join(".downloads").join(self.id);
        if !managed_directory(&stage)? || !self.complete(&stage)? {
            return Err("Model files are incomplete; download again".into());
        }
        write_json(
            &stage.join(RECEIPT),
            &serde_json::json!({"id": self.id, "revision": self.revision}),
        )?;
        let live = self.directory();
        let backup = self.backup();
        if managed_directory(&live)? {
            before_replace();
        }
        self.recover()?;
        // A verified replacement can supersede two incomplete copies.
        remove_directory(&backup)?;
        replace_directory(&stage, &live, &backup)
    }
}

fn replace_directory(stage: &Path, live: &Path, backup: &Path) -> Result<(), String> {
    let replacing = managed_directory(live)?;
    if replacing {
        fs::rename(live, backup).map_err(|e| e.to_string())?;
    }
    if let Err(error) = fs::rename(stage, live) {
        if replacing {
            fs::rename(backup, live).map_err(|restore| {
                format!("Install failed: {error}; restoring model also failed: {restore}")
            })?;
        }
        return Err(error.to_string());
    }
    remove_directory(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_second_rename_restores_the_previous_directory() {
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("live");
        let backup = root.path().join("backup");
        fs::create_dir(&live).unwrap();
        fs::write(live.join("old"), b"usable").unwrap();
        assert!(replace_directory(&root.path().join("missing"), &live, &backup).is_err());
        assert_eq!(fs::read(live.join("old")).unwrap(), b"usable");
        assert!(!backup.exists());
    }

    #[test]
    fn incomplete_copies_survive_recovery_until_explicit_removal_or_replacement() {
        let root = tempfile::tempdir().unwrap();
        let files = [ModelFile {
            range: None,
            name: "weights".into(),
            bytes: 3,
            sha256: String::new(),
        }];
        let model = Installation {
            root: root.path(),
            id: "model",
            revision: "v1",
            files: &files,
        };
        fs::create_dir(model.directory()).unwrap();
        fs::create_dir(model.backup()).unwrap();
        model.recover().unwrap();
        assert!(model.directory().exists() && model.backup().exists());
        let stage = root.path().join(".downloads/model");
        fs::create_dir_all(&stage).unwrap();
        assert!(model.publish(|| panic!("must not evict")).is_err());
        assert!(model.backup().exists());
        fs::write(stage.join("weights"), b"new").unwrap();
        model.publish(|| {}).unwrap();
        assert!(model.installed().unwrap());
        assert!(!model.backup().exists());
        model.mark_corrupt().unwrap();
        assert_eq!(model.installed().unwrap_err(), "model_corrupt");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("weights"), b"fix").unwrap();
        model.publish(|| {}).unwrap();
        assert!(model.installed().unwrap());
        fs::create_dir(model.backup()).unwrap();
        model.remove().unwrap();
        model.recover().unwrap();
        assert!(!model.directory().exists());
    }

    #[test]
    fn writing_preferences_replaces_existing_json_only_on_success() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.json");
        write_json(&path, &"a").unwrap();
        write_json(&path, &"b").unwrap();
        let invalid_key = std::collections::HashMap::from([((0, 1), true)]);
        assert!(write_json(&path, &invalid_key).is_err());
        assert_eq!(fs::read(path).unwrap(), br#""b""#);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
