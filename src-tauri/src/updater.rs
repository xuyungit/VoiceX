//! In-app update through the Tauri updater plugin.
//!
//! Only official release builds take part. Those are release-profile builds
//! with `tauri.updater.conf.json` merged in, which supplies the updater's
//! public key and endpoint. Debug builds and local release builds
//! (`mac:build-local`, `Build-VoiceX.ps1`) carry no updater config, so the
//! plugin is never registered and nothing is checked. A build made from the
//! working tree is therefore never replaced by a published one.
//!
//! Nothing installs on its own: a check only reports a newer version, and the
//! user starts the install from the About page or the tray menu.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{header::HeaderValue, redirect, ClientBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterBuilder, UpdaterExt};

use crate::commands::settings::AppSettings;
use crate::tts::TtsController;
use crate::work_gate::{InstallPermit, WorkGate};

const STATUS_EVENT: &str = "update:status";
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(15);
const CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;
/// How often the background task looks at whether a check is due. Due-ness is
/// judged by wall-clock time because a monotonic sleep stops while the
/// machine sleeps, which would stretch a plain 24-hour timer indefinitely.
const WAKE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(200);
/// The endpoints are tried in order and the first manifest that answers
/// decides where the package is downloaded from, so an unreachable endpoint
/// has to fail fast for the next one to get a turn.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A download that stops receiving data fails instead of hanging in the
/// downloading phase; the user can retry. Not a total timeout, which would
/// cut off a slow but progressing download.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Replaces the plugin's generic `tauri-plugin-updater/<version>` so update
/// requests can be told apart from browser downloads.
const USER_AGENT: &str = "VoiceX-Updater";
const MIRROR_MANIFEST: &str = "https://dl.wddgxs.com/latest.json";
const MIRROR_RELEASES_HISTORY: &str = "https://dl.wddgxs.com/releases.json";
const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/xuyungit/VoiceX/releases?per_page=20";
const INSTALL_TOKEN_HEADER: &str = "x-voicex-install-token";

/// Error codes the UI translates; any other error text comes from the plugin
/// and is shown as is.
const ERR_DISABLED: &str = "disabled";
const ERR_IN_PROGRESS: &str = "inProgress";
const ERR_BUSY: &str = "busy";
const ERR_NO_UPDATE: &str = "noUpdate";

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    AwaitingPackage,
    Available,
    Downloading,
    Installing,
    Error,
}

