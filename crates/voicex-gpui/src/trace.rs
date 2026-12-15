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

pub fn init(
    restarting: bool,
    temporary_base: Option<&std::path::Path>,
) -> anyhow::Result<(std::thread::JoinHandle<()>, std::path::PathBuf)> {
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
    let join = std::thread::spawn(move || {
        let _lock = lock;
        let mut out = BufWriter::new(file);
        for line in rx {
            if line.is_empty() {
                break;
            }
            writeln!(out, "{line}").expect("write trace");
            if !line.contains("\tpaint ") && !line.contains("\trender ") {
                out.flush().expect("flush trace");
            }
        }
        out.flush().unwrap();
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
    mark(0, "sync=manual-loopback db=lab-only");
    Ok((join, dir))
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
pub fn finish() {
    TX.get().unwrap().send(String::new()).unwrap();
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
