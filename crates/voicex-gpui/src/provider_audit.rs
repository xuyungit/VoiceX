//! Manual provider checks, including billable model probes. Only the opt-in
//! test binary reads the supplied settings. Never use live dictation or history.
//! Reports contain fixed catalog labels and verdicts, never keys, URLs, server
//! bodies, user-defined names, model IDs from the database, or free-form errors.
use crate::reading::EngineExt;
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
    let Ok(mut s) = serde_json::from_str(&raw).and_then(voicex_core::storage::decode_settings)
    else {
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
                extended_hotwords: v.extended_hotwords,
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
        serde_json::from_str(include_str!("../../../assets/config/asr/models.json")).unwrap();
    for model in catalog["models"].as_array().unwrap() {
        if model["hidden"] == true {
            continue;
        }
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
#[ignore = "network: run only the connection checks with saved credentials, without inference"]
async fn connections() {
    use crate::connection_check::{checkable, verify};
    use voicex_core::settings::services::{BAILIAN, ROUTES};
    let settings = settings();
    for (i, a) in settings.services.accounts.iter().enumerate() {
        let slot = match a.slot.as_str() {
            s if ROUTES.contains(&s) || s == BAILIAN => s,
            s if s.starts_with("custom:") => "custom",
            _ => "unknown",
        };
        let label = format!("connections/{slot}");
        if !selected(&label) {
            continue;
        }
        if !a.complete() || !checkable(a) {
            println!("{label}/{i} skipped");
            continue;
        }
        let start = Instant::now();
        let result = verify(a).await;
        println!("{label}/{i} {result:?} {}ms", start.elapsed().as_millis());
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
        asr::Sample { change, reply }.start(Some(&s), None);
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
            .start(Some(&s), None, None);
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

#[tokio::test]
#[ignore = "query the Azure and Aliyun voice catalogs with saved TTS credentials"]
async fn voice_catalogs() {
    use crate::{
        reading::Engine as Speech,
        tts::{aliyun, catalog::Query},
    };
    let mut s = settings();
    let mut checked = 0;
    let mut failed = 0;
    for engine in [Speech::Azure, Speech::Aliyun] {
        if !selected(engine.id()) {
            continue;
        }
        s.tts_provider_type = engine.id().into();
        s.aliyun_tts_model = aliyun::MODEL_COSYVOICE_V35.into();
        let Some(query) = Query::from_settings(&s) else {
            eprintln!("{} skipped (no TTS key)", engine.id());
            continue;
        };
        checked += 1;
        match query.load(Vec::new()).await {
            Ok(voices) => eprintln!("{} listed {} voices", engine.id(), voices.len()),
            Err(error) => {
                eprintln!("{} lookup failed: {error:?}", engine.id());
                failed += 1;
            }
        }
    }
    assert!(
        checked > 0 && failed == 0,
        "{failed} failed out of {checked} voice lookups"
    );
}

/// Exercise the real streaming endpoints and the application MP3 decoder.
/// Do not play audio, open a window or read the selection. Custom instructions
/// are intentionally excluded from the probe payload.
#[tokio::test]
#[ignore = "billable: synthetic speech with saved Lab voices"]
async fn cloud_reading() {
    use crate::tts::{
        self, aliyun, decode, piece::RENDER_SAMPLE_RATE, voice as controller, volcengine,
    };
    use voicex_core::settings::SeedTtsModel;
    let mut s = settings();
    s.aliyun_tts_instruction.clear();
    s.openai_tts_instruction.clear();
    s.gemini_tts_instruction.clear();
    s.volc_tts_instruction_v3.clear();
    use crate::reading::Engine as Speech;
    let mut failed = 0;
    let mut attempted = 0;
    let cases = [
        ("deepgram:flux", Speech::Deepgram),
        ("seed-tts-2.0", Speech::Volcengine),
        ("doubao-seed-tts-3.0", Speech::Volcengine),
    ]
    .into_iter()
    .chain(aliyun::models().map(|id| (id, Speech::Aliyun)))
    .chain(
        voicex_core::settings::OPENAI_TTS
            .models
            .iter()
            .map(|m| (m.id.as_str(), Speech::OpenAi)),
    )
    .chain(
        voicex_core::settings::GEMINI_TTS
            .models
            .iter()
            .map(|m| (m.id.as_str(), Speech::Gemini)),
    )
    .chain(
        [
            Speech::AssemblyAi,
            Speech::Deepgram,
            Speech::Mimo,
            Speech::DeepSeek,
            Speech::Azure,
            Speech::Edge,
        ]
        .map(|e| (e.id(), e)),
    );
    for (label, engine) in cases {
        if !selected(label) {
            continue;
        }
        s.tts_provider_type = engine.id().into();
        match engine {
            Speech::Deepgram => {
                use voicex_core::settings::DeepgramTtsModel;
                s.deepgram_tts_model = if label == "deepgram:flux" {
                    DeepgramTtsModel::Flux
                } else {
                    DeepgramTtsModel::Aura2
                };
            }
            Speech::Volcengine => s.volc_tts_model = label.parse::<SeedTtsModel>().unwrap(),
            Speech::Aliyun => s.aliyun_tts_model = label.into(),
            Speech::OpenAi => s.openai_tts_model = label.into(),
            Speech::Gemini => s.gemini_tts_model = label.into(),
            _ => (),
        }
        let sample = if engine == Speech::Deepgram {
            tts::deepgram::preview(&s).expect("saved Deepgram voice")
        } else {
            "这是一段语音合成测试。"
        };
        let request = controller::voice_request(&s, sample.into());
        if label == aliyun::MODEL_COSYVOICE_V35 && request.voice.is_none() {
            println!("{label}: skipped (custom voice required)");
            continue;
        }
        if engine.credential(&s).is_some_and(|k| k.trim().is_empty()) {
            println!("{label}: skipped (no key)");
            continue;
        }
        let slot = tts::SessionSlot::default();
        let token = slot.claim();
        let start = Instant::now();
        attempted += 1;
        let result = tokio::time::timeout(Duration::from_secs(35), async {
            if matches!(
                engine,
                Speech::DeepSeek
                    | Speech::Mimo
                    | Speech::OpenAi
                    | Speech::Gemini
                    | Speech::AssemblyAi
                    | Speech::Deepgram
            ) {
                return tts::probe_pcm(&s, &request, &token).await;
            }
            let mut audio = Vec::new();
            let mut sink = |_, _, _: &str, bytes: Vec<u8>| {
                audio.extend(bytes);
                Ok(())
            };
            match engine {
                Speech::Volcengine => {
                    volcengine::render(
                        volcengine::VolcengineConfig::from_settings(&s),
                        &request,
                        &token,
                        &mut sink,
                    )
                    .await?
                }
                Speech::Aliyun => {
                    aliyun::render(
                        aliyun::AliyunConfig::from_settings(&s),
                        &request,
                        &token,
                        &mut sink,
                    )
                    .await?
                }
                Speech::Azure => {
                    tts::azure::render(
                        tts::azure::AzureConfig::from_settings(&s),
                        &request,
                        &token,
                        &mut sink,
                    )
                    .await?
                }
                Speech::Edge => tts::edge::render(&request, &token, &mut sink).await?,
                _ => unreachable!(),
            }
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(audio).unwrap();
            drop(tx);
            let mut samples = Vec::new();
            decode::decode_mp3_stream(
                decode::ChunkSource::new(rx, token.clone()),
                RENDER_SAMPLE_RATE,
                |pcm| {
                    samples.extend_from_slice(pcm);
                    true
                },
            )
            .map_err(|_| "decode".to_owned())?;
            Ok(samples)
        })
        .await;
        slot.release();
        let verdict = match result {
            Err(_) => "timeout",
            Ok(Err(e)) => reason(&e),
            Ok(Ok(audio))
                if audio.len() >= RENDER_SAMPLE_RATE as usize / 2
                    && audio.iter().any(|v| v.abs() > 0.001) =>
            {
                println!(
                    "{label}: ok {} samples {} ms",
                    audio.len(),
                    start.elapsed().as_millis()
                );
                continue;
            }
            Ok(Ok(_)) => "short-or-silent",
        };
        failed += 1;
        println!("{label}: {verdict}");
    }
    assert!(attempted > 0);
    assert_eq!(failed, 0);
}
