//! The original slots describe the authentication method on disk. Preserve
//! both IDs, including incomplete legacy accounts and separately named keys.
use super::{Access, Account, Services, defaults};
use crate::settings::asr::{VOLCENGINE_ASYNC, VOLCENGINE_NOSTREAM};
use serde::{Deserialize, Serialize};

pub const VOLC_ASR: &str = "asr:volcengine"; // App ID + access token
pub const VOLC_TTS: &str = "tts:volcengine"; // speech API key
pub const VOLC_ARK: &str = "llm:volcengine";
pub const VOLC_PRODUCTS: [&str; 3] = [VOLC_TTS, VOLC_ASR, VOLC_ARK];

/// Only the complementary speech route needs extra non-secret settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolcRoute {
    pub target: String,
    pub resource: String,
}
pub fn volc_official(url: &str) -> bool {
    matches!(url, VOLCENGINE_ASYNC | VOLCENGINE_NOSTREAM)
}

impl Account {
    pub fn legacy_volc(&self) -> bool {
        self.slot == VOLC_ASR
    }

    pub(super) fn volc_access(&self, route: &str) -> Option<Access> {
        match (self.slot.as_str(), route) {
            (VOLC_ASR, VOLC_TTS) if volc_official(&self.access.target) => (),
            (VOLC_TTS, VOLC_ASR) if self.access.target.is_empty() => (),
            _ => return None,
        }
        let mut access = defaults(route);
        if let Some(peer) = &self.volc_peer {
            if peer.resource.trim().is_empty()
                || (route == VOLC_ASR && !volc_official(&peer.target))
                || (route == VOLC_TTS && !peer.target.is_empty())
            {
                return None;
            }
            access.target.clone_from(&peer.target);
            access.resource.clone_from(&peer.resource);
        }
        access.key.clone_from(&self.access.key);
        Some(access)
    }

    pub(super) fn update_volc_asr_mode(&mut self, next: &Access) -> bool {
        let Some(old) = self.for_slot(VOLC_ASR) else {
            return false;
        };
        if !volc_official(&old.target)
            || !volc_official(&next.target)
            || old.key != next.key
            || old.secondary != next.secondary
        {
            return false;
        }
        if self.legacy_volc() {
            self.access = next.clone();
        } else {
            self.volc_peer = (next.target != VOLCENGINE_ASYNC
                || next.resource != defaults(VOLC_ASR).resource)
                .then(|| VolcRoute {
                    target: next.target.clone(),
                    resource: next.resource.clone(),
                });
        }
        true
    }
}

impl Services {
    pub fn volc_asr_uses_api_key(&self) -> bool {
        self.bound(VOLC_ASR).is_some_and(|a| a.slot == VOLC_TTS)
    }
    pub fn volc_tts_legacy(&self) -> Option<&Account> {
        self.bound(VOLC_TTS).filter(|a| a.legacy_volc())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AppSettings, SeedTtsModel};

    fn reload(s: &AppSettings) -> AppSettings {
        let packed = s.packed_settings();
        assert!(packed.asr_access_key.is_empty() && packed.volc_tts_api_key.is_empty());
        let mut saved: AppSettings =
            serde_json::from_value(serde_json::to_value(&packed).unwrap()).unwrap();
        saved.hydrate_services().unwrap();
        saved.import_services();
        assert_eq!(saved.services.bindings, s.services.bindings);
        assert_eq!(saved.services.accounts.len(), s.services.accounts.len());
        saved
    }

