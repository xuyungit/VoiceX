//! Only probe the account being saved, using its configured service. Never
//! infer model permissions from a catalog or send a prompt, audio or history.
use crate::{i18n::tr, tts};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tokio::sync::oneshot;
use voicex_core::settings::services::Capability;
use voicex_core::storage::{Database, get_user_config_value_in, set_user_config_value_in};
use voicex_core::{
    llm::{self, catalog::bailian},
    settings::services::{Account, BAILIAN, VOLC_ASR, VOLC_TTS, defaults, volc_official},
};
use voicex_desktop::asr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    Authentication,
    Permission,
    Limited,
    Timeout,
    Unconfirmed,
}
impl From<voicex_desktop::network::ConnectionError> for Failure {
    fn from(error: voicex_desktop::network::ConnectionError) -> Self {
        use voicex_desktop::network::ConnectionError;
        match error {
            ConnectionError::Authentication => Self::Authentication,
            ConnectionError::Permission => Self::Permission,
            ConnectionError::Limited => Self::Limited,
            ConnectionError::Unconfirmed => Self::Unconfirmed,
        }
    }
}
impl Failure {
    pub fn message(self) -> &'static str {
        tr(match self {
            Self::Authentication => "认证失败，请检查凭据和地域",
            Self::Permission => "验证接口权限不足",
            Self::Limited => "请求受限，请稍后重试",
            Self::Timeout => "验证超时，请重试",
            Self::Unconfirmed => "未能确认连接，请重试",
        })
    }
    fn http(status: u16) -> Self {
        match status {
            401 => Self::Authentication,
            403 => Self::Permission,
            429 => Self::Limited,
            _ => Self::Unconfirmed,
        }
    }
    pub fn catalog(message: &str) -> Self {
        if message == "Gemini models API_KEY_INVALID" {
            return Self::Authentication;
        }
        // The shared catalog client only exposes sanitized errors.
        message
            .rsplit_once(" models HTTP ")
            .and_then(|(_, s)| s.parse().ok())
            .map(Self::http)
            .unwrap_or(Self::Unconfirmed)
    }
}

fn assembly_result(status: u16, body: &serde_json::Value) -> Result<(), Failure> {
    match status {
        200 if body["token"].as_str().is_some_and(|v| !v.trim().is_empty()) => Ok(()),
        404 if body["detail"] == "Invalid API key" => Err(Failure::Authentication),
        _ => Err(Failure::http(status)),
    }
}

fn scribe_result(status: u16, body: &serde_json::Value) -> Result<(), Failure> {
    if status == 200
        && body["token"]
            .as_str()
            .is_some_and(|token| !token.trim().is_empty())
    {
        return Ok(());
    }
    let detail = &body["detail"];
    if detail["status"] == "missing_permissions" || detail["code"] == "missing_permissions" {
        return Err(Failure::Permission);
    }
    Err(Failure::http(status))
}

fn provider(a: &Account) -> Option<&str> {
    match a.slot.as_str() {
        BAILIAN if a.bailian_region().is_some() => Some("qwen"),
        "asr:openai" if a.supports("llm:openai") => Some("openai"),
        "asr:gemini" if a.supports("llm:gemini") => Some("gemini"),
        slot if slot.starts_with("custom:") => {
            let url = reqwest::Url::parse(&a.access.target).ok()?;
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            (url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url.query().is_none()
                && (url.scheme() == "https" || local && url.scheme() == "http"))
                .then_some("custom")
        }
        slot => slot
            .strip_prefix("llm:")
            .filter(|p| crate::polish::catalog::official(p, &a.access.target)),
    }
}
#[derive(Clone, Copy)]
enum Probe {
    Speech,
    Google,
    Tencent,
    Baidu,
    Azure,
    Cohere,
    AssemblyAi,
    Deepgram,
    Soniox,
    ElevenLabs,
    OpenAiCompatible,
}
fn probe(a: &Account) -> Option<Probe> {
    let slot = a.slot.as_str();
    if slot == VOLC_ASR && volc_official(&a.access.target) {
        return Some(Probe::Speech);
    }
    if a.access.target.trim_end_matches('/') != defaults(slot).target.trim_end_matches('/') {
        return None;
    }
    Some(match slot {
        VOLC_TTS => Probe::Speech,
        "asr:google" => Probe::Google,
        "asr:tencent" => Probe::Tencent,
        "asr:baidu" => Probe::Baidu,
        "tts:azure" => Probe::Azure,
        "asr:cohere" => Probe::Cohere,
        "asr:assemblyai" => Probe::AssemblyAi,
        "asr:deepgram" => Probe::Deepgram,
        "asr:soniox" => Probe::Soniox,
        "asr:elevenlabs" => Probe::ElevenLabs,
        "asr:stepaudio" | "asr:mimo" | "tts:mimo" => Probe::OpenAiCompatible,
        _ => return None,
    })
}
pub fn checkable(a: &Account) -> bool {
    provider(a).is_some() || probe(a).is_some()
}

