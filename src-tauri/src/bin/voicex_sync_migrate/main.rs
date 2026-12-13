//! The existing repair command remains available to operators.
mod repair;
use repair::{run_repair, RepairConfig};
use std::path::PathBuf;

const USAGE: &str = "Usage: voicex-sync-migrate --repair-device --server-v2 <path>
    --in-device-db <path> --out-device-db <path> --recovery-key-file <path> [--replay-history]";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut repair = false;
    let mut server = None;
    let mut input = None;
    let mut output = None;
    let mut key = None;
    let mut replay_history = false;
    while let Some(arg) = args.next() {
        let mut path = || {
            args.next()
                .filter(|s| !s.starts_with("--"))
                .map(PathBuf::from)
                .unwrap_or_else(|| usage())
        };
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            "--repair-device" => repair = true,
            "--server-v2" => server = Some(path()),
            "--in-device-db" => input = Some(path()),
            "--out-device-db" => output = Some(path()),
            "--recovery-key-file" => key = Some(path()),
            "--replay-history" => replay_history = true,
            _ => usage(),
        }
    }
    if !repair {
        usage();
    }
    let config = RepairConfig {
        server_v2_db: server.unwrap_or_else(|| usage()),
        in_device_db: input.unwrap_or_else(|| usage()),
        out_device_db: output.unwrap_or_else(|| usage()),
        recovery_key_file: key.unwrap_or_else(|| usage()),
        replay_history_within_retention: replay_history,
    };
    match run_repair(&config) {
        Ok(report) => println!("{}", serde_json::to_string_pretty(&report).unwrap()),
        Err(err) => {
            eprintln!("Repair failed: {err}");
            std::process::exit(1);
        }
    }
}
