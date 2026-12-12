use super::*;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A local mirror whose manifest can advance. It serves no packages.
struct Mirror {
    endpoint: String,
    version: Arc<Mutex<String>>,
    task: tokio::task::JoinHandle<()>,
}

impl Mirror {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let endpoint = format!("{base}/latest.json");
        let version = Arc::new(Mutex::new("0.2.0".to_owned()));
        let current = version.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let size = stream.read(&mut request).await.unwrap();
                let manifest = request[..size].starts_with(b"GET /latest.json ");
                let (code, body) = if manifest {
                    let version = current.lock().unwrap().clone();
                    (200, serde_json::json!({
                        "version": version,
                        "notes": format!("Notes for {version}"),
                        "platforms": {
                            "darwin-aarch64": { "url": format!("{base}/{version}.tar.gz"), "signature": "signed" },
                            "windows-x86_64": { "url": format!("{base}/{version}.exe"), "signature": "signed" }
                        }
                    }).to_string())
                } else {
                    (404, "Not found".into())
                };
                let response = format!(
                    "HTTP/1.1 {code} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        Self {
            endpoint,
            version,
            task,
        }
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().plugins.0.insert(
        "updater".into(),
        serde_json::json!({ "pubkey": "test", "dangerousInsecureTransportProtocol": true }),
    );
    tauri::test::mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap()
}

async fn mirror_check(
    app: &tauri::App<tauri::test::MockRuntime>,
    mirror: &Mirror,
    target: &str,
) -> tauri_plugin_updater::Result<Option<Update>> {
    app.updater_builder()
        .target(target)
        .endpoints(vec![mirror.endpoint.parse().unwrap()])?
        .configure_client(|client| client.no_proxy())
        .build()?
        .check()
        .await
}