pub type Scope = (String, u64);

// Only IDs, revisions and categories belong in this device-local cache.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub result: Option<Result<(), Failure>>,
    pub denied: BTreeSet<Capability>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Snapshot(pub BTreeMap<String, (u64, State)>);
impl Snapshot {
    const KEY: &'static str = "connection_checks_v1";
    pub fn load(db: &Database) -> anyhow::Result<Self> {
        let Some(raw) = get_user_config_value_in(db.connection(), Self::KEY)? else {
            return Ok(Self::default());
        };
        Ok(serde_json::from_str(&raw)?)
    }
    pub fn store(self, db: &Database) -> anyhow::Result<()> {
        set_user_config_value_in(db.connection(), Self::KEY, &serde_json::to_string(&self)?)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    InvalidCredentials,
    Denied(Capability),
}

impl Issue {
    pub fn http(status: u16, service: Capability) -> Option<Self> {
        match status {
            401 => Some(Self::InvalidCredentials),
            403 => Some(Self::Denied(service)),
            _ => None,
        }
    }
    pub fn provider(message: &str, service: Capability) -> Option<Self> {
        let lower = message.to_ascii_lowercase();
        if lower.contains("proxy") {
            return None;
        }
        if lower.contains("missing_permissions") {
            return Some(Self::Denied(service));
        }
        if [
            "api_key_invalid",
            "invalid_api_key",
            "invalidapikey",
            "invalid api key",
        ]
        .iter()
        .any(|s| lower.contains(s))
        {
            return Some(Self::InvalidCredentials);
        }
        asr::http_status(&lower).and_then(|code| Self::http(code, service))
    }