impl Phase {
    fn is_working(self) -> bool {
        matches!(
            self,
            Phase::Checking | Phase::Downloading | Phase::Installing
        )
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNoteEntry {
    pub version: String,
    pub notes: Option<String>,
    /// Unix seconds.
    pub published_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableUpdate {
    pub version: String,
    pub notes: Option<String>,
    /// Unix seconds.
    pub published_at: Option<i64>,
    /// Releases newer than the installed version up through `version`, ordered newest first.
    pub releases: Vec<ReleaseNoteEntry>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// Orders events and command replies, which arrive over different IPC paths.
    pub revision: u64,
    /// False in debug and local builds, which never check.
    pub enabled: bool,
    pub phase: Phase,
    /// Kept through a failed download so the user can retry.
    pub available: Option<AvailableUpdate>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    /// Unix seconds of the last check that reached the server.
    pub last_checked_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum InstallOutcome {
    Installed,
    Refreshed,
    UpToDate,
    AwaitingPackage,
}

#[derive(Default)]
pub struct UpdateService {
    inner: Mutex<Inner>,
    session: Mutex<Option<Arc<AtomicBool>>>,
    work_gate: WorkGate,
}

#[derive(Default)]
struct Inner {
    status: UpdateStatus,
    pending: Option<Update>,
    downloaded_package: Option<DownloadedPackage>,
}

#[derive(Clone)]
struct DownloadedPackage {
    identity: PackageIdentity,
    bytes: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PackageIdentity {
    version: String,
    target: String,
    url: String,
    signature: String,
}

struct PreparedDownload {
    update: Update,
    cached: Option<DownloadedPackage>,
}

enum InstallStart {
    /// The clicked version is no longer the offer; the UI is refreshed.
    Stale,
    Ready(PreparedDownload),
    /// Check the manifest first; carries the version offered before it.
    Check(Option<String>),
}

impl From<&Update> for PackageIdentity {
    fn from(update: &Update) -> Self {
        Self {
            version: update.version.clone(),
            target: update.target.clone(),
            url: update.download_url.to_string(),
            signature: update.signature.clone(),
        }
    }
}

impl Inner {
    fn begin_check(&mut self) -> Result<Option<String>, String> {
        if !self.status.enabled {
            return Err(ERR_DISABLED.into());
        }
        if self.status.phase.is_working() {
            return Err(ERR_IN_PROGRESS.into());
        }
        let offered = self.status.available.as_ref().map(|a| a.version.clone());
        self.status.phase = Phase::Checking;
        self.status.error = None;
        Ok(offered)
    }

    fn offer(&mut self, update: Update) {
        self.retain_package(&PackageIdentity::from(&update));
        let latest_entry = ReleaseNoteEntry {
            version: update.version.clone(),
            notes: update.body.clone(),
            published_at: update.date.map(|d| d.unix_timestamp()),
        };
        // A repeated check keeps the intermediate notes, but the current
        // manifest is always authoritative for its own release.
        let mut releases = vec![latest_entry];
        if let Some(previous) = self
            .status
            .available
            .take()
            .filter(|a| a.version == update.version)
        {
            releases.extend(previous.releases.into_iter().skip(1));
        }
        self.status.available = Some(AvailableUpdate {
            version: update.version.clone(),
            notes: update.body.clone(),
            published_at: update.date.map(|d| d.unix_timestamp()),
            releases,
        });
        self.status.phase = Phase::Available;
        self.status.last_checked_at = Some(now_secs());
        self.pending = Some(update);
    }

    fn retain_package(&mut self, identity: &PackageIdentity) {
        if !self
            .downloaded_package
            .as_ref()
            .is_some_and(|package| &package.identity == identity)
        {
            self.downloaded_package = None;
            self.status.downloaded = 0;
            self.status.total = None;
        }
    }

    fn apply_history(
        &mut self,
        revision: u64,
        history: Vec<ReleaseNoteEntry>,
    ) -> Option<UpdateStatus> {
        // A later check, even for the same version, or an install supersedes this request.
        if self.status.revision != revision || self.status.phase != Phase::Available {
            return None;
        }
        let current = &self.pending.as_ref()?.current_version;
        let offer = self.status.available.as_mut()?;
        let latest = offer.releases.first()?.clone();
        let releases = merge_release_history(current, latest, history);
        if releases == offer.releases {
            return None;
        }
        offer.releases = releases;
        self.status.revision += 1;
        Some(self.status.clone())
    }

    fn finish_check(
        &mut self,
        result: tauri_plugin_updater::Result<Option<Update>>,
        expected_version: Option<&str>,
    ) -> Result<Option<PreparedDownload>, String> {
        match result {
            Ok(Some(update)) => {
                log::info!(
                    "Update available: {} -> {}",
                    update.current_version,
                    update.version
                );
                self.offer(update);
                // Compare against the version the user actually saw, including
                // when a background check has already replaced the old offer.
                let update = self.pending.as_ref().expect("offered update");
                if expected_version != Some(update.version.as_str()) {
                    return Ok(None);
                }
                self.status.phase = Phase::Downloading;
                Ok(Some(PreparedDownload {
                    update: update.clone(),
                    cached: self.downloaded_package.clone(),
                }))
            }
            Ok(None)
            | Err(
                tauri_plugin_updater::Error::TargetNotFound(_)
                | tauri_plugin_updater::Error::TargetsNotFound(_),
            ) => {
                // A newer release without this platform's package is not
                // installable yet. Both outcomes invalidate the old package.
                self.status.phase = if result.is_err() {
                    Phase::AwaitingPackage
                } else {
                    Phase::UpToDate
                };
                self.status.available = None;
                self.status.last_checked_at = Some(now_secs());
                self.status.downloaded = 0;
                self.status.total = None;
                self.pending = None;
                self.downloaded_package = None;
                Ok(None)
            }
            Err(err) => {
                let message = err.to_string();
                self.status.phase = if self.status.available.is_some() {
                    Phase::Available
                } else {
                    Phase::Error
                };
                self.status.error = Some(message.clone());
                Err(message)
            }
        }
    }

    fn install_failed(&mut self, message: &str) {
        self.status.phase = if message == ERR_BUSY {
            Phase::Available
        } else {
            Phase::Error
        };
        // A busy refusal is reported by the translated action toast, not a
        // persistent error. Keep the verified package for the next attempt.
        self.status.error = (message != ERR_BUSY).then(|| message.to_owned());
    }

    /// Decide how a click proceeds. A stale click never installs. A verified
    /// package for the clicked version installs without network access; only
    /// a missing package needs a check (which also refreshes the notes).
    fn start_install(&mut self, expected_version: &str) -> Result<InstallStart, String> {
        if !self.status.enabled {
            return Err(ERR_DISABLED.into());
        }
        if self.status.phase.is_working() {
            return Err(ERR_IN_PROGRESS.into());
        }
        let update = self
            .pending
            .as_ref()
            .ok_or_else(|| ERR_NO_UPDATE.to_string())?;
        if update.version != expected_version {
            return Ok(InstallStart::Stale);
        }
        // retain_package keeps a package only while it matches the offer.
        if let Some(package) = self.downloaded_package.clone() {
            let update = update.clone();
            self.status.phase = Phase::Downloading;
            self.status.error = None;
            return Ok(InstallStart::Ready(PreparedDownload {
                update,
                cached: Some(package),
            }));
        }
        self.begin_check().map(InstallStart::Check)
    }
}

impl UpdateService {
    pub fn status(&self) -> UpdateStatus {
        self.lock().status.clone()
    }

    pub fn available_version(&self) -> Option<String> {
        self.lock()
            .status
            .available
            .as_ref()
            .map(|a| a.version.clone())
    }

    pub(crate) fn work_gate(&self) -> WorkGate {
        self.work_gate.clone()
    }

    /// Includes ASR finalization, correction and text injection after key-up.
    pub fn attach_session_flag(&self, flag: Arc<AtomicBool>) {
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(flag);
    }

    fn session_active(&self) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn begin_install(
        &self,
        reading_active: impl FnOnce() -> bool,
    ) -> Result<InstallPermit, String> {
        // Admission closes before checking the session mirrors. A new hotkey
        // or reading request cannot sneak in after this idle check.
        let permit = self.work_gate.try_install().ok_or(ERR_BUSY)?;
        if self.session_active() || reading_active() {
            return Err(ERR_BUSY.into());
        }
        Ok(permit)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Apply `change` and push the result to the UI.
    fn update<T>(
        &self,
        app: &AppHandle<impl tauri::Runtime>,
        change: impl FnOnce(&mut Inner) -> T,
    ) -> T {
        let (result, status) = {
            let mut inner = self.lock();
            inner.status.revision += 1;
            let result = change(&mut inner);
            (result, inner.status.clone())
        };
        Self::emit_status(app, &status);
        result
    }

    fn emit_status(app: &AppHandle<impl tauri::Runtime>, status: &UpdateStatus) {
        if let Err(err) = app.emit(STATUS_EVENT, status) {
            log::warn!("Failed to emit update status: {err}");
        }
    }
}

/// Release profile with the updater config merged in.
fn is_official_build(app: &tauri::App) -> bool {
    !cfg!(debug_assertions) && app.config().plugins.0.contains_key("updater")
}

/// Called once from setup: registers the plugin and starts the daily check in
/// official builds, and does nothing in any other build.
pub fn init(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    if !is_official_build(app) {
        log::info!("Update checks are off: not an official release build");
        return Ok(());
    }
    app.handle()
        .plugin(tauri_plugin_updater::Builder::new().build())?;
    app.state::<UpdateService>().lock().status.enabled = true;
    log::info!("Update checks are on");
    spawn_background_checks(app.handle().clone());
    Ok(())
}

fn spawn_background_checks(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        // By now the installer that started this launch has exited.
        if !app.state::<UpdateService>().status().phase.is_working() {
            let removed =
                remove_installer_leftovers(&std::env::temp_dir(), &app.package_info().name);
            if removed > 0 {
                log::info!("Removed {removed} leftover update installer folder(s)");
            }
        }
        loop {
            if background_check_due(&app) {
                if let Err(err) = check(&app).await {
                    log::warn!("Background update check failed: {err}");
                }
            }
            tokio::time::sleep(WAKE_INTERVAL).await;
        }
    });
}

/// The Windows updater writes each installer to
/// `%TEMP%/<app>-<version>-updater-*` and exits into it, so nothing removes
/// the folder. Delete them on a later launch; one still in use fails to delete
/// and is retried next time. macOS uses self-cleaning folders, so none match.
fn remove_installer_leftovers(temp: &std::path::Path, app_name: &str) -> usize {
    let prefix = format!("{app_name}-");
    let Ok(entries) = std::fs::read_dir(temp) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let matches = name
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix) && name.contains("-updater-"));
        if !matches || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => removed += 1,
            Err(err) => log::debug!(
                "Leftover update installer {} not removed: {err}",
                entry.path().display()
            ),
        }
    }
    removed
}

