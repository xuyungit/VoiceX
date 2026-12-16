//! Rules for what a log line may carry.
//!
//! Default dictation logs should record stages, counts and durations. Even a
//! short preview can reveal an entire utterance. Keep such text behind explicit
//! diagnostics or debug logging. Never log credentials or signed upload URLs.

use log::{Level, Log, Metadata, Record};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const LOG_FILE_NAME: &str = "voicex.log";
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Keep diagnostics for GUI launches too, while retaining terminal output.
pub fn init(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(directory)?;
    let writer = DiagnosticWriter::new(directory.join(LOG_FILE_NAME), MAX_LOG_BYTES)?;
    let logger =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
            .write_style(env_logger::WriteStyle::Never)
            .target(env_logger::Target::Pipe(Box::new(writer)))
            .build();
    let max_level = logger.filter();
    log::set_boxed_logger(Box::new(DiagnosticLogger(logger)))?;
    log::set_max_level(max_level);
    log::info!("Diagnostic logs: {}", directory.display());
    install_panic_hook();
    Ok(())
}

// GPUI probes optional capabilities through APIs that log failures. Classify
// the known probes before env_logger filters records for both stderr and disk.
struct DiagnosticLogger(env_logger::Logger);

impl Log for DiagnosticLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.0.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        match diagnostic_level(record) {
            Some(level) if level == record.level() => self.0.log(record),
            Some(level) => self.0.log(
                &Record::builder()
                    .level(level)
                    .target(record.target())
                    .module_path(record.module_path())
                    .file(record.file())
                    .line(record.line())
                    .args(*record.args())
                    .build(),
            ),
            None => (),
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

const DXGI_DEBUG_UNAVAILABLE: &str =
    "Failed to get DXGI debug interface. DirectX debugging features will be disabled.";

fn diagnostic_level(record: &Record<'_>) -> Option<Level> {
    let target = record.target();
    if record.level() == Level::Warn {
        // gpui-component compares a monospace candidate with a deliberate miss.
        if target == "gpui::text_system"
            && record.args().to_string().starts_with(
                r#"failed to load font Font { family: "gpui-kit-font-that-is-not-installed","#,
            )
        {
            return Some(Level::Debug);
        }
        if target == "gpui_d3d11::directx_devices"
            && record.args().to_string() == DXGI_DEBUG_UNAVAILABLE
        {
            return Some(Level::Debug);
        }
    }
    // GPUI's log_err can have an empty target. Match the pinned debug probe
    // only: device creation in the same file can report the same HRESULT.
    // On a dependency change, prefer a duplicate to losing a real failure.
    if record.level() == Level::Error
        && record.line() == Some(82)
        && record.file().is_some_and(|file| {
            file.replace('\\', "/")
                .ends_with("gpui-pre-d3d11-0.3.16/src/directx_devices.rs")
        })
        && record.args().to_string().ends_with("(0x887A002D)")
    {
        return None;
    }
    Some(record.level())
}

/// A GUI launch has no terminal, so without this a panic on any thread would
/// leave no trace in the diagnostic log. The default hook still runs after,
/// keeping terminal output for `cargo xtask dev`.
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".into());
        log::error!(
            "Panic on thread {} at {}: {}\n{}",
            thread.name().unwrap_or("<unnamed>"),
            location,
            message,
            std::backtrace::Backtrace::force_capture()
        );
        default_hook(info);
    }));
}

struct DiagnosticWriter {
    file: File,
    path: PathBuf,
    bytes: u64,
    limit: u64,
}

impl DiagnosticWriter {
    fn new(path: PathBuf, limit: u64) -> io::Result<Self> {
        let mut file = OpenOptions::new().create(true).write(true).open(&path)?;
        let bytes = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            path,
            bytes,
            limit,
        })
    }

    fn write_file(&mut self, record: &[u8]) -> io::Result<()> {
        if self.bytes > 0 && self.bytes.saturating_add(record.len() as u64) > self.limit {
            // Copy then truncate works with an open handle on Windows as well.
            // Keep one backup, and never split/truncate an individual diagnostic.
            self.file.flush()?;
            std::fs::copy(&self.path, self.path.with_extension("log.1"))?;
            self.file.set_len(0)?;
            self.file.seek(SeekFrom::Start(0))?;
            self.bytes = 0;
        }
        self.file.write_all(record)?;
        self.bytes += record.len() as u64;
        self.file.flush()
    }
}

impl Write for DiagnosticWriter {
    fn write(&mut self, record: &[u8]) -> io::Result<usize> {
        // A GUI process can lack stderr; this must not prevent file logging.
        let _ = io::stderr().write_all(record);
        if let Err(error) = self.write_file(record) {
            eprintln!(
                "VoiceX could not write diagnostic log {}: {error}",
                self.path.display()
            );
            return Err(error);
        }
        Ok(record.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_gpui_probes_are_quiet() {
        use Level::{Debug, Error, Warn};
        let dx = r"C:\registry\gpui-pre-d3d11-0.3.16\src\directx_devices.rs";
        let probe = |line, message: &str| {
            diagnostic_level(
                &Record::builder()
                    .level(Error)
                    .file(Some(dx))
                    .line(Some(line))
                    .args(format_args!("{message}"))
                    .build(),
            )
        };
        let missing = "已缺失或不匹配的 SDK 组件。 (0x887A002D)";
        assert_eq!(probe(82, missing), None);
        assert_eq!(probe(133, missing), Some(Error));
        assert_eq!(probe(82, "Device lost (0x887A0005)"), Some(Error));
        assert_eq!(probe(82, "RefCell already borrowed"), Some(Error));

        let warning = |target: &str, message: &str| {
            diagnostic_level(
                &Record::builder()
                    .level(Warn)
                    .target(target)
                    .args(format_args!("{message}"))
                    .build(),
            )
        };
        let devices = "gpui_d3d11::directx_devices";
        assert_eq!(warning(devices, DXGI_DEBUG_UNAVAILABLE), Some(Debug));
        assert_eq!(warning(devices, "Cannot create device"), Some(Warn));
        let font = |family| {
            let message = format!(
                r#"failed to load font Font {{ family: "{family}", features: FontFeatures }}"#
            );
            warning("gpui::text_system", &message)
        };
        assert_eq!(font("gpui-kit-font-that-is-not-installed"), Some(Debug));
        assert_eq!(font("Microsoft YaHei UI"), Some(Warn));
    }

    #[test]
    fn file_logs_append_across_launches_and_rotate_without_cutting_errors() {
        let directory = std::env::temp_dir().join(format!("voicex-logs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("voicex.log");
        let original = "HTTP 503: {\"request_id\":\"abc413\"}\noriginal detail\n";
        {
            let mut writer =
                DiagnosticWriter::new(path.clone(), original.len() as u64 + 8).unwrap();
            writer.write_file(b"before\n").unwrap();
        }
        {
            let mut writer =
                DiagnosticWriter::new(path.clone(), original.len() as u64 + 8).unwrap();
            writer.write_file(original.as_bytes()).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("before\n{original}")
            );
            writer.write_file(b"next error\n").unwrap();
            assert_eq!(
                std::fs::read_to_string(path.with_extension("log.1")).unwrap(),
                format!("before\n{original}")
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "next error\n");
            // A long diagnostic remains complete even when it exceeds the limit.
            let long = "x".repeat(200);
            writer.write_file(long.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), long);
            assert_eq!(
                std::fs::read_to_string(path.with_extension("log.1")).unwrap(),
                "next error\n"
            );
        }
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
