//! Run explicitly with --features download-integration-tests. No public hosts.
use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

#[tokio::test]
async fn mirror_token_is_absent_from_redirects_fallback_notes_and_packages() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut count = 0;
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut lines = BufReader::new(&mut stream).lines();
            let request = lines.next_line().await.unwrap().unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            let mut headers = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
                headers.push(line);
            }
            let token = headers
                .iter()
                .find_map(|s| s.strip_prefix("x-voicex-install-token: "));
            let mut status = "200 OK";
            let body = if path.starts_with("/latest?") {
                assert!(
                    path.contains("os=")
                        && path.contains("arch=")
                        && path.contains(&format!("v={VERSION}"))
                );
                assert_eq!(token.unwrap(), format!("{:x}", Sha256::digest(b"fixture")));
                count += 1;
                if count == 3 {
                    status = "204 No Content";
                    String::new()
                } else if count == 1 {
                    status = "302 Found\r\nLocation: /forbidden";
                    String::new()
                } else {
                    r#"{"version":"99.0.0","platforms":{}}"#.into()
                }
            } else {
                assert!(token.is_none());
                match path {
                    "/fallback" => serde_json::json!({"version":"99.0.0","notes":"## 中文\n最新\n## English\nLatest","platforms":{
                        target():{"url":"https://example.invalid/pkg","signature":"test"}
                    }})
                    .to_string(),
                    "/history" => serde_json::json!({"releases":[
                        {"version": VERSION, "notes":"Installed"},
                        {"version":"98.0.0","notes":"## 中文\n**改进**\n## English\n**Better**"},
                        {"version":"99.0.0","notes":"Stale"}
                    ]}).to_string(),
                    "/pkg" => {
                        status = "302 Found\r\nLocation: /bytes";
                        String::new()
                    }
                    "/bytes" => "artifact".into(),
                    "/truncated" => {
                        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nshort").await.unwrap();
                        continue;
                    }
                    _ => panic!("unexpected request to {path}"),
                }
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            if count == 3 {
                break;
            }
        }
    });
    let sources = Sources {
        mirror: &format!("{base}/latest"),
        fallback: &format!("{base}/fallback"),
        history: &format!("{base}/history"),
        github: &format!("{base}/github"),
    };
    let service = Service::new(sources, Some("fixture".into()), || {
        Client::builder().no_proxy().timeout(Duration::from_secs(3))
    })
    .unwrap();
    let Report::Available(mut offer) = service.check(None).await.unwrap() else {
        panic!()
    };
    let [latest, previous] = offer.releases.as_slice() else {
        panic!("expected the manifest and one intermediate release")
    };
    assert_eq!(latest.notes.localized(true).as_str(), "Latest");
    assert_eq!(previous.notes.localized(false).as_str(), "**改进**");
    offer.package.url = format!("{base}/pkg");
    let mut last = None;
    assert_eq!(
        service
            .download(&offer.package, |n, total| last = Some((n, total)))
            .await
            .unwrap(),
        b"artifact"
    );
    assert_eq!(last, Some((8, Some(8))));
    offer.package.url = format!("{base}/truncated");
    assert!(matches!(
        service.download(&offer.package, |_, _| {}).await,
        Err(Failure::Download)
    ));
    assert!(matches!(service.check(None).await, Ok(Report::Waiting(_))));
    assert!(matches!(
        service.check(Some(&offer.package)).await,
        Ok(Report::Current)
    ));
    server.await.unwrap();
    assert!(matches!(service.check(None).await, Err(Failure::Check)));
}
