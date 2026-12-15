//! Synchronous AppKit queries. Activation requests have a separate handshake
//! in the injector that transfers cleanup responsibility *before* activation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Execute inline on the main thread, including during early app setup.
/// Foreground metadata lookups retain their existing wait policy. Timing out
/// a target lookup could make dictation use the global injection mode instead.
#[cfg(target_os = "macos")]
pub(crate) fn run<T: Send + 'static>(
    app: Option<&crate::input_host::MainThread>,
    timeout: Option<Duration>,
    work: impl FnOnce(objc2::MainThreadMarker) -> T + Send + 'static,
) -> Result<T, String> {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        return Ok(work(mtm));
    }
    let app = app.ok_or_else(|| "Main thread dispatcher is not initialized".to_string())?;
    dispatch_and_wait(
        |task| {
            app.run_on_main_thread(task)
                .map_err(|err| format!("Main thread dispatch failed: {err}"))
        },
        move || work(objc2::MainThreadMarker::new().expect("Host dispatched off main thread")),
        timeout,
    )
}

fn dispatch_and_wait<T: Send + 'static>(
    dispatch: impl FnOnce(Box<dyn FnOnce() + Send>) -> Result<(), String>,
    work: impl FnOnce() -> T + Send + 'static,
    timeout: Option<Duration>,
) -> Result<T, String> {
    let Some(limit) = timeout else {
        // A read without a deadline can return before the worker picks it up.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        dispatch(Box::new(move || {
            let _ = tx.send(work());
        }))?;
        return rx.recv().map_err(|err| err.to_string());
    };

    // A rendezvous keeps abandoned results on the dispatch thread. Once
    // started, a callback can finish but its result cannot reach a new query.
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    let queued = Arc::new(AtomicBool::new(true));
    let callback_queued = queued.clone();
    dispatch(Box::new(move || {
        if callback_queued.swap(false, Ordering::SeqCst) {
            let _ = tx.send(work());
        }
    }))?;
    let result = rx.recv_timeout(limit);
    queued.store(false, Ordering::SeqCst);
    result.map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_queued_focus_work_never_runs() {
        let ran = Arc::new(AtomicBool::new(false));
        let work_ran = ran.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(dispatch_and_wait(
            |task| {
                tx.send(task).unwrap();
                Ok(())
            },
            move || {
                work_ran.store(true, Ordering::SeqCst);
            },
            Some(Duration::ZERO),
        )
        .is_err());
        rx.recv().unwrap()();
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn abandoned_running_focus_work_cleans_up_on_its_dispatch_thread() {
        struct Cleanup(std::thread::ThreadId, std::sync::mpsc::Sender<()>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                assert_eq!(self.0, std::thread::current().id());
                self.1.send(()).unwrap();
            }
        }
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (cleaned_tx, cleaned_rx) = std::sync::mpsc::channel();
        let result = dispatch_and_wait(
            |task| {
                std::thread::spawn(task);
                // The work has already started before the receive timeout.
                started_rx.recv().unwrap();
                Ok(())
            },
            move || {
                let thread = std::thread::current().id();
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Cleanup(thread, cleaned_tx)
            },
            Some(Duration::ZERO),
        );
        assert!(result.is_err());
        release_tx.send(()).unwrap();
        cleaned_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn completed_focus_work_delivers_its_result() {
        for timeout in [None, Some(Duration::from_secs(1))] {
            assert_eq!(
                dispatch_and_wait(
                    |task| {
                        std::thread::spawn(task);
                        Ok(())
                    },
                    || 42,
                    timeout,
                ),
                Ok(42)
            );
        }
    }

    #[test]
    fn rejected_and_disconnected_dispatches_return_errors_without_work() {
        for timeout in [None, Some(Duration::from_secs(1))] {
            let fail = || panic!("work should not run");
            assert_eq!(
                dispatch_and_wait(|_| Err("closed".into()), fail, timeout),
                Err("closed".into())
            );
            assert!(dispatch_and_wait(|_| Ok(()), fail, timeout).is_err());
        }
    }
}
