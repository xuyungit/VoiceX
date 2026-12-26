//! Native browser fixtures. The loopback socket drives only a disposable page.
use super::*;
#[cfg(target_os = "windows")]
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

fn open_browser() -> (tempfile::TempDir, Browser, WebSocket<TcpStream>) {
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
        #[cfg(target_os = "macos")]
        return "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into();
        #[cfg(target_os = "windows")]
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
    (dir, browser, accept(stream).unwrap())
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "opens an isolated Chromium window on the Windows desktop"]
fn windows_chromium() {
    let (_dir, browser, mut socket) = open_browser();
    let pid = browser.0.id();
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

#[test]
#[ignore = "opens disposable Chrome/Edge on an interactive desktop"]
fn native_history() {
    let _guard = diagnostics::TEST_LOCK.lock().unwrap();
    let (_dir, browser, mut socket) = open_browser();
    let pid = browser.0.id();
    diagnostics::set_enabled(true);
    let a = "请复核支座返力数据";
    let b = "请复核支座反力数据";
    let next = "明天几点准备出发呢";
    let first = "请检查支座返力数据";
    let second = "请检查轴承返力数据";
    let third = "请检查轴承受压数据";
    // Use the actual event loop. The driver owns the expected answer and
    // never types a key, touches the clipboard or sends a real message.
    for (name, prefix, steps, answer) in [
        ("send", "", vec![(600, "")], None),
        ("word", "", vec![(300, b), (1100, "")], Some(b)),
        (
            "stale",
            "",
            vec![(300, b), (1100, "请复核支座反力"), (210, "")],
            Some("请复核支座反力"),
        ),
        ("undo", "", vec![(300, b), (1100, a), (600, "")], None),
        (
            "refill",
            "",
            vec![(300, "请复核支座数据"), (300, b), (1100, "")],
            Some(b),
        ),
        ("empty_span", "前文", vec![(300, "")], None),
        ("next_draft", "前文", vec![(300, ""), (500, next)], None),
        ("missed_clear", "", vec![(300, next)], None),
        (
            "rewrite",
            "",
            vec![(300, "请核对支座反力数据"), (1100, "")],
            Some("请核对支座反力数据"),
        ),
        ("fast", "", vec![(300, b), (230, "")], Some(b)),
        (
            "append",
            "前文",
            vec![(300, b), (1100, "请复核支座反力数据并签字"), (650, "")],
            Some(b),
        ),
        (
            "append_undo",
            "",
            vec![(300, b), (1100, "请复核支座返力数据并签字"), (650, "")],
            None,
        ),
        (
            "progressive",
            "",
            vec![(300, first), (480, second), (480, third), (1100, "")],
            Some(third),
        ),
        (
            "jump",
            "",
            vec![(300, first), (480, third), (1100, "")],
            None,
        ),
    ] {
        let worker = ObserverWorker::start().unwrap();
        show(&mut socket, "rich", prefix);
        let before = sample(&worker, pid, true, prefix);
        let mut receipt = tests::receipt(Instant::now());
        receipt.resolved_app.as_mut().unwrap().process_id = pid;
        show(&mut socket, "rich", &format!("{prefix}{a}"));
        receipt.dispatch_finished_at = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(before)).unwrap();
        let stop = Arc::new(Mutex::new(None));
        let attempt = begin_attempt();
        let mut base =
            establish_baseline(&worker, 0, attempt, rx, &stop, &receipt, a, &SystemClock)
                .unwrap_or_else(|err| panic!("{name}: {:?}", err.reason));
        let done = thread::scope(|scope| {
            scope.spawn(|| {
                for (ms, text) in steps {
                    thread::sleep(Duration::from_millis(ms));
                    show(&mut socket, "rich", &format!("{prefix}{text}"));
                }
            });
            observe(
                &worker,
                0,
                attempt,
                &stop,
                &mut base,
                [1, 2, 3].map(Duration::from_secs),
                &SystemClock,
            )
        });
        let record = record_for(
            &receipt,
            receipt.resolved_app.as_ref().unwrap(),
            receipt.dispatch_finished_at.unwrap(),
            &base.observation,
            &done.result,
            done.reason,
            base.strategy,
            base.evidence,
        );
        let stored = record
            .as_ref()
            .map(|r| super::super::records::store_fixture_edit(r, a));
        let actual = stored.as_ref().map(|r| r.edited_text.as_str());
        println!(
            "native {name} saved={} end={:?} reads={}",
            actual.is_some(),
            done.reason,
            base.native_reads
        );
        if matches!(name, "stale" | "fast") {
            // The last edit may not have survived long enough to confirm.
            assert!(actual.is_none() || actual == answer, "{name}");
        } else {
            assert_eq!(actual, answer, "{name}");
        }
    }
    diagnostics::set_enabled(false);
}