    #[test]
    fn existing_volc_bindings_and_preferences_survive_explicit_sharing() {
        let mut s = AppSettings {
            asr_app_key: "app".into(),
            asr_access_key: "token".into(),
            asr_resource_id: "old-resource".into(),
            end_window_size: Some(915),
            enable_ddc: false,
            volc_tts_api_key: "speech".into(),
            volc_tts_resource_id: "pool".into(),
            volc_tts_model: SeedTtsModel::V3,
            volc_tts_speaker_v3: "my-voice".into(),
            llm_volcengine_api_key: "ark".into(),
            llm_volcengine_model: "ep-manual".into(),
            ..Default::default()
        };
        s.import_services();
        let mut s = reload(&s);
        let old = s.services.bindings[VOLC_ASR].clone();
        let key = s.services.bindings[VOLC_TTS].clone();
        let ark = s.services.bindings[VOLC_ARK].clone();
        assert_ne!(old, key);
        assert!(s.bind(VOLC_ASR, &ark).is_err());
        assert!(s.bind(VOLC_ARK, &key).is_err());
        s.bind(VOLC_ASR, &key).unwrap();
        assert!(s.asr_app_key.is_empty() && s.services.volc_asr_uses_api_key());
        assert_eq!(s.asr_access_key, "speech");
        s.asr_ws_url = VOLCENGINE_NOSTREAM.into();
        s.asr_resource_id = "volc.seedasr.sauc.concurrent".into();
        s.enable_ddc = true;
        s.end_window_size = Some(1200);
        s.import_services();
        let mut s = reload(&s);
        assert_eq!(s.services.bindings[VOLC_ASR], key);
        assert_eq!(s.asr_resource_id, "volc.seedasr.sauc.concurrent");
        assert_eq!(s.volc_tts_resource_id, "pool");
        s.bind(VOLC_ASR, &old).unwrap();
        assert_eq!(s.asr_resource_id, "old-resource");
        assert_eq!(s.end_window_size, Some(915));
        assert!(!s.enable_ddc);
        s.bind(VOLC_TTS, &old).unwrap();
        assert_eq!(s.volc_tts_model, SeedTtsModel::V2);
        assert_eq!(s.volc_tts_api_key, "token");
        let mut edit = s.services.public().get(&old).unwrap().clone();
        edit.volc_peer = Some(VolcRoute {
            target: String::new(),
            resource: "legacy-pool".into(),
        });
        s.save_account(edit).unwrap();
        s.volc_tts_speaker = "speaker-2".into();
        let mut s = reload(&s);
        assert_eq!(
            s.services.volc_tts_legacy().unwrap().access.secondary,
            "app"
        );
        assert_eq!(s.volc_tts_resource_id, "legacy-pool");
        s.bind(VOLC_TTS, &key).unwrap();
        s.bind(VOLC_ASR, &key).unwrap();
        assert_eq!(s.volc_tts_model, SeedTtsModel::V3);
        assert_eq!(s.volc_tts_speaker_v3, "my-voice");
        assert_eq!(s.asr_ws_url, VOLCENGINE_NOSTREAM);
        assert_eq!(s.end_window_size, Some(1200));
        assert_eq!(s.llm_volcengine_model, "ep-manual");
        assert_eq!(s.llm_volcengine_api_key, "ark");
        let mut edit = s.services.public().get(&key).unwrap().clone();
        edit.access.key = "rotated".into();
        s.save_account(edit).unwrap();
        let s = reload(&s);
        assert_eq!(s.asr_access_key, "rotated");
        assert_eq!(s.volc_tts_api_key, "rotated");
        assert_eq!(s.services.get(&old).unwrap().access.key, "token");
    }

    #[test]
    fn legacy_speech_credentials_are_editable_only_after_import() {
        let mut s = AppSettings::default();
        let mut legacy = Account::new(VOLC_ASR);
        legacy.access.key = "token".into();
        legacy.access.secondary = "app".into();
        assert!(s.save_account(legacy).is_err());
        s.asr_app_key = "app".into();
        s.asr_access_key = "token".into();
        s.import_services();
        let mut edit = s.services.public().bound(VOLC_ASR).unwrap().clone();
        edit.access.key = "renewed".into();
        s.save_account(edit).unwrap();
        assert_eq!(s.asr_access_key, "renewed");
        assert_eq!(s.asr_app_key, "app");
    }

    #[test]
    fn incomplete_flat_token_is_never_promoted_to_speech_key() {
        let mut s = AppSettings {
            asr_access_key: "same".into(),
            volc_tts_api_key: "same".into(),
            ..Default::default()
        };
        s.import_services();
        let s = reload(&s);
        assert_ne!(s.services.bindings[VOLC_ASR], s.services.bindings[VOLC_TTS]);
        assert!(!s.services.volc_asr_uses_api_key());
        assert!(!s.services.bound(VOLC_ASR).unwrap().complete());
    }
}
