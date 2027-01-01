//! Only the first-party check gets an installation token. The fallback, notes
//! and package use a separate client, including every redirect they follow.
use super::{Failure, Offer, Package, Release, Report, VERSION};
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use reqwest::{Client, Response, Url, header::HeaderValue};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const PUBLIC_KEY: &str = include_str!("../../../../assets/updater.pub");
const TOKEN: &str = "x-voicex-install-token";
const MAX_METADATA: usize = 2 * 1024 * 1024;
pub(super) const MAX_PACKAGE: usize = 512 * 1024 * 1024;
const OFFICIAL: Sources<'static> = Sources {
    mirror: "https://dl.wddgxs.com/latest.json",
    fallback: "https://github.com/xuyungit/VoiceX/releases/latest/download/latest.json",
    history: "https://dl.wddgxs.com/releases.json",
    github: "https://api.github.com/repos/xuyungit/VoiceX/releases?per_page=20",
};

struct Sources<'a> {
    mirror: &'a str,
    fallback: &'a str,
    history: &'a str,
    github: &'a str,
}

fn version(raw: &str) -> Option<Version> {
    Version::parse(raw.trim().trim_start_matches('v')).ok()
}

fn target() -> String {
    let os = if cfg!(windows) { "windows" } else { "darwin" };
    format!("{os}-{}", std::env::consts::ARCH)
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(flatten)]
    release: Note,
    platforms: BTreeMap<String, Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    url: String,
    signature: String,
}

#[derive(Deserialize)]
struct Note {
    #[serde(alias = "tag_name")]
    version: String,
    #[serde(alias = "body")]
    notes: Option<String>,
    #[serde(alias = "published_at")]
    pub_date: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

#[derive(Deserialize)]
struct History {
    releases: Vec<Note>,
}

impl Note {
    fn release(self) -> Option<Release> {
        let version = version(&self.version)?;
        if self.draft || self.prerelease || !version.pre.is_empty() {
            return None;
        }
        let date = self
            .pub_date
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
            .map(|d| d.date_naive().to_string());
        Some(Release {
            version,
            date,
            notes: self.notes.as_deref().unwrap_or_default().into(),
        })
    }
}

fn parse(bytes: &[u8], target: &str, current: &Version) -> Result<Report, &'static str> {
    let manifest: Manifest = serde_json::from_slice(bytes).map_err(|_| "invalid manifest JSON")?;
    let release = manifest
        .release
        .release()
        .ok_or("invalid or unstable release")?;
    if !release.version.cmp_precedence(current).is_gt() {
        return Ok(Report::Current);
    }
    let Some(artifact) = manifest.platforms.get(target) else {
        return Ok(Report::Waiting(release.version));
    };
    let url = Url::parse(&artifact.url).map_err(|_| "invalid package URL")?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err("disallowed package URL");
    }
    if artifact.signature.trim().is_empty() {
        return Err("missing package signature");
    }
    let package = Package {
        version: release.version.clone(),
        target: target.to_owned(),
        url: artifact.url.clone(),
        signature: artifact.signature.trim().to_owned(),
    };
    Ok(Report::Available(Offer {
        package,
        releases: vec![release],
    }))
}

fn merge(offer: &mut Offer, notes: Vec<Note>, current: &Version) {
    let mut intermediate = BTreeMap::new();
    for release in notes.into_iter().filter_map(Note::release) {
        if release.version.cmp_precedence(current).is_gt()
            && release
                .version
                .cmp_precedence(&offer.package.version)
                .is_lt()
        {
            intermediate
                .entry(release.version.clone())
                .or_insert(release);
        }
    }
    offer.releases.extend(intermediate.into_values().rev());
}

// Never format the request, URL, server response or underlying error chain.
fn network_error(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_dns() {
        "DNS"
    } else if error.is_connect() {
        "connection or TLS"
    } else if error.is_redirect() {
        "redirect"
    } else if error.is_builder() {
        "configuration"
    } else if error.is_body() || error.is_decode() {
        "response body"
    } else {
        "request"
    }
}

async fn send(
    source: &'static str,
    request: reqwest::RequestBuilder,
    seconds: u64,
) -> Option<Response> {
    request
        .timeout(Duration::from_secs(seconds))
        .send()
        .await
        .inspect_err(|e| log::warn!("Update {source} failed: {}", network_error(e)))
        .ok()
}

