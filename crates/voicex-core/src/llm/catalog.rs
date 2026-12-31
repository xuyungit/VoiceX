//! Provider model discovery shared by the desktop hosts. Credentials belong only to the requested host.
use super::{LLMApiMode, LLMProviderType, is_official_openai_base_url};
use serde::Deserialize;
use std::time::Duration;

/// The Models API lists IDs without endpoint capability metadata. Prefer
/// stable aliases for general-purpose text models as picker suggestions.
pub fn is_openai_text_model_alias(id: &str) -> bool {
    static TEXT_ALIAS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^gpt-[56](?:\.[0-9]+)?(?:-(?:astra|sol|terra|luna|mini|nano))?$",
            r"|^gpt-(?:4o(?:-mini)?|4\.1(?:-(?:mini|nano))?)$",
            r"|^o(?:3(?:-mini)?|4-mini)$"
        ))
        .expect("OpenAI model alias pattern must be valid")
    });
    TEXT_ALIAS.is_match(id)
}

fn catalog_client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.without_url().to_string())?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

fn model_list_provider_error(provider: &str, error: &serde_json::Value) -> String {
    // A gateway can echo credentials in its error body.
    let code = error
        .get("code")
        .and_then(serde_json::Value::as_u64)
        .filter(|code| (400..=599).contains(code));
    match code {
        Some(code) => format!("{provider} models request rejected (provider status {code})"),
        None => format!("{provider} models request rejected by provider"),
    }
}

const MAX_MODEL_LIST_PAGES: usize = 20;

async fn fetch_model_list<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
    provider: &str,
) -> Result<T, String> {
    let response = request
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let status = response.status();
    if !status.is_success() {
        if provider == "Gemini"
            && status == reqwest::StatusCode::BAD_REQUEST
            && let Ok(error) = response.json::<serde_json::Value>().await
            && error["error"]["details"]
                .as_array()
                .is_some_and(|details| details.iter().any(|d| d["reason"] == "API_KEY_INVALID"))
        {
            return Err("Gemini models API_KEY_INVALID".into());
        }
        return Err(format!("{provider} models HTTP {}", status.as_u16()));
    }
    response
        .json()
        .await
        .map_err(|e| e.without_url().to_string())
}

/// Bailian publishes a separate, paginated catalog on the same regional host.
/// Custom gateways and plan-specific paths use their own `/models` route.
pub fn qwen_catalog_url(base: &reqwest::Url) -> Option<reqwest::Url> {
    let host = base.host_str()?;
    let dashscope = matches!(
        host,
        "dashscope.aliyuncs.com"
            | "dashscope-intl.aliyuncs.com"
            | "dashscope-us.aliyuncs.com"
            | "cn-hongkong.dashscope.aliyuncs.com"
    ) || host.ends_with(".maas.aliyuncs.com");
    if base.scheme() != "https"
        || !dashscope
        || base.path().trim_end_matches('/') != "/compatible-mode/v1"
    {
        return None;
    }
    let mut endpoint = base.clone();
    endpoint.set_path("/api/v1/models");
    Some(endpoint)
}

pub async fn list_qwen_models(
    client: &reqwest::Client,
    endpoint: reqwest::Url,
    api_key: &str,
) -> Result<Vec<String>, String> {
    bailian::query(client, &endpoint, api_key, Purpose::Selection).await
}

pub mod bailian;

pub async fn list_llm_models(
    provider: LLMProviderType,
    api_mode: LLMApiMode,
    base_url: String,
    api_key: String,
) -> Result<Vec<String>, String> {
    provider_models(provider, api_mode, base_url, api_key, Purpose::Selection).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Check,
    Selection,
}

impl Purpose {
    fn page_size(self) -> usize {
        match self {
            Self::Check => 1,
            Self::Selection => 100,
        }
    }
}

/// Only validate the first directory response. A listing can be valid even
/// when none of its models match the text picker or it contains no entries.
pub async fn check_connection(
    provider: LLMProviderType,
    api_mode: LLMApiMode,
    base_url: String,
    api_key: String,
) -> Result<(), String> {
    provider_models(provider, api_mode, base_url, api_key, Purpose::Check)
        .await
        .map(drop)
}