    pub fn send(self, bus: &crate::Bus, scope: Scope) {
        let _ = bus.try_send(crate::Event::ConnectionIssue(scope, self));
    }
}

pub fn bound(s: &voicex_core::settings::AppSettings, slot: &str) -> Option<Scope> {
    s.services.bound(slot).map(|a| (a.id.clone(), a.revision))
}

pub fn llm_error(
    bus: &crate::Bus,
    s: &voicex_core::settings::AppSettings,
    task: voicex_core::settings::services::Task,
    failure: llm::Failure,
) {
    let llm::Failure::Http(status) = failure else {
        return;
    };
    let Some(issue) = Issue::http(status, Capability::Llm) else {
        return;
    };
    let model = s
        .services
        .tasks
        .get(&task)
        .cloned()
        .unwrap_or_else(|| s.default_model());
    if let Some(a) = s.services.get(&model.account) {
        issue.send(bus, (a.id.clone(), a.revision));
    }
}

// The ASR adapters convert errors to localized UI messages at several layers.
// Capture the dispatch-time binding before that conversion, including probes.
tokio::task_local! {
    static ASR_CALL: (crate::Bus, Scope);
}
pub struct AsrCall(Option<(crate::Bus, Scope)>);
impl AsrCall {
    pub fn new(s: &voicex_core::settings::AppSettings, bus: Option<&crate::Bus>) -> Self {
        Self(
            bus.cloned()
                .zip(bound(s, &format!("asr:{}", s.asr_provider_type))),
        )
    }
    pub async fn run<T>(self, request: impl Future<Output = T>) -> T {
        if let Some(context) = self.0 {
            ASR_CALL.scope(context, request).await
        } else {
            request.await
        }
    }
}
pub fn asr_failure(failure: &asr::AsrFailure) {
    if failure.kind != asr::AsrFailureKind::Auth || failure.is_proxy_error() {
        return;
    }
    let _ = ASR_CALL.try_with(|(bus, key)| {
        let issue = Issue::provider(&failure.technical_message, Capability::Asr)
            .unwrap_or(Issue::Denied(Capability::Asr));
        issue.send(bus, key.clone());
    });
}

pub struct Request {
    pub scope: Scope,
    pub reply: oneshot::Sender<Result<(), Failure>>,
}

impl Request {
    pub fn start(self, s: &voicex_core::settings::AppSettings) {
        let Self { scope, mut reply } = self;
        let Some(account) = s
            .services
            .get(&scope.0)
            .filter(|a| a.revision == scope.1 && a.complete())
            .cloned()
        else {
            return;
        };
        crate::runtime::spawn(async move {
            tokio::select! {
                _ = reply.closed() => (),
                result = verify(&account) => {
                    let _ = reply.send(result);
                }
            }
        });
    }
}

pub(crate) async fn verify(a: &Account) -> Result<(), Failure> {
    tokio::time::timeout(Duration::from_secs(12), probe_account(a))
        .await
        .unwrap_or(Err(Failure::Timeout))
}

async fn probe_account(a: &Account) -> Result<(), Failure> {
    if let Some(p) = provider(a) {
        if a.slot == BAILIAN {
            return bailian::check_connection(a)
                .await
                .map_err(|msg| Failure::catalog(&msg));
        }
        let (route, mode) = if p == "custom" {
            (
                a.access.clone(),
                llm::LLMApiMode::from_str(&a.access.resource),
            )
        } else {
            (
                a.for_slot(&format!("llm:{p}"))
                    .ok_or(Failure::Unconfirmed)?,
                llm::LLMApiMode::ChatCompletions,
            )
        };
        return llm::catalog::check_connection(
            llm::LLMProviderType::from_str(p),
            mode,
            route.target,
            route.key,
        )
        .await
        .map_err(|msg| Failure::catalog(&msg));
    }
    let probe = probe(a).ok_or(Failure::Unconfirmed)?;
    let key = a.access.key.trim();
    let client = asr::upload_client();
    let req = match probe {
        Probe::Speech => {
            return tts::volcengine::check_connection(
                key,
                a.legacy_volc().then_some(a.access.secondary.as_str()),
            )
            .await
            .map_err(Failure::from);
        }
        Probe::Baidu => {
            return asr::baidu_client::check_connection(key)
                .await
                .map_err(Failure::from);
        }

        Probe::Google => {
            return match asr::google_client::check_service_account(key).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(Failure::Authentication),
                Err(_) => Err(Failure::Unconfirmed),
            };
        }
        Probe::Tencent => asr::tencent_client::identity_request(a.access.secondary.trim(), key),
        Probe::Azure => {
            let region =
                tts::azure::checked_region(&a.access.resource).map_err(|_| Failure::Unconfirmed)?;
            client
                .post(format!(
                    "https://{region}.api.cognitive.microsoft.com/sts/v1.0/issueToken"
                ))
                .header("Ocp-Apim-Subscription-Key", key)
                .body("")
        }
        Probe::AssemblyAi => {
            let region = voicex_core::settings::services::assembly_region(&a.access.resource)
                .ok_or(Failure::Unconfirmed)?;
            client
                .post(format!("https://token.{region}.assemblyai.com/v1/token"))
                .header("Authorization", key)
                .json(&serde_json::json!({"product":"dictation","expires_in_seconds":1}))
        }
        Probe::Deepgram => client
            .get("https://api.deepgram.com/v1/auth/token")
            .header("Authorization", format!("Token {key}")),
        Probe::Soniox => client
            .get("https://api.soniox.com/v1/models")
            .bearer_auth(key),
        Probe::Cohere => client
            .post("https://api.cohere.com/v1/check-api-key")
            .bearer_auth(key)
            .body(""),
        // Restricted Scribe keys do not need user_read. Discard the token
        // immediately without opening a transcription session.
        Probe::ElevenLabs => client
            .post("https://api.elevenlabs.io/v1/single-use-token/realtime_scribe")
            .header("xi-api-key", key)
            .body(""),
        Probe::OpenAiCompatible => {
            let base = defaults(if a.slot == "tts:mimo" {
                "asr:mimo"
            } else {
                &a.slot
            })
            .target;
            client
                .get(format!("{}/models", base.trim_end_matches('/')))
                .bearer_auth(key)
        }
    };
    let response = req.send().await.map_err(|_| Failure::Unconfirmed)?;
    let status = response.status();
    if !status.is_success()
        && !matches!(probe, Probe::ElevenLabs)
        && !(matches!(probe, Probe::AssemblyAi) && status.as_u16() == 404)
    {
        return Err(Failure::http(status.as_u16()));
    }
    if matches!(probe, Probe::Azure) {
        let jwt = response.text().await.map_err(|_| Failure::Unconfirmed)?;
        let parts = jwt.trim().split('.');
        return if parts.clone().count() == 3 && parts.into_iter().all(|s| !s.is_empty()) {
            Ok(())
        } else {
            Err(Failure::Unconfirmed)
        };
    }
    let body: serde_json::Value = response.json().await.map_err(|_| Failure::Unconfirmed)?;
    if matches!(probe, Probe::AssemblyAi) {
        return assembly_result(status.as_u16(), &body);
    }
    if matches!(probe, Probe::ElevenLabs) {
        return scribe_result(status.as_u16(), &body);
    }
    if !body["error"].is_null() {
        return Err(Failure::Unconfirmed);
    }
    let listed = |v: &serde_json::Value| {
        v.as_array().is_some_and(|rows| {
            rows.is_empty()
                || rows
                    .iter()
                    .any(|m| m["id"].as_str().is_some_and(|id| !id.trim().is_empty()))
        })
    };
    let valid = match probe {
        Probe::Speech
        | Probe::Azure
        | Probe::Google
        | Probe::Baidu
        | Probe::AssemblyAi
        | Probe::ElevenLabs => {
            unreachable!()
        }
        Probe::Tencent => match body["Response"]["Error"]["Code"].as_str() {
            Some(
                "AuthFailure.SecretIdNotFound"
                | "AuthFailure.SignatureFailure"
                | "AuthFailure.SecretIdInvalid",
            ) => return Err(Failure::Authentication),
            Some("UnauthorizedOperation" | "AuthFailure.UnauthorizedOperation") => {
                return Err(Failure::Permission);
            }
            Some(_) => false,
            None => body["Response"]["AccountId"].is_string(),
        },
        Probe::Cohere => match body["valid"].as_bool() {
            Some(false) => return Err(Failure::Authentication),
            valid => valid == Some(true),
        },
        Probe::Deepgram => body["subject"].is_string() && body["scopes"].is_array(),
        Probe::Soniox => listed(&body["models"]),
        Probe::OpenAiCompatible => listed(&body["data"]),
    };
    if !valid {
        return Err(Failure::Unconfirmed);
    }
    Ok(())
}