#[tokio::test]
async fn manifest_is_ready_before_history_and_the_latest_notes_stay_authoritative() {
    use tauri::Listener;

    let app = mock_app();
    app.manage(UpdateService::default());
    let service = app.state::<UpdateService>();
    service.lock().status.enabled = true;
    service.lock().begin_check().unwrap();
    let mirror = Mirror::start().await;
    let result = mirror_check(&app, &mirror, "darwin-aarch64").await;
    let (release, wait) = tokio::sync::oneshot::channel();
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    app.listen(STATUS_EVENT, move |event| {
        let status: serde_json::Value = serde_json::from_str(event.payload()).unwrap();
        tx.send(status).unwrap();
    });
    let (url, request) = serve_one(
        "/releases.json",
        "200 OK".into(),
        serde_json::json!({"releases": [
            {"version":"0.2.0", "notes":"outdated"},
            {"version":"0.1.5", "notes":"middle"}
        ]})
        .to_string(),
    )
    .await;

    publish_manifest(app.handle(), result, None, async move {
        wait.await.unwrap();
        Some(
            fetch_release_history_from(url.as_str(), None)
                .await
                .unwrap(),
        )
    })
    .unwrap();

    let timeout = Duration::from_secs(3);
    let first = tokio::time::timeout(timeout, events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first["phase"], "available");
    assert_eq!(first["available"]["releases"].as_array().unwrap().len(), 1);
    assert_eq!(
        first["available"]["releases"][0]["notes"],
        "Notes for 0.2.0"
    );
    release.send(()).unwrap();
    let full = tokio::time::timeout(timeout, events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(full["available"]["releases"][0]["notes"], "Notes for 0.2.0");
    assert_eq!(full["available"]["releases"][1]["version"], "0.1.5");
    assert!(full["revision"].as_u64() > first["revision"].as_u64());
    assert!(!request.await.unwrap().contains(INSTALL_TOKEN_HEADER));
}

#[tokio::test]
async fn old_history_cannot_overwrite_a_new_offer_or_a_download() {
    let app = mock_app();
    let service = UpdateService::default();
    service.lock().status.enabled = true;
    let mirror = Mirror::start().await;
    let update = mirror_check(&app, &mirror, "windows-x86_64")
        .await
        .unwrap()
        .unwrap();
    service.update(app.handle(), |inner| inner.offer(update.clone()));
    let first = service.status().revision;
    let mut revised = update.clone();
    revised.body = Some("corrected".into());
    service.update(app.handle(), |inner| inner.offer(revised));
    let second = service.status().revision;
    let history = vec![ReleaseNoteEntry {
        version: "0.1.5".into(),
        notes: Some("middle".into()),
        published_at: None,
    }];
    assert!(service
        .lock()
        .apply_history(first, history.clone())
        .is_none());
    let current = service.status().available.unwrap();
    assert_eq!(current.releases.len(), 1);
    assert_eq!(current.releases[0].notes.as_deref(), Some("corrected"));

    service.update(app.handle(), |inner| {
        inner.start_install("0.2.0").unwrap();
        inner.finish_check(Ok(Some(update)), Some("0.2.0")).unwrap();
    });
    assert!(service.lock().apply_history(second, history).is_none());
    assert_eq!(service.status().phase, Phase::Downloading);
}

#[tokio::test]
async fn install_preflight_requires_a_new_click_for_a_new_version_on_both_platforms() {
    let mirror = Mirror::start().await;
    let app = mock_app();
    for target in ["darwin-aarch64", "windows-x86_64"] {
        let mut inner = enabled_inner();
        *mirror.version.lock().unwrap() = "0.2.0".into();
        inner.begin_check().unwrap();
        assert!(inner
            .finish_check(mirror_check(&app, &mirror, target).await, None)
            .unwrap()
            .is_none());
        *mirror.version.lock().unwrap() = "0.5.0".into();
        inner.begin_check().unwrap();
        assert!(inner
            .finish_check(mirror_check(&app, &mirror, target).await, Some("0.2.0"))
            .unwrap()
            .is_none());
        let available = inner.status.available.as_ref().unwrap();
        assert_eq!(available.version, "0.5.0");
        assert_eq!(available.notes.as_deref(), Some("Notes for 0.5.0"));
        assert_eq!(inner.status.phase, Phase::Available);
        assert_eq!(refreshed_outcome(&inner.status), InstallOutcome::Refreshed);
        // Even after the background offer changed, an old UI click must
        // never approve the new version.
        inner.begin_check().unwrap();
        assert!(inner
            .finish_check(mirror_check(&app, &mirror, target).await, Some("0.2.0"))
            .unwrap()
            .is_none());
        inner.begin_check().unwrap();
        let ready = inner
            .finish_check(mirror_check(&app, &mirror, target).await, Some("0.5.0"))
            .unwrap()
            .unwrap();
        assert_eq!(ready.update.version, "0.5.0");
        assert!(ready.cached.is_none());
        assert_eq!(inner.status.phase, Phase::Downloading);
        assert_eq!(inner.begin_check().unwrap_err(), ERR_IN_PROGRESS);
    }
}

#[tokio::test]
async fn failed_checks_keep_the_offer_and_empty_manifests_clear_the_cache() {
    let mirror = Mirror::start().await;
    let app = mock_app();
    let update = mirror_check(&app, &mirror, "darwin-aarch64")
        .await
        .unwrap()
        .unwrap();
    let mut inner = enabled_inner();
    inner.offer(update.clone());
    let checked = inner.status.last_checked_at;
    inner.begin_check().unwrap();
    let failure = inner.finish_check(
        Err(tauri_plugin_updater::Error::ReleaseNotFound),
        Some("0.2.0"),
    );
    assert!(failure.is_err());
    assert_eq!(inner.status.phase, Phase::Available);
    assert!(inner.status.error.is_some());
    assert_eq!(inner.status.last_checked_at, checked);
    assert_eq!(inner.pending.as_ref().unwrap().version, "0.2.0");
    for result in [
        Ok(None),
        Err(tauri_plugin_updater::Error::TargetNotFound(
            "windows-x86_64".into(),
        )),
        Err(tauri_plugin_updater::Error::TargetsNotFound(vec![
            "windows-x86_64-nsis".into(),
            "windows-x86_64".into(),
        ])),
    ] {
        inner.offer(update.clone());
        inner.downloaded_package = Some(cached_package());
        inner.status.downloaded = 3;
        inner.status.total = Some(3);
        inner.begin_check().unwrap();
        let expected = if result.is_err() {
            InstallOutcome::AwaitingPackage
        } else {
            InstallOutcome::UpToDate
        };
        assert!(inner.finish_check(result, Some("0.2.0")).unwrap().is_none());
        assert_eq!(refreshed_outcome(&inner.status), expected);
        assert!(inner.pending.is_none() && inner.downloaded_package.is_none());
        assert_eq!(inner.status.downloaded, 0);
        assert!(inner.status.total.is_none());
    }
}

#[tokio::test]
async fn downloaded_packages_install_offline_and_stale_clicks_never_install() {
    let mirror = Mirror::start().await;
    let app = mock_app();
    let update = mirror_check(&app, &mirror, "darwin-aarch64")
        .await
        .unwrap()
        .unwrap();
    let mut inner = enabled_inner();
    assert_eq!(inner.start_install("0.2.0").err().unwrap(), ERR_NO_UPDATE);
    inner.offer(update.clone());
    // No package yet: one check precedes the download.
    assert!(matches!(
        inner.start_install("0.2.0").unwrap(),
        InstallStart::Check(Some(version)) if version == "0.2.0"
    ));
    assert_eq!(inner.start_install("0.2.0").err().unwrap(), ERR_IN_PROGRESS);
    inner.status.phase = Phase::Available;
    let package = DownloadedPackage {
        identity: PackageIdentity::from(&update),
        bytes: Arc::new(vec![1, 2, 3]),
    };
    let bytes = package.bytes.clone();
    inner.downloaded_package = Some(package);
    assert!(matches!(
        inner.start_install("0.1.0").unwrap(),
        InstallStart::Stale
    ));
    assert_eq!(inner.status.phase, Phase::Available);
    let InstallStart::Ready(ready) = inner.start_install("0.2.0").unwrap() else {
        panic!("a downloaded package must install without a check");
    };
    assert!(Arc::ptr_eq(&bytes, &ready.cached.unwrap().bytes));
    assert_eq!(inner.status.phase, Phase::Downloading);
}

async fn serve_one(
    path: &str,
    status_and_headers: String,
    body: String,
) -> (tauri::Url, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}{path}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let request = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut chunk = [0; 1024];
            let n = stream.read(&mut chunk).await.unwrap();
            assert_ne!(n, 0);
            bytes.extend_from_slice(&chunk[..n]);
        }
        let response = format!(
            "HTTP/1.1 {status_and_headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(bytes).unwrap().to_lowercase()
    });
    (endpoint, request)
}

