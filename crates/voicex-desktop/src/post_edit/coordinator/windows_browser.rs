//! Opt-in native UIA test. The loopback socket drives only a disposable page.
use super::*;
use crate::post_edit::range::RangeError;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::{fs, thread};
use tokio_tungstenite::tungstenite::{WebSocket, accept};

struct Browser(Child);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn show(socket: &mut WebSocket<TcpStream>, id: &str, text: &str) {
    socket
        .send(serde_json::json!([id, text]).to_string().into())
        .unwrap();
    assert_eq!(socket.read().unwrap().into_text().unwrap().as_str(), id);
}

fn sample(reader: &ObserverWorker, pid: u32, capture: bool, expected: &str) -> OwnedSnapshot {
    // The accessibility tree can lag a DOM update. Never recapture the
    // editor during a retained read or silently accept a stale snapshot.
    let start = Instant::now();
    loop {
        let result = if capture {
            reader.capture(0, pid, READ_TIMEOUT)
        } else {
            reader.read(0, READ_TIMEOUT)
        };
        if let Ok(s) = &result {
            if s.text == expected
                || (expected.is_empty() && matches!(s.text.as_str(), "\n" | "\r\n"))
            {
                return result.unwrap();
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "expected {expected:?}, got {:?}",
            result.as_ref().map(|s| (s.text.len(), &s.selection_utf16))
        );
        thread::sleep(Duration::from_millis(40));
    }
}

#[test]
#[ignore = "opens an isolated Chromium window on the Windows desktop"]
fn windows_chromium() {
    let _ = env_logger::try_init();
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("fixture.html");
    fs::write(
        &page,
        include_str!("../../../../../scripts/post-edit/windows-browser.html"),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut url = reqwest::Url::from_file_path(&page).unwrap();
    url.set_fragment(Some(&listener.local_addr().unwrap().port().to_string()));
    let executable = std::env::var_os("VOICEX_CHROMIUM").unwrap_or_else(|| {
        std::path::PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap())
            .join(r"Microsoft\Edge\Application\msedge.exe")
            .into_os_string()
    });
    let mut browser = Browser(
        Command::new(executable)
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-mode",
                "--disable-sync",
                "--force-renderer-accessibility",
            ])
            .arg(format!(
                "--user-data-dir={}",
                dir.path().join("profile").display()
            ))
            .arg(format!("--app={url}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = browser.0.id();
    let started = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    started.elapsed() < Duration::from_secs(20)
                        && browser.0.try_wait().unwrap().is_none(),
                    "fixture startup failed"
                );
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut socket = accept(stream).unwrap();
    let _guard = diagnostics::TEST_LOCK.lock().unwrap();
    diagnostics::set_enabled(true);
    let c = coordinator().unwrap();
    let reader = &c.worker;
    for (id, prefix) in [
        ("input", "前文："),
        ("textarea", "前文："),
        ("rich", "前文："),
        ("rich", ""),
    ] {
        println!("testing {id}, prefix={prefix:?}");
        show(&mut socket, id, prefix);
        let before = sample(reader, pid, true, prefix);
        let text = format!("{prefix}支座返力");
        show(&mut socket, id, &text);
        let after = sample(reader, pid, false, &text);
        let tracker = RangeTracker::from_before_after(
            &as_snapshot(&before),
            &as_snapshot(&after),
            "支座返力",
        )
        .unwrap_or_else(|e| {
            panic!(
                "{e:?}: pre={:?}, selection={:?}, post={:?}",
                before.text, before.selection_utf16, after.selection_utf16
            )
        });
        let edited = format!("{prefix}支座反力");
        show(&mut socket, id, &edited);
        let changed = sample(reader, pid, false, &edited);
        assert_eq!(tracker.slice(&as_snapshot(&changed)), Ok("支座反力"));
        let continued = format!("{edited}继续写");
        show(&mut socket, id, &continued);
        let next = sample(reader, pid, false, &continued);
        assert_eq!(
            tracker.slice(&as_snapshot(&next)),
            Err(RangeError::Ambiguous)
        );
        show(&mut socket, id, "");
        let cleared = sample(reader, pid, false, "");
        assert_eq!(
            tracker.slice(&as_snapshot(&cleared)),
            Err(RangeError::FieldCleared)
        );
    }
    for (id, error) in [
        ("password", ReadError::SecureInput),
        ("readonly", ReadError::Unsupported),
    ] {
        show(&mut socket, id, "synthetic");
        assert!(matches!(
            reader.read(0, READ_TIMEOUT),
            Err(ReadError::TargetChanged | ReadError::SecureInput | ReadError::Unsupported)
        ));
        assert_eq!(reader.capture(0, pid, READ_TIMEOUT).err(), Some(error));
    }

    // Hold the new draft for less than the first periodic reread. This
    // exercises UIA events, the production coordinator and actual DOM resets.
    show(&mut socket, "rich", "");
    sample(reader, pid, true, "");
    let pending = prepare(begin_attempt(), pid).unwrap();
    let mut receipt = tests::receipt(Instant::now());
    receipt.resolved_app.as_mut().unwrap().process_id = pid;
    show(&mut socket, "rich", "支座返力");
    receipt.dispatch_finished_at = Some(Instant::now());
    let session = pending
        .dispatched_with_schedule(
            receipt,
            "支座返力".into(),
            [
                Duration::from_secs(2),
                Duration::from_secs(3),
                Duration::from_secs(4),
            ],
        )
        .unwrap();
    let start = Instant::now();
    while diagnostics::snapshot().status == Status::Verifying
        && start.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(diagnostics::snapshot().status, Status::Observing);
    show(&mut socket, "rich", "支座反力");
    thread::sleep(Duration::from_millis(750));
    show(&mut socket, "rich", "");
    let record = session.join().unwrap().expect("missed quick edit");
    let record = crate::post_edit::records::store_fixture_edit(&record, "支座返力");
    assert_eq!(record.original_text, "支座返力");
    assert_eq!(record.edited_text, "支座反力");
    assert_eq!(record.end_reason, "field_cleared");
    assert_eq!(record.strategy, "event_with_polling");
    assert!(diagnostics::snapshot().last_observed_ms.unwrap() < 1000);
    diagnostics::set_enabled(false);
}