#[test]
fn scribe_check_requires_a_token_and_distinguishes_restricted_keys() {
    use serde_json::json;
    assert_eq!(scribe_result(200, &json!({"token":"fixture"})), Ok(()));
    assert_eq!(
        scribe_result(200, &json!({"user_id":"user"})),
        Err(Failure::Unconfirmed)
    );
    for field in ["code", "status"] {
        let restricted = json!({"detail":{(field):"missing_permissions"}});
        assert_eq!(scribe_result(401, &restricted), Err(Failure::Permission));
    }
    assert_eq!(
        scribe_result(401, &json!({"detail":{"status":"invalid_api_key"}})),
        Err(Failure::Authentication)
    );
    assert_eq!(
        Issue::provider("HTTP 401 missing_permissions", Capability::Asr),
        Some(Issue::Denied(Capability::Asr))
    );
}

#[test]
fn assemblyai_probe_requires_a_token_and_distinguishes_an_unknown_route() {
    use serde_json::json;
    assert_eq!(
        assembly_result(200, &json!({"token":"short-lived"})),
        Ok(())
    );
    assert_eq!(
        assembly_result(200, &json!({"token":" "})),
        Err(Failure::Unconfirmed)
    );
    assert_eq!(
        assembly_result(404, &json!({"detail":"Not Found"})),
        Err(Failure::Unconfirmed)
    );
    assert_eq!(
        assembly_result(404, &json!({"detail":"Invalid API key"})),
        Err(Failure::Authentication)
    );
}

