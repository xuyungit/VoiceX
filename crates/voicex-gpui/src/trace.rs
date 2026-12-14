//! Monotonic host timings. Never record PCM, key sequences, text or window titles.
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    sync::{OnceLock, mpsc},
    time::Instant,
};

static START: OnceLock<Instant> = OnceLock::new();
static TX: OnceLock<mpsc::Sender<String>> = OnceLock::new();

pub fn init() -> anyhow::Result<(std::thread::JoinHandle<()>, std::path::PathBuf)> {
    START.set(Instant::now()).unwrap();
    #[cfg(target_os = "macos")]
    let base = std::path::PathBuf::from(std::env::var("HOME")?).join("Library/Application Support");
    #[cfg(windows)]
    let base = std::path::PathBuf::from(std::env::var("LOCALAPPDATA")?);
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
    lock.try_lock()?;
    let file = File::create_new(dir.join(format!(
            "trace-{}-{}.tsv",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
            std::process::id()
        )))?;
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
    mark(
        0,
        "root <appdata>/com.voicex.gpui-lab sync=off db=lab-only mute=off",
    );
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
