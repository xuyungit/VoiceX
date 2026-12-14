//! Manual, billable checks. Only the opt-in test binary reads the supplied settings
//! file. Use the settings-page actions, never live dictation, history or injection.
//! Reports contain fixed catalog labels and verdicts, never keys, URLs, server
//! bodies, user-defined names, model IDs from the database, or free-form errors.
use crate::{
    asr::{
        self, Change, Mode,
        providers::{Engine, Kind, Profile},
        volcengine,
    },
    polish::{self, Answer, Operation},
};
use rusqlite::{Connection, OpenFlags};
use std::{
    env,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use voicex_core::settings::AppSettings;

fn settings() -> AppSettings {
    let path = env::var_os("VOICEX_PROBE_DB").expect("set VOICEX_PROBE_DB explicitly");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open settings read-only");
    let raw: String = db
        .query_row(
            "SELECT value FROM user_config WHERE key='app_settings'",
            [],
            |row| row.get(0),
        )
        .expect("no settings");
    let Ok(mut s) = serde_json::from_str::<AppSettings>(&raw) else {
        panic!("invalid settings");
    };
    s.enable_diagnostics = false;
    s.enable_asr_context = false;
    s.dictionary_text.clear();
    s.qwen_asr_vocabulary_id.clear();
    s.openai_asr_prompt.clear();
    s
}

fn selected(label: &str) -> bool {
    env::var("VOICEX_PROBE_ONLY").map_or(true, |keys| {
        keys.split(',')
            .any(|k| label == k || label.strip_prefix(k).is_some_and(|s| s.starts_with('/')))
    })
}

fn cases(s: &AppSettings, all: bool) -> Vec<(String, Change)> {
    let mut out = Vec::new();
    let prefs = asr::Preferences::from(s);
    let v = prefs.volc;
    let saved = [("configured", v.url.as_str(), s.enable_nonstream)];
    let modes = [
        ("stream", volcengine::ASYNC, false),
        ("two-pass", volcengine::ASYNC, true),
        ("batch", volcengine::NOSTREAM, false),
    ];
    for &(name, url, two_pass) in if all && volcengine::same_destination(&v.url, volcengine::ASYNC)
    {
        &modes[..]
    } else {
        &saved
    } {
        out.push((
            format!("volcengine/{name}"),
            Change::Volcengine(volcengine::Draft {
                url: url.into(),
                resource: v.resource.clone(),
                app: String::new(),
                access: String::new(),
                two_pass,
                ddc: v.ddc,
                dictionary: false,
                end: v.end.map(|x| x.to_string()).unwrap_or_default(),
                force: v.force.map(|x| x.to_string()).unwrap_or_default(),
            }),
        ));
    }
    let qwen = asr::Qwen {
        options: prefs.options,
        mode: Mode::Realtime,
        batch_model: prefs.batch_model,
        workspace: prefs.workspace,
        region: prefs.region,
        language: prefs.language,
        key: String::new(),
    };
    if all {
        for id in asr::realtime_models() {
            let mut q = qwen.clone();
            q.options.model = id.into();
            out.push((format!("qwen/realtime/{id}"), Change::Qwen(q)));
        }
        for id in asr::batch_models() {
            out.push((
                format!("qwen/batch/{id}"),
                Change::Qwen(asr::Qwen {
                    mode: Mode::Batch,
                    batch_model: id.into(),
                    ..qwen.clone()
                }),
            ));
        }
        out.push((
            "qwen/refine".into(),
            Change::Qwen(asr::Qwen {
                mode: Mode::Refine,
                ..qwen
            }),
        ));
    } else {
        out.push((
            "qwen/configured".into(),
            Change::Qwen(asr::Qwen {
                mode: prefs.mode,
                ..qwen
            }),
        ));
    }
    for &engine in Engine::ALL.iter().filter(|e| !e.local()) {
        let p = Profile::read(engine, s);
        let fields = engine.fields();
        let key = engine.id();
        if !all || !fields.iter().any(|f| matches!(f.kind, Kind::Model(..))) {
            out.push((format!("{key}/configured"), Change::Provider(p)));
            continue;
        }
        let mode_field = fields.iter().find(|f| f.kind == Kind::Mode);
        let refine = fields.iter().find(|f| f.kind == Kind::Refine);
        for mode in ["realtime", "batch"] {
            let mut draft = p.clone();
            if let Some(field) = mode_field {
                draft.choose(field.id, mode.into());
            }
            if let Some(field) = refine {
                draft.choose(field.id, "off".into());
            }
            for field in fields {
                let Kind::Model(_, m) = field.kind else {
                    continue;
                };
                if !(m == mode || m == "auto") || !draft.visible(field) {
                    continue;
                }
                for (_, id) in draft.choices(field.kind) {
                    let mut choice = draft.clone();
                    choice.choose(field.id, id.clone());
                    out.push((format!("{key}/{mode}/{id}"), Change::Provider(choice)));
                }
            }
            if mode == "realtime"
                && let Some(field) = refine
            {
                draft.choose(field.id, "batch_refine".into());
                out.push((format!("{key}/refine"), Change::Provider(draft)));
            }
        }
    }
    out
}

// Never interpolate a remote error or a credential-bearing request in the report.
fn reason(err: &str) -> &'static str {
    let lower = err.to_lowercase();
    for (code, tokens) in [
        ("refine-failed", &["录后精修失败"][..]),
        ("auth", &["401", "鉴权", "认证", "unauthorized"][..]),
        ("forbidden", &["403", "权限", "forbidden"]),
        (
            "quota",
            &["429", "额度", "余额不足", "欠费", "频率", "rate limit"],
        ),
        ("timeout", &["超时", "timed out", "timeout"]),
        ("not-found", &["404", "not found"]),
        ("network", &["连接", "connect", "网络", "dns"]),
        ("empty", &["空内容", "未识别到", "no speech"]),
        ("config", &["填写", "配置", "不支持", "无效"]),
        ("bad-request", &["400", "bad request"]),
    ] {
        if tokens.iter().any(|s| lower.contains(s)) {
            return code;
        }
    }
    "failed"
}