fn test_manifest(package: &tauri::Url) -> String {
    serde_json::json!({
        "version": "99.0.0",
        "platforms": {
            "darwin-aarch64": { "url": package.as_str(), "signature": "signed" },
        },
    })
    .to_string()
}

const TEST_INSTALL_ID: &str = "11111111-2222-4333-8444-555555555555";

#[tokio::test]
async fn mirror_redirect_is_blocked_and_fallback_does_not_receive_install_token() {
    let (redirect_target, redirected_request) =
        serve_one("/other", "204 No Content".into(), String::new()).await;
    let (mirror, mirror_request) = serve_one(
        "/latest.json?os=macos&arch=aarch64&v=0.21.0",
        format!("302 Found\r\nLocation: {redirect_target}"),
        String::new(),
    )
    .await;
    let (fallback, fallback_request) = serve_one(
        "/latest.json",
        "200 OK".into(),
        test_manifest(&redirect_target),
    )
    .await;
    let app = mock_app();
    let update = check_mirror_then_fallback(
        || app.updater_builder().target("darwin-aarch64"),
        mirror,
        &[fallback],
        Some(TEST_INSTALL_ID),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(update.version, "99.0.0");
    let request = mirror_request.await.unwrap();
    assert!(request.starts_with("get /latest.json?os=macos&arch=aarch64&v=0.21.0 http/"));
    assert!(request.contains(&format!(
        "{INSTALL_TOKEN_HEADER}: {}",
        hex::encode(Sha256::digest(TEST_INSTALL_ID.as_bytes()))
    )));
    assert!(!request.contains(TEST_INSTALL_ID));
    assert!(!redirected_request.is_finished());
    redirected_request.abort();
    let request = fallback_request.await.unwrap();
    assert!(!request.contains(INSTALL_TOKEN_HEADER));
    assert!(!request.contains("referer:"));
}

#[tokio::test]
async fn mirror_missing_current_platform_does_not_fall_back_to_github() {
    let manifest_without_current_platform = serde_json::json!({
        "version": "99.0.0",
        "platforms": {
            "other-os-arch": { "url": "https://example.com/VoiceX.bin", "signature": "signed" },
        },
    })
    .to_string();
    let (mirror, mirror_request) = serve_one(
        "/latest.json?os=windows&arch=x86_64&v=0.22.2",
        "200 OK".into(),
        manifest_without_current_platform,
    )
    .await;
    let (fallback, fallback_request) = serve_one(
        "/latest.json",
        "200 OK".into(),
        serde_json::json!({
            "version": "99.0.0",
            "platforms": {},
        })
        .to_string(),
    )
    .await;
    let app = mock_app();
    // Do not set `.target(...)` so the updater uses default multi-target lookup,
    // which returns `Error::TargetsNotFound` when the current platform is absent.
    let err = check_mirror_then_fallback(
        || app.updater_builder(),
        mirror,
        &[fallback],
        Some(TEST_INSTALL_ID),
    )
    .await
    .err()
    .expect("missing current platform should return TargetsNotFound");
    assert!(
        matches!(err, tauri_plugin_updater::Error::TargetsNotFound(_)),
        "expected TargetsNotFound, got {err:?}"
    );
    let request = mirror_request.await.unwrap();
    assert!(request.starts_with("get /latest.json?os=windows&arch=x86_64&v=0.22.2 http/"));
    assert!(
        !fallback_request.is_finished(),
        "fallback endpoint must not be queried when mirror manifest lacks current platform"
    );
    fallback_request.abort();
}

#[tokio::test]
async fn package_keeps_redirects_without_retaining_the_install_token() {
    let (asset, asset_request) = serve_one("/asset", "404 Not Found".into(), String::new()).await;
    let (package, package_request) = serve_one(
        "/package",
        format!("302 Found\r\nLocation: {asset}"),
        String::new(),
    )
    .await;
    let (mirror, mirror_request) =
        serve_one("/latest.json", "200 OK".into(), test_manifest(&package)).await;
    let app = mock_app();
    let update = check_mirror_then_fallback(
        || app.updater_builder().target("darwin-aarch64"),
        mirror,
        &[],
        Some(TEST_INSTALL_ID),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(mirror_request.await.unwrap().contains(INSTALL_TOKEN_HEADER));
    assert!(!update.headers.contains_key(INSTALL_TOKEN_HEADER));
    let error = update.download(|_, _| {}, || {}).await.unwrap_err();
    assert!(error.to_string().contains("404"));
    assert!(!package_request
        .await
        .unwrap()
        .contains(INSTALL_TOKEN_HEADER));
    let request = asset_request.await.unwrap();
    assert!(!request.contains(INSTALL_TOKEN_HEADER));
    assert!(!request.contains("referer:"));
}

#[tokio::test]
async fn mirror_request_error_has_no_install_identifier() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirror = format!(
        "http://{}/latest.json?os=macos",
        listener.local_addr().unwrap()
    )
    .parse()
    .unwrap();
    let request = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let n = stream.read(&mut bytes).await.unwrap();
        // Drop the accepted connection without an HTTP response.
        String::from_utf8_lossy(&bytes[..n]).to_lowercase()
    });
    let app = mock_app();
    let result = check_mirror_then_fallback(
        || app.updater_builder().target("darwin-aarch64"),
        mirror,
        &[],
        Some(TEST_INSTALL_ID),
    )
    .await;
    let Err(err) = result else {
        panic!("expected mirror connection failure");
    };
    let request = tokio::time::timeout(Duration::from_secs(3), request)
        .await
        .unwrap()
        .unwrap();
    let digest = hex::encode(Sha256::digest(TEST_INSTALL_ID.as_bytes()));
    assert!(request.contains(&format!("{INSTALL_TOKEN_HEADER}: {digest}")));
    let message = err.to_string();
    assert!(!message.contains(TEST_INSTALL_ID));
    assert!(!message.contains(&digest));
}

