//! Map Lab edits into the legacy settings fields. Saved keys never enter the UI.
use super::{AsrPipelineMode, custom_endpoint};
use crate::i18n::tr;
use voicex_core::settings::AppSettings;

pub use voicex_core::settings::asr::{VOLCENGINE_ASYNC as ASYNC, VOLCENGINE_NOSTREAM as NOSTREAM};

pub fn same_destination(a: &str, b: &str) -> bool {
    a == b || matches!(a, ASYNC | NOSTREAM) && matches!(b, ASYNC | NOSTREAM)
}

pub struct Options {
    pub url: String,
    pub resource: String,
    pub mode: AsrPipelineMode,
    pub ddc: bool,
    pub dictionary: bool,
    pub extended_hotwords: bool,
    pub end: Option<u32>,
    pub force: Option<u32>,
    pub has_app: bool,
    pub has_access: bool,
}

impl From<&AppSettings> for Options {
    fn from(s: &AppSettings) -> Self {
        Self {
            url: s.asr_ws_url.clone(),
            resource: s.asr_resource_id.clone(),
            mode: AsrPipelineMode::volcengine(&s.asr_ws_url, s.enable_nonstream),
            ddc: s.enable_ddc,
            dictionary: super::dictionary_enabled(s, "volcengine"),
            extended_hotwords: s.volcengine_extended_hotwords,
            end: s.end_window_size,
            force: s.force_to_speech_time,
            has_app: !s.asr_app_key.trim().is_empty(),
            has_access: !s.asr_access_key.trim().is_empty(),
        }
    }
}

#[derive(Clone)]
pub struct Draft {
    pub url: String,
    pub resource: String,
    pub app: String,
    pub access: String,
    pub two_pass: bool,
    pub ddc: bool,
    pub dictionary: bool,
    pub extended_hotwords: bool,
    pub end: String,
    pub force: String,
}

fn duration(raw: &str, name: &str, max: u32) -> Result<Option<u32>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<u32>()
        .ok()
        .filter(|n| *n <= max)
        .map(Some)
        .ok_or_else(|| {
            tr_format!(
                "{name}须为 0 到 {max} 之间的整数，留空使用服务默认值",
                "Enter a whole number from 0 to {max} for {name}, or leave blank for the default"
            )
        })
}

impl Draft {
    pub fn apply(self, s: &mut AppSettings) -> Result<(), String> {
        let url = self.url.trim();
        if !custom_endpoint(url) {
            return Err(tr("请填写完整的火山引擎 wss 地址，不含凭证、查询参数或片段").into());
        }
        let same = same_destination(&s.asr_ws_url, url);
        let credentials = |raw: &str, stored: &str, label: &str| {
            let value = if raw.trim().is_empty() && same {
                stored.trim()
            } else {
                raw.trim()
            };
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(tr_format!(
                    "请填写有效的火山引擎 {label}",
                    "Enter a valid Volcengine {label}"
                ));
            }
            Ok(value.to_string())
        };
        let app = credentials(&self.app, &s.asr_app_key, "App key")?;
        let access = credentials(&self.access, &s.asr_access_key, "Access key")?;
        let resource = credentials(&self.resource, "", "Resource ID")?;
        let end = duration(&self.end, tr("判停静音时长"), 5000)?;
        let force = duration(&self.force, tr("最短判停语音时长"), 60000)?;
        s.asr_provider_type = "volcengine".into();
        s.asr_ws_url = url.into();
        s.asr_app_key = app;
        s.asr_access_key = access;
        s.asr_resource_id = resource;
        s.enable_nonstream = AsrPipelineMode::volcengine(url, self.two_pass)
            == AsrPipelineMode::RealtimeWithFinalPass;
        s.volcengine_extended_hotwords = self.extended_hotwords;
        s.enable_ddc = self.ddc;
        s.end_window_size = end;
        s.force_to_speech_time = force;
        s.asr_dictionary_enabled
            .insert("volcengine".into(), self.dictionary);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{Change, Preferences, Route};

    fn draft(url: &str) -> Draft {
        Draft {
            url: url.into(),
            resource: "volc.seedasr.sauc.duration".into(),
            app: "app".into(),
            access: "secret".into(),
            two_pass: false,
            ddc: false,
            dictionary: true,
            extended_hotwords: false,
            end: "0".into(),
            force: "".into(),
        }
    }
    #[test]
    fn fresh_lab_stays_local_and_native_two_pass_never_requests_a_second_upload() {
        let mut s = AppSettings {
            dictionary_text: "甲\n乙\n甲".into(),
            qwen_asr_api_key: "unrelated".into(),
            ..Default::default()
        };
        assert_eq!(Preferences::from(&s).route, Route::Local);
        draft(ASYNC).apply(&mut s).unwrap();
        let p = Preferences::from(&s);
        assert_eq!(p.route, Route::Volcengine(AsrPipelineMode::Realtime));
        assert!(p.streaming());
        assert_eq!(crate::asr::AsrConfig::from(&s).hotwords, ["甲", "乙"]);
        assert_eq!((s.end_window_size, s.force_to_speech_time), (Some(0), None));

        let mut d = draft(NOSTREAM);
        d.app.clear();
        d.access.clear();
        d.two_pass = true;
        d.dictionary = false;
        d.clone().apply(&mut s).unwrap();
        let p = Preferences::from(&s);
        assert!(p.route.file_batch() && !p.streaming() && !s.enable_nonstream);
        assert!(crate::asr::AsrConfig::from(&s).hotwords.is_empty());
        Change::Local.apply(&mut s).unwrap();
        d.url = ASYNC.into();
        d.apply(&mut s).unwrap();
        let p = Preferences::from(&s);
        assert!(p.streaming() && !p.route.refine() && s.enable_nonstream);
        assert_eq!(
            p.route,
            Route::Volcengine(AsrPipelineMode::RealtimeWithFinalPass)
        );
        assert_eq!(s.asr_access_key, "secret");
        assert_eq!(s.qwen_asr_api_key, "unrelated");
    }
    #[test]
    fn invalid_fields_or_a_new_destination_cannot_reuse_or_overwrite_keys() {
        let mut s = AppSettings::default();
        draft(ASYNC).apply(&mut s).unwrap();
        for (end, force) in [("5001", ""), ("", "60001"), ("-1", "1"), ("", "abc")] {
            let mut d = draft(NOSTREAM);
            d.end = end.into();
            d.force = force.into();
            d.access = "different".into();
            assert!(d.apply(&mut s).is_err());
        }
        for url in [
            "ws://other.invalid/api",
            "wss://other.invalid/api?token=test",
            "wss://other.invalid/api",
        ] {
            let mut d = draft(url);
            d.access.clear();
            assert!(d.apply(&mut s).is_err());
        }
        assert_eq!(s.asr_ws_url, ASYNC);
        assert_eq!(s.asr_access_key, "secret");
    }
}
