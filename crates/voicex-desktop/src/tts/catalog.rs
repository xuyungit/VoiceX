//! Online voice discovery. Only the worker owns the API key. No
//! provider error body, custom voice description or preview text reaches UI.
use super::{AppSettings, TtsVoice, aliyun, azure, cloud_http_client, voice};
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, time::Duration};
use voicex_core::storage::{
    Database, StorageError, get_user_config_value_in, set_user_config_value_in,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Scope([u8; 32]);

impl Scope {
    pub fn fingerprint(self) -> String {
        hex::encode(self.0)
    }
}

pub const DAY: i64 = 24 * 60 * 60;

#[derive(Serialize, Deserialize)]
pub struct CachedVoices {
    pub fetched: i64,
    pub voices: Vec<TtsVoice>,
}

pub fn cache_key(scope: Scope) -> String {
    format!("tts_voices_v1:{}", scope.fingerprint())
}

impl CachedVoices {
    pub fn read(conn: &rusqlite::Connection, scope: Scope) -> Result<Option<Self>, StorageError> {
        get_user_config_value_in(conn, &cache_key(scope))?
            .map(|json| {
                serde_json::from_str(&json)
                    .map_err(|e| StorageError::SerializeFailed(e.to_string()))
            })
            .transpose()
    }

    pub fn store(&self, db: &Database, scope: Scope) -> Result<(), StorageError> {
        set_user_config_value_in(
            db.connection(),
            &cache_key(scope),
            &serde_json::to_string(self)
                .map_err(|e| StorageError::SerializeFailed(e.to_string()))?,
        )?;
        // Bound account churn without reading every regional catalog into Rust.
        db.connection().execute(
            "DELETE FROM user_config WHERE key IN (
                SELECT key FROM user_config WHERE key GLOB 'tts_voices_v1:*'
                ORDER BY CASE WHEN json_valid(value) THEN json_extract(value, '$.fetched') END DESC,
                         rowid DESC LIMIT -1 OFFSET 32
            )",
            [],
        )?;
        Ok(())
    }

    pub fn fresh(&self, now: i64) -> bool {
        (0..DAY).contains(&now.saturating_sub(self.fetched))
    }
}

pub struct Query {
    key: String,
    source: Source,
}

enum Source {
    Edge,
    Azure(String),
    Aliyun(String),
}

#[derive(Debug, PartialEq)]
pub enum Error {
    Region,
    Http(u16),
    Network,
    Invalid,
    Timeout,
}

impl Query {
    pub fn from_settings(s: &AppSettings) -> Option<Self> {
        let (key, source) = match s.tts_provider_type.as_str() {
            voice::PROVIDER_EDGE => {
                return Some(Self {
                    key: String::new(),
                    source: Source::Edge,
                });
            }
            voice::PROVIDER_AZURE => (
                &s.azure_tts_api_key,
                Source::Azure(
                    azure::checked_region(&s.azure_tts_region)
                        .unwrap_or(&s.azure_tts_region)
                        .to_owned(),
                ),
            ),
            voice::PROVIDER_ALIYUN if aliyun::supports_custom_voices(&s.aliyun_tts_model) => (
                &s.aliyun_tts_api_key,
                Source::Aliyun(s.aliyun_tts_model.clone()),
            ),
            _ => return None,
        };
        let key = key.trim();
        (!key.is_empty()).then(|| Self {
            key: key.into(),
            source,
        })
    }

    pub fn scope(&self) -> Scope {
        let (provider, selector): (&str, &str) = match &self.source {
            Source::Edge => (voice::PROVIDER_EDGE, ""),
            Source::Azure(region) => (voice::PROVIDER_AZURE, region),
            Source::Aliyun(model) => (voice::PROVIDER_ALIYUN, model),
        };
        Scope(
            Sha256::new()
                .chain_update(provider)
                .chain_update([0])
                .chain_update(selector)
                .chain_update([0])
                .chain_update(&self.key)
                .finalize()
                .into(),
        )
    }

    pub async fn load(self, presets: Vec<TtsVoice>) -> Result<Vec<TtsVoice>, Error> {
        let edge = matches!(self.source, Source::Edge);
        let regional = matches!(self.source, Source::Azure(_));
        let online = tokio::time::timeout(Duration::from_secs(15), async {
            match self.source {
                Source::Edge => super::edge::online_voices()
                    .await
                    .map_err(|_| Error::Network),
                Source::Azure(region) => {
                    let client = cloud_http_client().map_err(|_| Error::Network)?;
                    let url =
                        azure::speech_url(&region, "voices/list").map_err(|_| Error::Region)?;
                    azure_voices(&client, &url, &self.key).await
                }
                Source::Aliyun(model) => {
                    let client = cloud_http_client().map_err(|_| Error::Network)?;
                    let url = format!("{}/api/v1/services/audio/tts/customization", aliyun::HOST);
                    aliyun_voices(&client, &url, &self.key, &model).await
                }
            }
        })
        .await
        .map_err(|_| Error::Timeout)??;
        Ok(if edge {
            online
        } else {
            combine(presets, online, regional)
        })
    }
}