#[tokio::test]
async fn fetch_release_history_uses_mirror_and_falls_back_to_github_without_token() {
    async fn serve_once(
        status: &'static str,
        body: String,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/releases.json", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = [0; 4096];
            let n = stream.read(&mut req).await.unwrap();
            let req_text = String::from_utf8_lossy(&req[..n]).to_lowercase();
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            req_text
        });
        (url, task)
    }

    let mirror_body = serde_json::json!({
        "releases": [
            { "version": "0.22.1", "pub_date": "2026-12-10T07:04:45Z", "notes": "Mirror notes" }
        ]
    })
    .to_string();
    let (mirror_url, mirror_req) = serve_once("200 OK", mirror_body).await;
    let from_mirror = fetch_release_history_from(&mirror_url, None).await.unwrap();
    assert_eq!(from_mirror.len(), 1);
    assert_eq!(from_mirror[0].version, "0.22.1");
    assert_eq!(from_mirror[0].notes.as_deref(), Some("Mirror notes"));
    assert!(from_mirror[0].published_at.is_some());
    let mirror_req = mirror_req.await.unwrap();
    assert!(!mirror_req.contains(INSTALL_TOKEN_HEADER));

    let (failing_mirror, _) = serve_once("404 Not Found", "not found".into()).await;
    let gh_body = serde_json::json!([
        { "tag_name": "v0.22.1", "draft": false, "prerelease": false, "published_at": "2026-12-10T07:04:45Z", "body": "GH notes" },
        { "tag_name": "v0.22.2", "draft": true, "prerelease": false, "published_at": "2026-12-10T08:00:00Z", "body": "Draft" }
    ])
    .to_string();
    let (gh_url, gh_req) = serve_once("200 OK", gh_body).await;
    let from_gh = fetch_release_history_from(&failing_mirror, Some(&gh_url))
        .await
        .unwrap();
    assert_eq!(from_gh.len(), 1);
    assert_eq!(from_gh[0].version, "0.22.1");
    assert_eq!(from_gh[0].notes.as_deref(), Some("GH notes"));
    let gh_req = gh_req.await.unwrap();
    assert!(!gh_req.contains(INSTALL_TOKEN_HEADER));
}