fn background_check_due(app: &AppHandle) -> bool {
    let settings = crate::storage::get_settings().unwrap_or_else(|err| {
        log::warn!("Failed to load settings for the update check: {err}");
        AppSettings::default()
    });
    if !settings.auto_check_updates {
        return false;
    }
    check_due(&app.state::<UpdateService>().status(), now_secs())
}

fn check_due(status: &UpdateStatus, now: i64) -> bool {
    // Reuse the existing hourly wake-up while platform builds are still arriving.
    let interval = if status.phase == Phase::AwaitingPackage {
        WAKE_INTERVAL.as_secs() as i64
    } else {
        CHECK_INTERVAL_SECS
    };
    status.enabled
        && !status.phase.is_working()
        && status
            .last_checked_at
            .is_none_or(|last| now - last >= interval)
}

/// Ask the update endpoint whether a newer version exists.
pub async fn check(app: &AppHandle) -> Result<UpdateStatus, String> {
    let service = app.state::<UpdateService>();
    let offered_before = service.update(app, Inner::begin_check)?;
    finish_refresh(app, offered_before, None).await?;
    Ok(service.status())
}

fn configure_update_client(client: ClientBuilder) -> ClientBuilder {
    crate::network::with_rustls(client)
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .referer(false)
}

async fn check_mirror_then_fallback(
    builder: impl Fn() -> UpdaterBuilder,
    manifest: tauri::Url,
    fallback: &[tauri::Url],
    client_id: Option<&str>,
) -> tauri_plugin_updater::Result<Option<Update>> {
    let origin = manifest.origin();
    let path = manifest.path().to_owned();
    let mut mirror = builder()
        .endpoints(vec![manifest])?
        .configure_client(move |client| {
            let origin = origin.clone();
            let path = path.clone();
            configure_update_client(client).redirect(redirect::Policy::custom(move |attempt| {
                if attempt
                    .previous()
                    .first()
                    .is_some_and(|url| url.origin() == origin && url.path() == path)
                {
                    attempt.stop()
                } else {
                    // The Update reuses this client setup for the download.
                    redirect::Policy::default().redirect(attempt)
                }
            }))
        });
    if let Some(id) = client_id {
        let digest = hex::encode(Sha256::digest(id.as_bytes()));
        let mut token = HeaderValue::from_str(&digest)?;
        token.set_sensitive(true);
        mirror = mirror.header(INSTALL_TOKEN_HEADER, token)?;
    }
    match mirror.build()?.check().await {
        Ok(mut result) => {
            if let Some(update) = &mut result {
                // Tauri copies check headers to the Update for use in download().
                update.headers.remove(INSTALL_TOKEN_HEADER);
            }
            Ok(result)
        }
        Err(
            err @ (tauri_plugin_updater::Error::TargetNotFound(_)
            | tauri_plugin_updater::Error::TargetsNotFound(_)),
        ) => Err(err),
        Err(err) if !fallback.is_empty() => {
            log::warn!("Update mirror check failed: {err}; checking the next endpoint");
            builder()
                .endpoints(fallback.to_vec())?
                .configure_client(configure_update_client)
                .build()?
                .check()
                .await
        }
        Err(err) => Err(err),
    }
}