async fn fetch<T: serde::de::DeserializeOwned>(request: RequestBuilder) -> Result<T, Error> {
    let response = request.send().await.map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    response.json().await.map_err(|_| Error::Invalid)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AzureVoice {
    #[serde(default)]
    secondary_locale_list: Vec<String>,
    short_name: String,
    local_name: String,
    locale: String,
}

async fn azure_voices(client: &Client, url: &str, key: &str) -> Result<Vec<TtsVoice>, Error> {
    let rows: Vec<AzureVoice> =
        fetch(client.get(url).header("Ocp-Apim-Subscription-Key", key)).await?;
    if rows.is_empty()
        || rows
            .iter()
            .any(|v| v.short_name.trim().is_empty() || v.locale.trim().is_empty())
    {
        return Err(Error::Invalid);
    }
    Ok(rows
        .into_iter()
        .map(|v| TtsVoice {
            secondary: v.secondary_locale_list,
            name: if v.local_name.is_empty() {
                v.short_name.clone()
            } else {
                v.local_name
            },
            language: v.locale,
            id: v.short_name,
        })
        .collect())
}

#[derive(Deserialize)]
struct Enrollment {
    output: EnrollmentOutput,
}
#[derive(Deserialize)]
struct EnrollmentOutput {
    voice_list: Vec<EnrollmentVoice>,
}
#[derive(Deserialize)]
struct EnrollmentVoice {
    voice_id: String,
    target_model: Option<String>,
    status: String,
}

impl EnrollmentVoice {
    fn available(&self, model: &str) -> bool {
        // Older list replies omit target_model. IDs end in [-vd]-prefix-id.
        self.status == "OK"
            && !self.voice_id.trim().is_empty()
            && match self.target_model.as_deref() {
                Some(target) => target == model,
                None => self
                    .voice_id
                    .rsplitn(3, '-')
                    .nth(2)
                    .is_some_and(|name| name.strip_suffix("-vd").unwrap_or(name) == model),
            }
    }
}

async fn aliyun_voices(
    client: &Client,
    url: &str,
    key: &str,
    model: &str,
) -> Result<Vec<TtsVoice>, Error> {
    const PAGE_SIZE: usize = 10;
    let mut voices = Vec::new();
    let mut seen = HashSet::new();
    for page in 0..100 {
        let body = serde_json::json!({
            "model": "voice-enrollment",
            "input": {"action":"list_voice", "page_index":page, "page_size":PAGE_SIZE}
        });
        let reply: Enrollment = fetch(client.post(url).bearer_auth(key).json(&body)).await?;
        let rows = reply.output.voice_list;
        let last = rows.len() < PAGE_SIZE;
        let before = seen.len();
        for row in rows {
            if seen.insert(row.voice_id.clone()) && row.available(model) {
                // Custom voices do not advertise a locale. Both ordinary
                // and translated reading may use them.
                let name = row
                    .voice_id
                    .strip_prefix(model)
                    .and_then(|s| s.strip_prefix('-'))
                    .unwrap_or(&row.voice_id);
                voices.push(TtsVoice {
                    secondary: Vec::new(),
                    name: name.into(),
                    id: row.voice_id,
                    language: String::new(),
                });
            }
        }
        if last {
            return Ok(voices);
        }
        if before == seen.len() {
            return Err(Error::Invalid);
        }
    }
    Err(Error::Invalid)
}

/// Azure lists the region's entire catalog. Aliyun lists only account voices.
fn combine(mut presets: Vec<TtsVoice>, online: Vec<TtsVoice>, azure_region: bool) -> Vec<TtsVoice> {
    if azure_region {
        let available: std::collections::HashMap<_, _> =
            online.iter().map(|v| (&v.id, v)).collect();
        presets.retain_mut(|v| {
            if let Some(item) = available.get(&v.id) {
                v.secondary.clone_from(&item.secondary);
                true
            } else {
                false
            }
        });
    }
    let mut seen: HashSet<_> = presets.iter().map(|v| v.id.clone()).collect();
    presets.extend(online.into_iter().filter(|v| seen.insert(v.id.clone())));
    presets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(id: &str) -> TtsVoice {
        TtsVoice {
            secondary: Vec::new(),
            id: id.into(),
            name: id.into(),
            language: "en-US".into(),
        }
    }

    #[test]
    fn regional_lists_keep_available_favorites_first_and_account_lists_extend_presets() {
        for (regional, expected) in [(true, vec!["b", "c"]), (false, vec!["a", "b", "c"])] {
            let result = combine(
                vec![voice("a"), voice("b")],
                vec![voice("c"), voice("b"), voice("c")],
                regional,
            );
            assert_eq!(
                result.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn account_voices_require_ready_status_and_the_exact_model() {
        let model = aliyun::MODEL_COSYVOICE_V35;
        let mut row = EnrollmentVoice {
            voice_id: format!("{model}-vd-team-123"),
            target_model: None,
            status: "OK".into(),
        };
        assert!(row.available(model));
        assert!(!row.available("cosyvoice-v3.5"));
        row.target_model = Some(aliyun::MODEL_COSYVOICE.into());
        assert!(!row.available(model));
        row.status = "DEPLOYING".into();
        assert!(!row.available(aliyun::MODEL_COSYVOICE));
    }
}

#[cfg(all(test, feature = "integration-tests"))]
mod loopback {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    async fn fixture(
        replies: Vec<(u16, serde_json::Value)>,
    ) -> (String, tokio::task::JoinHandle<Vec<(String, String)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/voices", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut calls = Vec::new();
            for (code, response) in replies {
                let mut socket = BufReader::new(listener.accept().await.unwrap().0);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(socket.read_line(&mut headers).await.unwrap() > 0);
                }
                let headers = headers.to_ascii_lowercase();
                let size = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .map_or(0, |s| s.parse().unwrap());
                let mut body = vec![0; size];
                socket.read_exact(&mut body).await.unwrap();
                calls.push((headers, String::from_utf8(body).unwrap()));
                let body = response.to_string();
                let response = format!(
                    "HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            calls
        });
        (url, task)
    }

    #[tokio::test]
    async fn azure_uses_the_region_header_and_rejects_empty_or_denied_catalogs() {
        let (url, task) = fixture(vec![
            (
                200,
                json!([{"ShortName":"en-US-JennyNeural","LocalName":"Jenny","Locale":"en-US","SecondaryLocaleList":["de-DE"]}]),
            ),
            (200, json!([])),
            (403, json!({"message":"private details"})),
        ])
        .await;
        let client = cloud_http_client().unwrap();
        let voices = azure_voices(&client, &url, "synthetic").await.unwrap();
        assert_eq!(voices[0].id, "en-US-JennyNeural");
        assert_eq!(voices[0].name, "Jenny");
        assert_eq!(voices[0].secondary, ["de-DE"]);
        assert_eq!(
            azure_voices(&client, &url, "synthetic").await.unwrap_err(),
            Error::Invalid
        );
        assert_eq!(
            azure_voices(&client, &url, "synthetic").await.unwrap_err(),
            Error::Http(403)
        );
        for (headers, body) in task.await.unwrap() {
            assert!(
                headers.starts_with("get /voices ")
                    && headers.contains("ocp-apim-subscription-key: synthetic")
            );
            assert!(body.is_empty());
        }
    }

    #[tokio::test]
    async fn aliyun_pages_before_filtering_and_deduplicates_ready_voices() {
        let model = aliyun::MODEL_COSYVOICE_V35;
        let first = (0..10)
            .map(|i| json!({"voice_id":format!("other-{i}"),"target_model":"other","status":"OK"}))
            .collect::<Vec<_>>();
        let ready = json!({"voice_id":"cosyvoice-v3.5-flash-vd-user-abc","status":"OK"});
        let (url,task)=fixture(vec![
            (200,json!({"output":{"voice_list":first}})),
            (200,json!({"output":{"voice_list":[ready,ready,{"voice_id":"clone","target_model":model,"status":"OK"}]}})),
        ]).await;
        let voices = aliyun_voices(&cloud_http_client().unwrap(), &url, "synthetic", model)
            .await
            .unwrap();
        assert_eq!(voices.len(), 2);
        assert_eq!(voices[0].id, ready["voice_id"]);
        assert_eq!(voices[1].id, "clone");
        for (page, (headers, body)) in task.await.unwrap().iter().enumerate() {
            assert!(
                headers.starts_with("post /voices ")
                    && headers.contains("authorization: bearer synthetic")
            );
            let request: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(
                request,
                json!({"model":"voice-enrollment","input":{"action":"list_voice","page_index":page,"page_size":10}})
            );
        }
    }
}
