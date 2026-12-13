use serde::Deserialize;
use std::{collections::HashMap, sync::OnceLock};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    defaults: HashMap<String, String>,
    models: Vec<Model>,
    retired: Vec<RetiredModel>,
    replaced_models: Vec<DefaultMigration>,
    default_migrations: Vec<DefaultMigration>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetiredModel {
    provider: String,
    id: String,

    replacement: String,
    #[serde(default)]
    settings_fields: Vec<String>,
}
#[derive(Deserialize)]
struct DefaultMigration {
    field: String,
    previous: String,
    replacement: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    provider: String,
    id: String,
    modes: Vec<String>,
}

impl Model {
    fn matches_id(&self, id: &str) -> bool {
        let id = id.trim();
        id == self.id
            || id
                .strip_prefix(&self.id)
                .is_some_and(|suffix| suffix.starts_with('-'))
    }
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../src/shared/asrModels.json"))
            .expect("bundled ASR model catalog must be valid")
    })
}

pub fn default_model(key: &str) -> String {
    catalog()
        .defaults
        .get(key)
        .expect("ASR default must exist in catalog")
        .clone()
}

/// Migrate only exact IDs in their designated built-in settings fields. The
/// catalog intentionally omits migrations that would require a provider switch.
pub fn migrate_known_model_settings(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    let mut replace = |field: &str, previous: &str, replacement: &str| {
        if object.get(field).and_then(serde_json::Value::as_str) == Some(previous) {
            object.insert(field.to_string(), replacement.into());
            changed = true;
        }
    };
    for model in &catalog().retired {
        for field in &model.settings_fields {
            replace(field, &model.id, &model.replacement);
        }
    }
    for model in &catalog().replaced_models {
        replace(&model.field, &model.previous, &model.replacement);
    }
    if object
        .get("asrProviderType")
        .and_then(serde_json::Value::as_str)
        == Some("gemini-live")
    {
        object.insert("asrProviderType".into(), "gemini".into());
        object.insert("geminiRecognitionMode".into(), "realtime".into());
        changed = true;
    }
    changed
}

pub fn migrate_default_model_settings(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for migration in &catalog().default_migrations {
        if object
            .get(&migration.field)
            .and_then(serde_json::Value::as_str)
            == Some(&migration.previous)
        {
            object.insert(
                migration.field.clone(),
                migration.replacement.clone().into(),
            );
            changed = true;
        }
    }
    changed
}
fn provider_model(provider: &str, id: &str) -> Option<&'static Model> {
    catalog()
        .models
        .iter()
        .filter(|model| model.provider == provider && model.matches_id(id))
        .max_by_key(|model| model.id.len())
}

pub(super) fn supports_batch(provider: &str, id: &str) -> bool {
    !id.trim().is_empty()
        && !catalog()
            .retired
            .iter()
            .any(|m| m.provider == provider && m.id == id.trim())
        && provider_model(provider, id).is_none_or(|m| m.modes.iter().any(|mode| mode == "batch"))
}