async fn provider_models(
    provider: LLMProviderType,
    api_mode: LLMApiMode,
    base_url: String,
    api_key: String,
    purpose: Purpose,
) -> Result<Vec<String>, String> {
    if provider == LLMProviderType::Gemini
        || (provider == LLMProviderType::Custom && api_mode == LLMApiMode::Gemini)
    {
        let base_url = (provider == LLMProviderType::Custom).then_some(base_url);
        return gemini_catalog(base_url, api_key, purpose).await;
    }

    let base_url = base_url.trim();
    let api_key = api_key.trim();
    let mut endpoint = reqwest::Url::parse(base_url).map_err(|_| "Invalid model list base URL")?;
    let client = catalog_client()?;
    if provider == LLMProviderType::Qwen {
        if let Some(catalog) = qwen_catalog_url(&endpoint) {
            return bailian::query(&client, &catalog, api_key, purpose).await;
        }
    }
    let anthropic = provider == LLMProviderType::Anthropic;
    if anthropic {
        endpoint = reqwest::Url::parse(&super::anthropic_api_url(base_url, "models"))
            .map_err(|_| "Invalid Anthropic model list base URL")?;
    } else {
        endpoint.set_path(&format!("{}/models", endpoint.path().trim_end_matches('/')));
    }

    #[derive(Deserialize)]
    struct ModelList {
        data: Option<Vec<Model>>,
        error: Option<serde_json::Value>,
        #[serde(default)]
        has_more: bool,
        last_id: Option<String>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        shutdown_date: Option<chrono::NaiveDate>,
        #[serde(default)]
        status: serde_json::Value,
        #[serde(default)]
        api_supported: serde_json::Value,
    }

    let name = provider.display_name();
    let official_openai = is_official_openai_base_url(base_url);
    let ark = provider == LLMProviderType::Volcengine;
    let today = chrono::Utc::now().date_naive();
    let mut ids = Vec::new();
    let mut after_id = None;
    for _ in 0..MAX_MODEL_LIST_PAGES {
        let mut request = client.get(endpoint.clone());
        if anthropic {
            request = request
                .header("x-api-key", api_key)
                .header("anthropic-version", super::ANTHROPIC_VERSION)
                .query(&[("limit", purpose.page_size())]);
            if let Some(cursor) = after_id.as_deref() {
                request = request.query(&[("after_id", cursor)]);
            }
        } else if !api_key.is_empty() {
            request = request.bearer_auth(api_key);
        }
        let page: ModelList = fetch_model_list(request, name).await?;
        if let Some(err) = page.error {
            return Err(model_list_provider_error(name, &err));
        }
        let data = page
            .data
            .ok_or_else(|| format!("{name} models response missing `data` field"))?;
        if purpose == Purpose::Check {
            return Ok(ids);
        }
        ids.extend(data.into_iter().filter_map(|model| {
            if official_openai
                && (!is_openai_text_model_alias(&model.id)
                    || model.shutdown_date.is_some_and(|date| today >= date))
            {
                return None;
            }
            if ark
                && (model.status.as_str() == Some("Shutdown")
                    || model.api_supported.as_object().is_some_and(|api| {
                        api.get("chat/completions")
                            .and_then(serde_json::Value::as_bool)
                            != Some(true)
                    }))
            {
                return None;
            }
            Some(model.id)
        }));
        if !anthropic || !page.has_more {
            ids.sort_unstable();
            ids.dedup();
            return Ok(ids);
        }
        match page
            .last_id
            .filter(|id| !id.is_empty() && Some(id) != after_id.as_ref())
        {
            Some(cursor) => after_id = Some(cursor),
            None => return Err("Invalid Anthropic models pagination".into()),
        }
    }
    Err("Anthropic models exceeded the page limit".into())
}

/// Fetch available Gemini models from the Gemini `models.list` endpoint.
///
/// When `base_url` is omitted or matches Google's official endpoint, results are
/// filtered to `gemini-*` text models suitable for dictation polishing and
/// correction; custom relay URLs skip the strict official filter so custom
/// aliases remain visible.
pub async fn list_gemini_models(
    base_url: Option<String>,
    api_key: String,
) -> Result<Vec<String>, String> {
    gemini_catalog(base_url, api_key, Purpose::Selection).await
}

async fn gemini_catalog(
    base_url: Option<String>,
    api_key: String,
    purpose: Purpose,
) -> Result<Vec<String>, String> {
    let resolved_base = base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| super::default_gemini_base_url());
    let official = super::is_official_gemini_base_url(resolved_base);
    let endpoint = super::gemini_models_url(resolved_base);
    let client = catalog_client()?;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GeminiModelList {
        models: Option<Vec<GeminiModelEntry>>,
        error: Option<serde_json::Value>,
        next_page_token: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct GeminiModelEntry {
        name: String,
        #[serde(default)]
        supported_generation_methods: Vec<String>,
    }

    let mut ids: Vec<String> = Vec::new();
    let mut page_token: Option<String> = None;

    for _ in 0..MAX_MODEL_LIST_PAGES {
        let mut req = client
            .get(&endpoint)
            .query(&[("pageSize", purpose.page_size())]);
        if !api_key.trim().is_empty() {
            req = req.header("x-goog-api-key", api_key.trim());
        }
        if let Some(token) = page_token.as_deref().filter(|t| !t.is_empty()) {
            req = req.query(&[("pageToken", token)]);
        }
        let parsed: GeminiModelList = fetch_model_list(req, "Gemini").await?;
        if let Some(err) = parsed.error {
            return Err(model_list_provider_error("Gemini", &err));
        }
        let entries = parsed
            .models
            .ok_or_else(|| "Gemini models response missing `models` field".to_string())?;
        if purpose == Purpose::Check {
            return Ok(ids);
        }
        for entry in entries {
            let short_id = entry
                .name
                .trim()
                .strip_prefix("models/")
                .unwrap_or(entry.name.trim());
            if short_id.is_empty() {
                continue;
            }
            let supports_generate = entry
                .supported_generation_methods
                .iter()
                .any(|m| m == "generateContent");
            if official {
                if supports_generate && crate::gemini::is_suitable_polishing_model(short_id) {
                    ids.push(short_id.to_string());
                }
            } else if entry.supported_generation_methods.is_empty() || supports_generate {
                ids.push(short_id.to_string());
            }
        }
        match parsed.next_page_token.filter(|t| !t.is_empty()) {
            Some(next) if page_token.as_deref() != Some(next.as_str()) => {
                page_token = Some(next);
            }
            _ => break,
        }
    }

    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}