async fn check_release(app: &AppHandle) -> tauri_plugin_updater::Result<Option<Update>> {
    let config: tauri_plugin_updater::Config = serde_json::from_value(
        app.config()
            .plugins
            .0
            .get("updater")
            .cloned()
            .unwrap_or_default(),
    )?;
    // The official release configuration checks the first-party mirror first.
    let Some((mirror, fallback)) = config
        .endpoints
        .split_first()
        .filter(|(first, _)| first.as_str() == MIRROR_MANIFEST)
    else {
        return app
            .updater_builder()
            .configure_client(configure_update_client)
            .build()?
            .check()
            .await;
    };
    let client_id = match crate::storage::get_or_create_updater_client_id() {
        Ok(id) => Some(id),
        Err(err) => {
            log::error!("Failed to load updater client ID: {err}");
            None
        }
    };
    let mut manifest = mirror.clone();
    manifest
        .query_pairs_mut()
        .append_pair("os", std::env::consts::OS)
        .append_pair("arch", std::env::consts::ARCH)
        .append_pair("v", &app.package_info().version.to_string());
    check_mirror_then_fallback(
        || app.updater_builder(),
        manifest,
        fallback,
        client_id.as_deref(),
    )
    .await
}

#[derive(Deserialize)]
struct MirrorReleasesPayload {
    releases: Vec<MirrorReleaseItem>,
}

#[derive(Deserialize)]
struct MirrorReleaseItem {
    version: String,
    notes: Option<String>,
    pub_date: Option<String>,
}

