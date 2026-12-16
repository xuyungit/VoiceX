//! Monotonic host timings. Never record PCM, key sequences, text or window titles.
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    sync::{OnceLock, mpsc},
    time::Instant,
};

static CURRENT_FILE: OnceLock<std::path::PathBuf> = OnceLock::new();

pub fn current_file() -> Option<&'static std::path::Path> {
    CURRENT_FILE.get().map(|p| p.as_path())
}

static START: OnceLock<Instant> = OnceLock::new();
static TX: OnceLock<mpsc::Sender<(String, bool)>> = OnceLock::new();

pub struct Logger {
    _instance: File,
    writer: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl Logger {
    pub fn finish(self) {
        log::logger().flush();
        if let Some(tx) = TX.get() {
            let _ = tx.send((String::new(), true));
        }
        if self.writer.is_some_and(|writer| writer.join().is_err()) {
            eprintln!("Trace writer panicked");
        }
    }
}

fn prune_traces(dir: &std::path::Path) -> std::io::Result<()> {
    let mut files = vec![];
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((ms, pid)) = name.to_str().and_then(|n| {
            n.strip_prefix("trace-")?
                .strip_suffix(".tsv")?
                .split_once('-')
        }) else {
            continue;
        };
        if let (Ok(time), Ok(_)) = (ms.parse::<u64>(), pid.parse::<u32>())
            && entry.file_type()?.is_file()
        {
            files.push((time, entry.path()));
        }
    }
    files.sort_unstable();
    for (_, path) in files.iter().rev().skip(9) {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub fn init(
    restarting: bool,
    trace_requested: bool,
    paths: &crate::profile::Paths,
) -> anyhow::Result<(Logger, std::path::PathBuf)> {
    START.set(Instant::now()).unwrap();
    let crate::profile::Paths { root: dir, logs } = paths;
    fs::create_dir_all(dir)?;
    anyhow::ensure!(
        dir.canonicalize()?
            == dir
                .parent()
                .unwrap()
                .canonicalize()?
                .join(crate::profile::ID),
        "Unexpected profile directory"
    );
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("instance.lock"))?;
    acquire_instance(&lock, restarting)?;
    if crate::profile::DAILY {
        fs::create_dir_all(logs)?;
    } else {
        crate::storage::private_dir(dir, "logs")?;
    }
    voicex_desktop::diagnostics::init(logs).map_err(|err| anyhow::anyhow!("{err}"))?;
    CURRENT_FILE
        .set(logs.join(voicex_desktop::diagnostics::LOG_FILE_NAME))
        .expect("diagnostics initialized once");
    let writer = if trace_requested || all_frames() || std::env::var_os("VOICEX_TRACE").is_some() {
        Some(start_trace(dir)?)
    } else {
        None
    };
    mark(
        0,
        format_args!(
            "build version={} os={} arch={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
    mark(
        0,
        if crate::profile::DAILY {
            "sync=configured db=voicex"
        } else {
            "sync=auto-loopback db=lab-only"
        },
    );
    Ok((
        Logger {
            _instance: lock,
            writer,
        },
        dir.clone(),
    ))
}
fn start_trace(
    dir: &std::path::Path,
) -> anyhow::Result<std::thread::JoinHandle<std::io::Result<()>>> {
    if let Err(e) = prune_traces(dir) {
        log::warn!("Trace cleanup failed: {e}");
    }
    let path = dir.join(format!(
        "trace-{}-{}.tsv",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
        std::process::id()
    ));
    let file = File::create_new(&path)?;
    let (tx, rx) = mpsc::channel();
    TX.set(tx).unwrap();
    Ok(std::thread::Builder::new()
        .name("event-trace".into())
        .spawn(move || {
            (|| -> std::io::Result<()> {
                let mut out = BufWriter::new(file);
                let mut remaining = 8 * 1024 * 1024usize;
                for (line, flush) in rx {
                    if line.is_empty() {
                        break;
                    }
                    let Some(left) = remaining.checked_sub(line.len() + 1) else {
                        log::warn!("TSV trace reached 8 MiB, stopping capture");
                        break;
                    };
                    remaining = left;
                    writeln!(out, "{line}")?;
                    if flush {
                        out.flush()?;
                    }
                }
                out.flush()
            })()
            .inspect_err(|e| log::error!("Trace writing stopped: {e}"))
        })?)
}

pub fn all_frames() -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    *ALL.get_or_init(|| std::env::var_os("VOICEX_TRACE_FRAMES").is_some())
}
pub fn mark(id: u64, what: impl std::fmt::Display) {
    at(Instant::now(), id, what)
}
// Keep short internal steps available in explicit traces and debug logs.
pub fn detail(id: u64, what: impl std::fmt::Display) {
    if TX.get().is_some() || log::log_enabled!(target:"voicex_gpui::stage", log::Level::Debug) {
        record(
            Instant::now(),
            id,
            what.to_string(),
            Some(log::Level::Debug),
        );
    }
}
// Per-frame diagnostics belong only to the opt-in TSV. Do not even query
// window geometry or format a line during ordinary redraws.
pub fn frame(id: u64, describe: impl FnOnce() -> String) {
    if TX.get().is_some() {
        record(Instant::now(), id, describe(), None);
    }
}
pub fn at(time: Instant, id: u64, what: impl std::fmt::Display) {
    record(time, id, what.to_string(), Some(log::Level::Info));
}
fn record(time: Instant, id: u64, mut event: String, level: Option<log::Level>) {
    let Some(start) = START.get() else { return };
    let micros = time.saturating_duration_since(*start).as_micros();
    if event.contains(['\n', '\r', '\t']) {
        event = event
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
    }
    if let Some(level) = level {
        log::log!(target: "voicex_gpui::stage", level, "session={id} +{micros}us {event}");
    }
    if let Some(tx) = TX.get() {
        let _ = tx.send((format!("{micros}\t{id}\t{event}"), level.is_some()));
    }
}
// A user-requested relaunch starts the same executable after workers shut
// down. The old logger keeps the lock until log shutdown finishes.
fn acquire_instance(lock: &File, restarting: bool) -> anyhow::Result<()> {
    use std::{fs::TryLockError, time::Duration};
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Err(TryLockError::WouldBlock)
                if restarting && start.elapsed() < Duration::from_secs(10) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return Ok(result?),
        }
    }
}