async fn bytes(
    source: &'static str,
    mut response: Response,
    limit: usize,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Option<Vec<u8>> {
    if response.status() != reqwest::StatusCode::OK {
        log::warn!(
            "Update {source} returned HTTP {}",
            response.status().as_u16()
        );
        return None;
    }
    let total = response.content_length();
    if total.is_some_and(|n| n > limit as u64) {
        log::warn!("Update {source} too large: expected={total:?} limit={limit}");
        return None;
    }
    let mut data = Vec::with_capacity(total.unwrap_or_default().min(1024 * 1024) as usize);
    let mut last = Instant::now();
    while let Some(chunk) = response
        .chunk()
        .await
        .inspect_err(|e| {
            log::warn!(
                "Update {source} read failed: {} received={} expected={total:?}",
                network_error(e),
                data.len()
            );
        })
        .ok()?
    {
        if chunk.len() > limit - data.len() {
            log::warn!("Update {source} exceeded {limit} bytes");
            return None;
        }
        data.extend_from_slice(&chunk);
        if last.elapsed() >= Duration::from_millis(200) {
            progress(data.len() as u64, total);
            last = Instant::now();
        }
    }
    let received = data.len() as u64;
    if received == 0 || total.is_some_and(|n| n != received) {
        log::warn!("Update {source} length mismatch: received={received} expected={total:?}");
        return None;
    }
    progress(received, Some(received));
    Some(data)
}

async fn metadata(request: reqwest::RequestBuilder) -> Option<Vec<u8>> {
    let response = send("history", request, 30).await?;
    bytes("history", response, MAX_METADATA, |_, _| {}).await
}

pub(super) struct Service<'a> {
    sources: Sources<'a>,
    first: Client,
    public: Client,
    token: Option<HeaderValue>,
    current: Version,
}

impl Service<'static> {
    pub(super) fn official(id: Option<String>) -> Result<Self, Failure> {
        let builder = || {
            voicex_desktop::network::with_rustls(Client::builder())
                .https_only(true)
                .user_agent("VoiceX-Updater")
                .referer(false)
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(30))
        };
        Self::new(OFFICIAL, id, builder)
    }
}

impl<'a> Service<'a> {
    fn new(
        sources: Sources<'a>,
        id: Option<String>,
        builder: impl Fn() -> reqwest::ClientBuilder,
    ) -> Result<Self, Failure> {
        let token = id.map(|id| {
            let mut header =
                HeaderValue::from_str(&format!("{:x}", Sha256::digest(id.as_bytes()))).unwrap();
            header.set_sensitive(true);
            header
        });
        let client_error = |e: reqwest::Error| {
            log::warn!("Update client creation failed: {}", network_error(&e));
            Failure::Check
        };
        Ok(Self {
            sources,
            first: builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(client_error)?,
            public: builder().build().map_err(client_error)?,
            token,
            current: Version::parse(VERSION).unwrap(),
        })
    }

    async fn notes(&self) -> Vec<Note> {
        if let Some(data) = metadata(self.public.get(self.sources.history)).await
            && let Ok(history) = serde_json::from_slice::<History>(&data)
        {
            return history.releases;
        }
        metadata(self.public.get(self.sources.github))
            .await
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    async fn manifest(
        &self,
        source: &'static str,
        request: reqwest::RequestBuilder,
    ) -> Option<Report> {
        let response = send(source, request, 30).await?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            return Some(Report::Current);
        }
        let data = bytes(source, response, MAX_METADATA, |_, _| {}).await?;
        parse(&data, &target(), &self.current)
            .inspect_err(|reason| log::warn!("Update {source} rejected: {reason}"))
            .ok()
    }

    pub(super) async fn check(&self, known: Option<&Package>) -> Result<Report, Failure> {
        let mut request = self.first.get(self.sources.mirror).query(&[
            ("os", std::env::consts::OS),
            ("arch", std::env::consts::ARCH),
            ("v", VERSION),
        ]);
        if let Some(token) = self.token.clone() {
            request = request.header(TOKEN, token);
        }
        let mut report = if let Some(report) = self.manifest("mirror", request).await {
            report
        } else {
            self.manifest("GitHub", self.public.get(self.sources.fallback))
                .await
                .ok_or(Failure::Check)?
        };
        // A missing platform on a valid mirror is authoritative while CI is uploading.
        if let Report::Available(offer) = &mut report
            && known != Some(&offer.package)
        {
            let history = tokio::time::timeout(Duration::from_secs(8), self.notes())
                .await
                .unwrap_or_default();
            merge(offer, history, &self.current);
        }
        Ok(report)
    }