#[derive(Deserialize)]
struct GithubReleaseItem {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    published_at: Option<String>,
    created_at: Option<String>,
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn format_semver((major, minor, patch): (u64, u64, u64)) -> String {
    format!("{major}.{minor}.{patch}")
}

fn parse_rfc3339_secs(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|value| chrono::DateTime::parse_from_rfc3339(value.trim()).ok())
        .map(|dt| dt.timestamp())
}

fn normalize_notes(raw: Option<String>) -> Option<String> {
    raw.map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Keep `latest` authoritative at index 0, followed by every intermediate
/// release strictly between `current_version` and `latest.version`, newest first.
fn merge_release_history(
    current_version: &str,
    latest: ReleaseNoteEntry,
    history: Vec<ReleaseNoteEntry>,
) -> Vec<ReleaseNoteEntry> {
    let (Some(current_ver), Some(latest_ver)) =
        (parse_semver(current_version), parse_semver(&latest.version))
    else {
        return vec![latest];
    };
    let mut intermediate: Vec<((u64, u64, u64), ReleaseNoteEntry)> = Vec::new();
    for entry in history {
        let Some(ver) = parse_semver(&entry.version) else {
            continue;
        };
        if ver <= current_ver || ver >= latest_ver {
            continue;
        }
        if intermediate.iter().any(|(seen, _)| seen == &ver) {
            continue;
        }
        intermediate.push((
            ver,
            ReleaseNoteEntry {
                version: format_semver(ver),
                notes: normalize_notes(entry.notes),
                published_at: entry.published_at,
            },
        ));
    }
    intermediate.sort_by(|a, b| b.0.cmp(&a.0));

    let mut merged = Vec::with_capacity(1 + intermediate.len());
    merged.push(latest);
    merged.extend(intermediate.into_iter().map(|(_, entry)| entry));
    merged
}

async fn fetch_mirror_release_history(
    client: &reqwest::Client,
    url: &str,
) -> Result<Vec<ReleaseNoteEntry>, String> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| err.to_string())?
        .error_for_status()
        .map_err(|err| err.to_string())?;
    let body = response.text().await.map_err(|err| err.to_string())?;
    let payload: MirrorReleasesPayload =
        serde_json::from_str(&body).map_err(|err| err.to_string())?;
    Ok(payload
        .releases
        .into_iter()
        .map(|item| ReleaseNoteEntry {
            version: item.version,
            notes: normalize_notes(item.notes),
            published_at: parse_rfc3339_secs(item.pub_date.as_deref()),
        })
        .collect())
}

async fn fetch_github_release_history(
    client: &reqwest::Client,
    url: &str,
) -> Result<Vec<ReleaseNoteEntry>, String> {
    let response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| err.to_string())?
        .error_for_status()
        .map_err(|err| err.to_string())?;
    let body = response.text().await.map_err(|err| err.to_string())?;
    let payload: Vec<GithubReleaseItem> =
        serde_json::from_str(&body).map_err(|err| err.to_string())?;
    Ok(payload
        .into_iter()
        .filter(|item| !item.draft && !item.prerelease)
        .filter_map(|item| {
            let ver = parse_semver(&item.tag_name)?;
            Some(ReleaseNoteEntry {
                version: format_semver(ver),
                notes: normalize_notes(item.body),
                published_at: parse_rfc3339_secs(
                    item.published_at.as_deref().or(item.created_at.as_deref()),
                ),
            })
        })
        .collect())
}

async fn fetch_release_history_from(
    mirror_url: &str,
    github_url: Option<&str>,
) -> Result<Vec<ReleaseNoteEntry>, String> {
    let client = configure_update_client(reqwest::Client::builder())
        .build()
        .map_err(|err| err.to_string())?;
    match fetch_mirror_release_history(&client, mirror_url).await {
        Ok(items) => Ok(items),
        Err(mirror_err) => {
            log::warn!("Release history mirror fetch failed: {mirror_err}");
            let Some(gh_url) = github_url else {
                return Err(mirror_err);
            };
            fetch_github_release_history(&client, gh_url)
                .await
                .map_err(|gh_err| format!("mirror: {mirror_err}; github: {gh_err}"))
        }
    }
}

async fn fetch_release_history() -> Option<Vec<ReleaseNoteEntry>> {
    match fetch_release_history_from(MIRROR_RELEASES_HISTORY, Some(GITHUB_RELEASES_API)).await {
        Ok(items) => Some(items),
        Err(err) => {
            log::warn!("Failed to load multi-version release notes: {err}");
            None
        }
    }
}