#[cfg(feature = "integration-tests")]
#[test]
fn only_a_requested_restart_waits_for_the_previous_instance() {
    let first = tempfile::NamedTempFile::new().unwrap();
    let second = first.reopen().unwrap();
    acquire_instance(first.as_file(), false).unwrap();
    assert!(acquire_instance(&second, false).is_err());
    let join = std::thread::spawn(move || acquire_instance(&second, true));
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert!(!join.is_finished());
    first.as_file().unlock().unwrap();
    join.join().unwrap().unwrap();
}

#[test]
#[ignore = "run separately: installs the process logger and raises a caught synthetic panic"]
fn isolated_diagnostics_record_worker_panics_and_escape_tsv() {
    let root = tempfile::tempdir().unwrap();
    let paths = crate::profile::Paths::resolve(Some(root.path())).unwrap();
    let (logger, dir) = init(false, true, &paths).unwrap();
    log::warn!("synthetic warning");
    frame(0, || "shell visible=true".into());
    detail(7, "internal_step");
    mark(7, "stage\twith\nbreak");
    assert!(
        std::thread::spawn(|| panic!("synthetic worker failure"))
            .join()
            .is_err()
    );
    logger.finish();
    let log = fs::read_to_string(current_file().unwrap()).unwrap();
    assert!(
        log.contains("synthetic warning")
            && log.contains("Panic on thread")
            && log.contains("synthetic worker failure")
    );
    let trace = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "tsv"))
        .unwrap();
    let lines = fs::read_to_string(trace).unwrap();
    assert!(lines.lines().all(|s| s.split('\t').count() == 3));
    assert!(lines.contains(r"stage\twith\nbreak"));
    assert!(lines.contains("internal_step"));
    assert_eq!(
        log.contains("internal_step"),
        log::log_enabled!(target: "voicex_gpui::stage", log::Level::Debug)
    );
    assert!(lines.contains("shell visible=true") && !log.contains("shell visible=true"));
}
