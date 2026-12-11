use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn server(response: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/model", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut buffer = [0; 1024];
            let n = socket.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&buffer[..n]);
        }
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(bytes).unwrap()
    });
    (url, task)
}

fn spec() -> ModelFile {
    ModelFile {
        name: "weights".into(),
        bytes: 6,
        sha256: hex::encode(Sha256::digest(b"abcdef")),
    }
}

#[tokio::test]
async fn resumes_from_the_existing_length_and_verifies_the_whole_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("weights");
    tokio::fs::write(&path, b"abc").await.unwrap();
    let (url, task) = server("HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nConnection: close\r\n\r\ndef").await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    download_file(
        &client,
        &url,
        &path,
        &spec(),
        &CancellationToken::new(),
        |_, _| {},
    )
    .await
    .unwrap();
    assert!(task
        .await
        .unwrap()
        .to_lowercase()
        .contains("range: bytes=3-"));
    assert_eq!(tokio::fs::read(path).await.unwrap(), b"abcdef");
}

#[tokio::test]
async fn a_server_ignoring_range_cannot_append_a_second_copy() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("weights");
    tokio::fs::write(&path, b"abc").await.unwrap();
    let (url, task) =
        server("HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef").await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert!(download_file(
        &client,
        &url,
        &path,
        &spec(),
        &CancellationToken::new(),
        |_, _| {}
    )
    .await
    .unwrap_err()
    .contains("Resume rejected"));
    task.await.unwrap();
    assert_eq!(tokio::fs::read(path).await.unwrap(), b"abc");
}

#[tokio::test]
async fn corrupt_complete_files_are_rejected_without_a_network_request() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("weights");
    tokio::fs::write(&path, b"abcdeg").await.unwrap();
    assert!(download_file(
        &client().unwrap(),
        "http://127.0.0.1:1",
        &path,
        &spec(),
        &CancellationToken::new(),
        |_, _| {}
    )
    .await
    .unwrap_err()
    .contains("SHA-256"));
}

#[tokio::test]
async fn pausing_flushes_partial_bytes_for_a_later_process_to_resume() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("weights");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabc")
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let (received, ready) = tokio::sync::oneshot::channel();
    let target = path.clone();
    let download = tokio::spawn(async move {
        let mut received = Some(received);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        download_file(&client, &url, &target, &spec(), &stop, |n, _| {
            if n == 3 {
                if let Some(sender) = received.take() {
                    sender.send(()).unwrap();
                }
            }
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), ready)
        .await
        .unwrap()
        .unwrap();
    cancel.cancel();
    assert_eq!(download.await.unwrap().unwrap_err(), "cancelled");
    assert_eq!(tokio::fs::read(path).await.unwrap(), b"abc");
    server.abort();
}
