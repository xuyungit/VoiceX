//! Recover short WASAPI endpoint transitions before any audio is handed to ASR.
use super::{AudioCaptureError, Command, Input, tr, trace};
use cpal::ErrorKind;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
const WINDOWS_DELAYS: &[Duration] = &[Duration::from_millis(80), Duration::from_millis(200)];
#[cfg(windows)]
pub(super) const DELAYS: &[Duration] = WINDOWS_DELAYS;
#[cfg(not(windows))]
pub(super) const DELAYS: &[Duration] = &[];

fn transient(error: &AudioCaptureError) -> bool {
    match error {
        AudioCaptureError::NoDevice | AudioCaptureError::NoDefaultInput => true,
        AudioCaptureError::Input(_, cause) => matches!(
            cause.kind(),
            ErrorKind::DeviceNotAvailable
                | ErrorKind::StreamInvalidated
                | ErrorKind::DeviceBusy
                | ErrorKind::HostUnavailable
        ),
        _ => false,
    }
}

fn failure(error: AudioCaptureError) -> anyhow::Error {
    let message = match &error {
        AudioCaptureError::NoDevice => tr("未检测到输入设备"),
        AudioCaptureError::NoDefaultInput => {
            tr("所选麦克风不可用，请连接麦克风或设置系统默认输入设备")
        }
        AudioCaptureError::Input(_, e) if e.kind() == ErrorKind::PermissionDenied => {
            tr("请在系统设置中允许麦克风访问后重新按键")
        }
        AudioCaptureError::Input(_, e) if e.kind() == ErrorKind::DeviceBusy => {
            tr("麦克风被占用，请稍后重试")
        }
        _ => tr("无法打开麦克风，请检查输入设备后重试"),
    };
    anyhow::Error::new(error).context(message.to_owned())
}

pub(super) enum Outcome<S> {
    Ready(S, u32, Receiver<Input>),
    Interrupted(Command),
}

pub(super) fn acquire<S>(
    id: u64,
    mut open: impl FnMut(Sender<Input>, u64) -> Result<(S, u32), AudioCaptureError>,
    delays: &[Duration],
    mut wait: impl FnMut(Duration) -> Option<Command>,
) -> anyhow::Result<Outcome<S>> {
    let mut attempt = 0;
    loop {
        // Even callbacks during the destruction of a failed stream stay isolated.
        let (tx, rx) = crossbeam_channel::bounded(32);
        let error = match open(tx, id) {
            Ok((stream, rate)) => {
                if attempt > 0 {
                    trace::mark(
                        id,
                        format_args!("audio_open_recovered attempt={}", attempt + 1),
                    );
                }
                return Ok(Outcome::Ready(stream, rate, rx));
            }
            Err(error) => error,
        };
        drop(rx);
        let delay = delays.get(attempt).filter(|_| transient(&error));
        attempt += 1;
        trace::mark(
            id,
            format_args!(
                "audio_open_failed attempt={attempt} retry_ms={} error={error}",
                delay.map_or(0, Duration::as_millis),
            ),
        );
        let Some(&delay) = delay else {
            return Err(failure(error));
        };
        match wait(delay) {
            None => (),
            // Finish expects a terminal result, but there is no audio to submit.
            Some(Command::Finish(_)) => return Err(failure(error)),
            Some(command) => return Ok(Outcome::Interrupted(command)),
        }
    }
}

pub(super) fn wait(commands: &Receiver<Command>, id: u64, delay: Duration) -> Option<Command> {
    let deadline = Instant::now() + delay;
    loop {
        match commands.recv_deadline(deadline) {
            Ok(command) if command.stale(id) => continue,
            Ok(command) => return Some(command),
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => return Some(Command::Quit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(kind: ErrorKind) -> AudioCaptureError {
        AudioCaptureError::Input(
            "default_input_config",
            cpal::Error::with_message(kind, "WASAPI detail"),
        )
    }

    #[test]
    fn healthy_open_never_waits_and_failed_attempts_cannot_leak_input() {
        for failures in 0..=2 {
            let mut calls = 0;
            let mut waits = Vec::new();
            let result = acquire(
                1,
                |tx, _| {
                    calls += 1;
                    if calls <= failures {
                        tx.send(Input::Fault("old callback".into())).unwrap();
                        return Err(failed(ErrorKind::DeviceNotAvailable));
                    }
                    Ok((tx, 48000))
                },
                WINDOWS_DELAYS,
                |d| {
                    waits.push(d.as_millis());
                    None
                },
            )
            .unwrap();
            let Outcome::Ready(_, 48000, rx) = result else {
                panic!()
            };
            assert_eq!(calls, failures + 1);
            assert_eq!(waits, [80, 200][..failures]);
            assert!(rx.is_empty());
        }
    }

    #[test]
    fn caps_retries_and_preserves_the_last_driver_error() {
        for (kind, expected) in [
            (ErrorKind::StreamInvalidated, 3),
            (ErrorKind::DeviceBusy, 3),
            (ErrorKind::PermissionDenied, 1),
            (ErrorKind::UnsupportedConfig, 1),
            (ErrorKind::BackendError, 1),
        ] {
            let mut calls = 0;
            let err = acquire::<()>(
                2,
                |_, _| {
                    calls += 1;
                    Err(failed(kind))
                },
                WINDOWS_DELAYS,
                |_| None,
            )
            .err()
            .unwrap();
            assert_eq!(calls, expected);
            let cause = err.downcast_ref::<AudioCaptureError>().unwrap();
            assert!(cause.to_string().contains("WASAPI detail"));
            assert!(cause.to_string().contains(&format!("{kind:?}")));
        }
    }

    #[test]
    fn retry_wait_obeys_current_session_and_preserves_the_next_start() {
        for command in [
            Command::Stop(2),
            Command::Quit,
            Command::Finish(2),
            Command::Start(3, Default::default(), None, None, None),
        ] {
            let (tx, rx) = crossbeam_channel::unbounded();
            tx.send(Command::Stop(1)).unwrap();
            let expected = std::mem::discriminant(&command);
            let finish = matches!(command, Command::Finish(_));
            tx.send(command).unwrap();
            let mut calls = 0;
            let result = acquire::<()>(
                2,
                |_, _| {
                    calls += 1;
                    Err(AudioCaptureError::NoDefaultInput)
                },
                WINDOWS_DELAYS,
                |d| wait(&rx, 2, d),
            );
            assert_eq!(calls, 1);
            if finish {
                assert!(result.is_err());
            } else {
                let Outcome::Interrupted(cmd) = result.unwrap() else {
                    panic!()
                };
                assert_eq!(std::mem::discriminant(&cmd), expected);
            }
            assert!(rx.is_empty());
        }
    }
}