#[test]
fn model_failures_use_the_task_binding_and_only_report_auth_errors() {
    use voicex_core::settings::{AppSettings, services::Task};
    let mut s = AppSettings {
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "default".into(),
        llm_qwen_api_key: "pinned".into(),
        ..Default::default()
    };
    s.import_services();
    let pinned = s.model_for("qwen");
    let expected = pinned.account.clone();
    assert_ne!(expected, s.default_model().account);
    s.services.tasks.insert(Task::Translate, pinned);
    let (bus, events) = async_channel::unbounded();
    for code in [400, 404, 407, 429, 503, 403] {
        llm_error(&bus, &s, Task::Translate, llm::Failure::Http(code));
    }
    assert!(
        matches!(events.try_recv(),Ok(crate::Event::ConnectionIssue((id,_), Issue::Denied(Capability::Llm))) if id == expected)
    );
    assert!(events.is_empty());
    assert_eq!(
        Issue::provider("HTTP 401 Unauthorized", Capability::Tts),
        Some(Issue::InvalidCredentials)
    );
    assert_eq!(
        Issue::provider("proxy authentication HTTP 401", Capability::Asr),
        None
    );
    assert_eq!(
        Issue::provider("HTTP 429 request_id=401", Capability::Tts),
        None
    );
}

#[cfg(all(test, feature = "polish-integration"))]
#[tokio::test]
async fn model_check_requires_a_real_directory_and_never_sends_a_prompt() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut a = Account::new("custom:fixture");
    a.access.key = "fixture-key".into();
    a.access.target = format!("http://{}/v1", listener.local_addr().unwrap());
    for (mode, status, body, expected) in [
        (
            "gemini",
            200,
            r#"{"models":[{"name":"models/audio-only"}],"nextPageToken":"more"}"#,
            None,
        ),
        (
            "",
            200,
            r#"{"data":[{"id":"unrecognized-speech-only"}]}"#,
            None,
        ),
        ("", 200, r#"{"data":[]}"#, None),
        (
            "",
            200,
            r#"{"error":{"message":"fixture-key"}}"#,
            Some(Failure::Unconfirmed),
        ),
        ("", 401, "", Some(Failure::Authentication)),
        ("", 403, "", Some(Failure::Permission)),
        ("", 429, "", Some(Failure::Limited)),
        ("", 503, "", Some(Failure::Unconfirmed)),
    ] {
        a.access.resource = mode.into();
        let server = async {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(socket.read_line(&mut headers).await.unwrap(), 0);
            }
            let (path, auth) = if mode == "gemini" {
                ("/v1/models?pageSize=1", "x-goog-api-key: fixture-key")
            } else {
                ("/v1/models", "authorization: bearer fixture-key")
            };
            assert!(headers.starts_with(&format!("GET {path} HTTP/1.1\r\n")));
            assert!(headers.to_lowercase().lines().any(|line| line == auth));
            let reply = format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(verify(&a), server)
        })
        .await
        .unwrap();
        match expected {
            Some(e) => assert_eq!(result.unwrap_err(), e),
            None => result.unwrap(),
        }
    }
}