#[test]
fn coverage_includes_every_online_service_and_selectable_model() {
    let settings = AppSettings::default();
    let saved = cases(&settings, false);
    let all = cases(&settings, true);
    assert_eq!(
        saved.len(),
        asr::Service::all().filter(|e| !e.local()).count()
    );
    for (name, _) in saved {
        let prefix = name.split_once('/').unwrap().0;
        assert!(all.iter().any(|(key, _)| key.starts_with(prefix)));
    }
    let catalog: serde_json::Value =
        serde_json::from_str(include_str!("../../../src/shared/asrModels.json")).unwrap();
    for model in catalog["models"].as_array().unwrap() {
        let provider = match model["provider"].as_str().unwrap() {
            "gemini-live" => "gemini",
            "baidu" => continue,
            other => other,
        };
        for mode in model["modes"].as_array().unwrap() {
            let label = format!(
                "{}/{}/{}",
                provider,
                mode.as_str().unwrap(),
                model["id"].as_str().unwrap()
            );
            assert_eq!(
                all.iter().filter(|(key, _)| *key == label).count(),
                1,
                "{label}"
            );
        }
    }
}

#[tokio::test]
#[ignore = "billable: use the settings-page fixed audio for every online ASR model"]
async fn speech() {
    let s = settings();
    let mut checked = 0;
    let mut failures = 0;
    let all = match env::var("VOICEX_PROBE_SCOPE").as_deref() {
        Ok("all") => true,
        Err(env::VarError::NotPresent) | Ok("saved") => false,
        _ => panic!("use saved or all"),
    };
    for (name, change) in cases(&s, all) {
        if !selected(&name) {
            continue;
        }
        let now = Instant::now();
        let (reply, rx) = oneshot::channel();
        asr::Sample { change, reply }.start(Some(&s), |_| panic!("unexpected local path"));
        let result = tokio::time::timeout(Duration::from_secs(100), rx).await;
        let verdict = match result {
            Ok(Ok(Ok(text))) if text.trim().is_empty() => "empty",
            Ok(Ok(Ok(text))) => {
                if text.contains("语音输入") || text.contains("語音輸入") {
                    "match"
                } else {
                    "review"
                }
            }
            Ok(Ok(Err(e))) => reason(&e),
            Ok(Err(_)) => "cancelled",
            Err(_) => "timeout",
        };
        println!("AUDIT asr {name} {verdict} {}", now.elapsed().as_millis());
        checked += 1;
        failures += usize::from(verdict != "match");
    }
    assert!(
        checked != 0 && failures == 0,
        "{failures} failed out of {checked} ASR probes"
    );
}

#[tokio::test]
#[ignore = "billable: probe each saved LLM model and query its own catalog"]
async fn language_models() {
    let s = settings();
    let mut custom = 0;
    let mut checked = 0;
    let mut failures = 0;
    for profile in polish::Preferences::from(&s).profiles {
        let endpoint = profile.endpoint;
        let key = if endpoint.provider == "custom" {
            if endpoint.id.is_none() {
                continue;
            }
            custom += 1;
            format!("custom-{custom}")
        } else {
            endpoint.provider.to_string()
        };
        for (suffix, operation) in [("models", Operation::Models), ("probe", Operation::Probe)] {
            let name = format!("{key}/{suffix}");
            if !selected(&name) {
                continue;
            }
            let now = Instant::now();
            let (reply, rx) = oneshot::channel();
            polish::Request {
                operation,
                endpoint: endpoint.clone(),
                reply,
            }
            .start(Some(&s));
            let result = tokio::time::timeout(Duration::from_secs(35), rx).await;
            let verdict = match result {
                Ok(Ok(Ok(Answer::Models(ids)))) if !ids.is_empty() => {
                    let listed = ids.contains(&endpoint.config.model_name);
                    failures += usize::from(!listed);
                    format!("count={} listed={listed}", ids.len())
                }
                Ok(Ok(Ok(Answer::Probe(r)))) if r.expected_match => "match".into(),
                Ok(Ok(Ok(Answer::Probe(_)))) => {
                    failures += 1;
                    "review".into()
                }
                other => {
                    failures += 1;
                    match other {
                        Ok(Ok(Err(e))) => reason(&e),
                        Ok(Ok(Ok(_))) => "empty",
                        Ok(Err(_)) => "cancelled",
                        Err(_) => "timeout",
                    }
                    .into()
                }
            };
            println!("AUDIT llm {name} {verdict} {}", now.elapsed().as_millis());
            checked += 1;
        }
    }
    assert!(
        checked != 0 && failures == 0,
        "{failures} failed out of {checked} LLM requests"
    );
}