/// The caller has already entered Checking. Completing an install preflight
/// enters Downloading under the same lock, so another check cannot replace
/// the package between confirmation and download.
async fn finish_refresh(
    app: &AppHandle,
    offered_before: Option<String>,
    expected_version: Option<&str>,
) -> Result<Option<PreparedDownload>, String> {
    let service = app.state::<UpdateService>();
    let result = check_release(app).await;
    let outcome = publish_manifest(app, result, expected_version, fetch_release_history());
    if service.available_version() != offered_before {
        refresh_tray(app);
    }
    outcome
}

/// Publish the manifest first. Notes for intermediate versions are optional
/// and must never delay the offer or a confirmed download.
fn publish_manifest<R: tauri::Runtime>(
    app: &AppHandle<R>,
    result: tauri_plugin_updater::Result<Option<Update>>,
    expected_version: Option<&str>,
    fetch_history: impl std::future::Future<Output = Option<Vec<ReleaseNoteEntry>>> + Send + 'static,
) -> Result<Option<PreparedDownload>, String> {
    let service = app.state::<UpdateService>();
    let (prepared, history_revision) = service.update(app, |inner| {
        let prepared = inner.finish_check(result, expected_version)?;
        let revision = (inner.status.phase == Phase::Available).then_some(inner.status.revision);
        Ok::<_, String>((prepared, revision))
    })?;
    if let Some(revision) = history_revision {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let Some(history) = fetch_history.await else {
                return;
            };
            let service = app.state::<UpdateService>();
            let status = service.lock().apply_history(revision, history);
            if let Some(status) = status {
                UpdateService::emit_status(&app, &status);
            }
        });
    }
    Ok(prepared)
}

/// Install the version the user clicked. A downloaded package is installed
/// as is, even offline. Otherwise one manifest check precedes the download:
/// if a newer version appeared, its notes replace the offer and the user
/// clicks again, so an older package is never downloaded. Windows closes the
/// app itself during installation; other platforms restart after replacement.
pub async fn install(app: &AppHandle, expected_version: &str) -> Result<InstallOutcome, String> {
    let service = app.state::<UpdateService>();
    // Replacing the app mid-dictation would lose the recording; mid-reading
    // it would cut the speech off.
    if service.session_active() || app.state::<TtsController>().is_active() {
        return Err(ERR_BUSY.into());
    }
    let prepared = match service.update(app, |inner| inner.start_install(expected_version))? {
        InstallStart::Stale => None,
        InstallStart::Ready(prepared) => Some(prepared),
        InstallStart::Check(offered_before) => {
            finish_refresh(app, offered_before, Some(expected_version)).await?
        }
    };
    let Some(PreparedDownload { update, cached }) = prepared else {
        return Ok(refreshed_outcome(&service.status()));
    };

    let result = async {
        let bytes = if let Some(bytes) = cached {
            bytes.bytes
        } else {
            log::info!("Downloading update {}", update.version);
            let mut downloaded: u64 = 0;
            let mut last_emit: Option<Instant> = None;
            let bytes = update
                .download(
                    |chunk, total| {
                        downloaded += chunk as u64;
                        let now = Instant::now();
                        let complete = total.is_some_and(|t| downloaded >= t);
                        if complete || last_emit.is_none_or(|t| now - t >= PROGRESS_EMIT_INTERVAL) {
                            last_emit = Some(now);
                            service.update(app, |inner| {
                                inner.status.downloaded = downloaded;
                                inner.status.total = total;
                            });
                        }
                    },
                    || {},
                )
                .await
                .map_err(|err| err.to_string())?;
            // download() verifies the signature before returning these bytes.
            let bytes = Arc::new(bytes);
            service.lock().downloaded_package = Some(DownloadedPackage {
                identity: PackageIdentity::from(&update),
                bytes: bytes.clone(),
            });
            bytes
        };

        let permit = service.begin_install(|| app.state::<TtsController>().is_active())?;
        service.update(app, |inner| inner.status.phase = Phase::Installing);
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
            // Keep admission closed through replacement AND restart, including
            // Windows where the installer exits the process itself.
            let _permit = permit;
            log::info!("Installing update {}", update.version);
            update
                .install(bytes.as_slice())
                .map_err(|err| err.to_string())?;
            crate::asr::transcribe_local_client::shutdown_before_exit();
            app.restart()
        })
        .await
        .map_err(|err| err.to_string())??;
        Ok::<_, String>(InstallOutcome::Installed)
    }
    .await;

    match result {
        Ok(outcome) => Ok(outcome),
        Err(err) => {
            let message = err.to_string();
            log::warn!("Update installation did not complete: {message}");
            service.update(app, |inner| {
                inner.install_failed(&message);
            });
            Err(message)
        }
    }
}

