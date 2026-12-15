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
static TX: OnceLock<mpsc::Sender<String>> = OnceLock::new();

pub struct Logger {
    _instance: File,
    writer: std::thread::JoinHandle<std::io::Result<()>>,
}

impl Logger {
    pub fn finish(self) {
        if let Some(tx) = TX.get() {
            let _ = tx.send(String::new());
        }
        if self.writer.join().is_err() {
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
    temporary_base: Option<&std::path::Path>,
) -> anyhow::Result<(Logger, std::path::PathBuf)> {
    START.set(Instant::now()).unwrap();
    #[cfg(target_os = "macos")]
    let base = std::path::PathBuf::from(std::env::var("HOME")?).join("Library/Application Support");
    #[cfg(windows)]
    let base = std::path::PathBuf::from(std::env::var("LOCALAPPDATA")?);
    let base = temporary_base.unwrap_or(&base);
    let dir = base.join("com.voicex.gpui-lab");
    fs::create_dir_all(&dir)?;
    anyhow::ensure!(
        dir.canonicalize()? == base.canonicalize()?.join("com.voicex.gpui-lab"),
        "unexpected lab directory"
    );
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("instance.lock"))?;
    acquire_instance(&lock, restarting)?;
    if let Err(e) = prune_traces(&dir) {
        eprintln!("Trace cleanup failed: {e}");
    }
    let path = dir.join(format!(
        "trace-{}-{}.tsv",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
        std::process::id()
    ));
    let file = File::create_new(&path)?;
    CURRENT_FILE.set(path).expect("trace initialized once");
    let (tx, rx) = mpsc::channel::<String>();
    TX.set(tx).unwrap();
    let writer = std::thread::spawn(move || {
        (|| -> std::io::Result<()> {
            let mut out = BufWriter::new(file);
            for line in rx {
                if line.is_empty() {
                    break;
                }
                writeln!(out, "{line}")?;
                if !line.contains("\tpaint ") && !line.contains("\trender ") {
                    out.flush()?;
                }
            }
            out.flush()
        })()
        .inspect_err(|e| eprintln!("Trace writing stopped: {e}"))
    });
    mark(
        0,
        format_args!(
            "build version={} os={} arch={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
    mark(0, "sync=auto-loopback db=lab-only");
    Ok((
        Logger {
            _instance: lock,
            writer,
        },
        dir,
    ))
}
pub fn all_frames() -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    *ALL.get_or_init(|| std::env::var_os("VOICEX_TRACE_FRAMES").is_some())
}
pub fn mark(id: u64, what: impl std::fmt::Display) {
    at(Instant::now(), id, what)
}
pub fn at(time: Instant, id: u64, what: impl std::fmt::Display) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(format!(
            "{}\t{id}\t{what}",
            time.duration_since(*START.get().unwrap()).as_micros()
        ));
    }
}
// A user-requested relaunch starts the same executable after workers shut
// down. The old logger keeps the Lab lock until the process actually exits.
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