    pub(super) async fn download(
        &self,
        package: &Package,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, Failure> {
        let response = send("package", self.public.get(&package.url), 900)
            .await
            .ok_or(Failure::Download)?;
        bytes("package", response, MAX_PACKAGE, progress)
            .await
            .ok_or(Failure::Download)
    }
}

fn decode(value: &str) -> Option<String> {
    String::from_utf8(STANDARD.decode(value.trim()).ok()?).ok()
}

pub(super) fn verify(package: &Package, data: &[u8]) -> Result<(), Failure> {
    verify_with_key(package, data, PUBLIC_KEY)
}

fn verify_with_key(package: &Package, data: &[u8], key: &str) -> Result<(), Failure> {
    let reject = |stage: &str| {
        log::warn!("Update signature rejected: {stage}");
        Failure::Signature
    };
    let key = decode(key)
        .and_then(|s| PublicKey::decode(&s).ok())
        .ok_or_else(|| reject("invalid public key"))?;
    let signature = decode(&package.signature)
        .and_then(|s| Signature::decode(&s).ok())
        .ok_or_else(|| reject("invalid signature encoding"))?;
    key.verify(data, &signature, true)
        .map_err(|e| reject(&e.to_string()))?;
    // Older Tauri signatures omit the version. If present the authenticated
    // version must match, even when the manifest itself is well formed.
    for signed in signature
        .trusted_comment()
        .split('\t')
        .filter_map(|s| s.strip_prefix("version:"))
    {
        if version(signed).as_ref() != Some(&package.version) {
            return Err(reject("signed version mismatch"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_updates_never_substitute_the_other_architecture() {
        let current = Version::new(1, 0, 0);
        let manifest = br#"{"version":"1.1.0","platforms":{
            "darwin-aarch64":{"url":"https://example.invalid/arm","signature":"arm"},
            "darwin-x86_64":{"url":"https://example.invalid/intel","signature":"intel"}
        }}"#;
        for (target, name) in [("darwin-aarch64", "arm"), ("darwin-x86_64", "intel")] {
            let Report::Available(offer) = parse(manifest, target, &current).unwrap() else {
                panic!("missing {target}")
            };
            assert_eq!(offer.package.url, format!("https://example.invalid/{name}"));
            assert_eq!(offer.package.signature, name);
        }
    }

    #[test]
    fn platform_selection_and_notes_follow_the_published_manifest() {
        let manifest = br#"{"version":"v1.4.0","notes":"Latest","platforms":{
            "windows-x86_64":{"url":"https://example.invalid/setup.exe","signature":"signed"}
        }}"#;
        let current = Version::new(1, 1, 0);
        assert!(matches!(
            parse(manifest, "darwin-aarch64", &current),
            Ok(Report::Waiting(_))
        ));
        assert!(matches!(
            parse(manifest, "windows-x86_64", &Version::new(1, 4, 0)),
            Ok(Report::Current)
        ));
        let Report::Available(mut offer) = parse(manifest, "windows-x86_64", &current).unwrap()
        else {
            panic!()
        };
        let history = serde_json::from_str(
            r#"[
            {"tag_name":"v1.4.0","body":"Stale"}, {"tag_name":"v1.3.1","draft":true},
            {"tag_name":"v1.2.0","body":"Earlier"}, {"version":"1.2.0"},
            {"version":"1.1.0"}, {"version":"1.3.0","notes":"Middle"}]"#,
        )
        .unwrap();
        merge(&mut offer, history, &current);
        assert_eq!(
            offer
                .releases
                .iter()
                .map(|r| r.notes.localized(false).as_str())
                .collect::<Vec<_>>(),
            ["Latest", "Middle", "Earlier"]
        );
    }

    #[test]
    fn verifies_double_encoded_tauri_signature_and_rejects_modified_artifacts() {
        // Public minisign-verify test vector wrapped like a Tauri .sig file.
        let key = STANDARD.encode("untrusted comment: minisign public key E7620F1842B4E81F\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3");
        let signature = STANDARD.encode(
            "untrusted comment: signature from minisign secret key
RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=
trusted comment: timestamp:1555779966\tfile:test
QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==",
        );
        let package = Package {
            version: Version::new(1, 0, 1),
            url: String::new(),
            target: target(),
            signature,
        };
        assert!(PublicKey::decode(&decode(PUBLIC_KEY).unwrap()).is_ok());
        verify_with_key(&package, b"test", &key).unwrap();
        assert_eq!(
            verify_with_key(&package, b"Test", &key),
            Err(Failure::Signature)
        );
        assert_eq!(verify(&package, b"test"), Err(Failure::Signature));
    }
}

#[cfg(all(test, feature = "download-integration-tests"))]
#[path = "download_integration.rs"]
mod download_integration;