fn refreshed_outcome(status: &UpdateStatus) -> InstallOutcome {
    if status.available.is_some() {
        InstallOutcome::Refreshed
    } else if status.phase == Phase::AwaitingPackage {
        InstallOutcome::AwaitingPackage
    } else {
        InstallOutcome::UpToDate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "download-integration-tests")]
    mod download_integration;

    fn enabled_inner() -> Inner {
        Inner {
            status: UpdateStatus {
                enabled: true,
                ..UpdateStatus::default()
            },
            ..Inner::default()
        }
    }

    #[test]
    fn available_updates_remain_due_for_daily_checks() {
        let mut inner = enabled_inner();
        inner.status.phase = Phase::Available;
        inner.status.available = Some(AvailableUpdate {
            version: "0.2.0".into(),
            notes: None,
            published_at: None,
            releases: vec![],
        });
        inner.status.last_checked_at = Some(100);
        assert!(!check_due(&inner.status, 100 + CHECK_INTERVAL_SECS - 1));
        assert!(check_due(&inner.status, 100 + CHECK_INTERVAL_SECS));
        for phase in [Phase::Checking, Phase::Downloading, Phase::Installing] {
            inner.status.phase = phase;
            assert!(!check_due(&inner.status, 100 + CHECK_INTERVAL_SECS));
        }
        inner.status.phase = Phase::Available;
        inner.status.enabled = false;
        assert!(!check_due(&inner.status, 100 + CHECK_INTERVAL_SECS));
    }

    fn cached_package() -> DownloadedPackage {
        DownloadedPackage {
            identity: PackageIdentity {
                version: "1.0.0".into(),
                target: "darwin-aarch64".into(),
                url: "https://example.com/update".into(),
                signature: "signed".into(),
            },
            bytes: Arc::new(vec![1, 2, 3]),
        }
    }

    #[test]
    fn only_this_apps_installer_folders_are_removed() {
        let temp =
            std::env::temp_dir().join(format!("voicex-updater-test-{}", uuid::Uuid::new_v4()));
        for dir in [
            "VoiceX-0.19.0-updater-a1b2c3",
            "VoiceX-0.20.0-beta.1-updater-d4e5f6",
            "VoiceXTool-0.1.0-updater-zzz",
            "Other-0.1.0-updater-xyz",
            "VoiceX-models",
        ] {
            std::fs::create_dir_all(temp.join(dir)).unwrap();
        }
        std::fs::write(
            temp.join("VoiceX-0.19.0-updater-a1b2c3/VoiceX-0.19.0-installer.exe"),
            b"MZ",
        )
        .unwrap();
        std::fs::write(temp.join("VoiceX-0.1.0-updater-file"), b"not a folder").unwrap();
        assert_eq!(remove_installer_leftovers(&temp, "VoiceX"), 2);
        let mut left: Vec<_> = std::fs::read_dir(&temp)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "Other-0.1.0-updater-xyz",
                "VoiceX-0.1.0-updater-file",
                "VoiceX-models",
                "VoiceXTool-0.1.0-updater-zzz",
            ]
        );
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn busy_is_a_transient_refusal_and_keeps_the_verified_package() {
        let package = cached_package();
        let bytes = package.bytes.clone();
        let mut inner = Inner {
            downloaded_package: Some(package),
            ..Inner::default()
        };
        inner.install_failed(ERR_BUSY);
        assert_eq!(inner.status.phase, Phase::Available);
        assert!(inner.status.error.is_none());
        assert!(Arc::ptr_eq(
            &bytes,
            &inner.downloaded_package.as_ref().unwrap().bytes
        ));
        inner.install_failed("installer failed");
        assert_eq!(inner.status.phase, Phase::Error);
        assert_eq!(inner.status.error.as_deref(), Some("installer failed"));
    }

    #[test]
    fn repeated_checks_keep_only_the_same_signed_package() {
        let package = cached_package();
        let identity = package.identity.clone();
        let bytes = package.bytes.clone();
        for field in ["same", "version", "target", "url", "signature"] {
            let mut next = identity.clone();
            match field {
                "version" => next.version.push('2'),
                "target" => next.target.push('2'),
                "url" => next.url.push('2'),
                "signature" => next.signature.push('2'),
                _ => {}
            }
            let mut inner = Inner {
                downloaded_package: Some(package.clone()),
                ..Inner::default()
            };
            inner.status.downloaded = 3;
            inner.status.total = Some(3);
            inner.retain_package(&next);
            if field == "same" {
                assert!(Arc::ptr_eq(
                    &bytes,
                    &inner.downloaded_package.unwrap().bytes
                ));
                assert_eq!(inner.status.downloaded, 3);
            } else {
                assert!(inner.downloaded_package.is_none());
                assert_eq!(inner.status.downloaded, 0);
                assert!(inner.status.total.is_none());
            }
        }
    }

    #[test]
    fn busy_after_download_keeps_installation_out_until_session_and_saves_finish() {
        let service = UpdateService::default();
        let active = Arc::new(AtomicBool::new(true));
        service.attach_session_flag(active.clone());
        assert!(service.begin_install(|| false).is_err());
        assert!(service.work_gate.try_work().is_some());
        active.store(false, Ordering::SeqCst);
        let save = service.work_gate.try_work().unwrap();
        assert!(service.begin_install(|| false).is_err());
        drop(save);
        assert!(service.begin_install(|| true).is_err());
        let install = service.begin_install(|| false).unwrap();
        assert!(service.work_gate.try_work().is_none());
        drop(install);
        assert!(service.work_gate.try_work().is_some());
    }

    #[test]
    fn merge_release_history_filters_and_orders_intermediate_releases() {
        let latest = ReleaseNoteEntry {
            version: "0.22.1".into(),
            notes: Some("Latest authoritative notes".into()),
            published_at: Some(300),
        };
        let history = vec![
            ReleaseNoteEntry {
                version: "0.22.1".into(),
                notes: Some("Stale copy in releases.json".into()),
                published_at: Some(299),
            },
            ReleaseNoteEntry {
                version: "0.21.0".into(),
                notes: Some("Already installed".into()),
                published_at: Some(100),
            },
            ReleaseNoteEntry {
                version: "0.22.0".into(),
                notes: Some("Middle release".into()),
                published_at: Some(200),
            },
            ReleaseNoteEntry {
                version: "0.21.5".into(),
                notes: Some("Earlier intermediate".into()),
                published_at: Some(150),
            },
            ReleaseNoteEntry {
                version: "0.22.0".into(),
                notes: Some("Duplicate".into()),
                published_at: Some(200),
            },
            ReleaseNoteEntry {
                version: "0.23.0".into(),
                notes: Some("Newer than offered".into()),
                published_at: Some(400),
            },
        ];

        let merged = merge_release_history("0.21.0", latest, history);
        let versions: Vec<&str> = merged.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, vec!["0.22.1", "0.22.0", "0.21.5"]);
        assert_eq!(
            merged[0].notes.as_deref(),
            Some("Latest authoritative notes")
        );
        assert_eq!(merged[1].notes.as_deref(), Some("Middle release"));
        assert_eq!(merged[2].notes.as_deref(), Some("Earlier intermediate"));
    }

    #[test]
    fn missing_platform_clears_stale_packages_and_rechecks_after_an_hour() {
        for err in [
            tauri_plugin_updater::Error::TargetNotFound("windows-x86_64".into()),
            tauri_plugin_updater::Error::TargetsNotFound(vec![
                "windows-x86_64-nsis".into(),
                "windows-x86_64".into(),
            ]),
        ] {
            let mut inner = enabled_inner();
            inner.status.available = Some(AvailableUpdate {
                version: "0.22.3".into(),
                notes: None,
                published_at: None,
                releases: vec![],
            });
            inner.downloaded_package = Some(cached_package());
            inner.status.downloaded = 3;
            inner.status.total = Some(3);
            inner.begin_check().unwrap();

            assert!(inner
                .finish_check(Err(err), Some("0.22.3"))
                .unwrap()
                .is_none());
            assert_eq!(inner.status.phase, Phase::AwaitingPackage);
            let checked = inner.status.last_checked_at.unwrap();
            assert!(!check_due(&inner.status, checked + 3599));
            assert!(check_due(&inner.status, checked + 3600));
            inner.status.enabled = false;
            assert!(!check_due(&inner.status, checked + 3600));
            assert!(inner.status.available.is_none());
            assert!(inner.status.error.is_none());
            assert!(inner.downloaded_package.is_none());
            assert_eq!(inner.status.downloaded, 0);
            assert!(inner.status.total.is_none());
        }
    }
}

/// Rebuild the tray menu so its update item matches the offered version.
fn refresh_tray(app: &AppHandle) {
    let settings = crate::storage::get_settings().unwrap_or_else(|err| {
        log::warn!("Failed to load settings for the tray menu: {err}");
        AppSettings::default()
    });
    if let Err(err) = crate::tray::apply_menu(app, &settings) {
        log::warn!("Failed to add the update item to the tray menu: {err}");
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
