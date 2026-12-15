//! Wake one serial sync cycle for committed writes, server notifications or a periodic check.
//! The host owns the database connection and chooses the transport (including proxy policy).
use super::{
    cycle::{SyncCycleSummary, SyncEngineError},
    transport::{SelfHostTransport, TransportError},
};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::Notify,
    task::JoinHandle,
    time::{sleep, sleep_until, Instant},
};

const POLL: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_secs(2);

pub struct Schedule {
    wake: Arc<Notify>,
    subscription: JoinHandle<()>,
    next: Instant,
    retrying: bool,
    backoff: Duration,
}

impl Schedule {
    pub fn start(http: SelfHostTransport, token: String, wake: Arc<Notify>) -> Self {
        Self {
            subscription: tokio::spawn(watch(http, token, wake.clone())),
            wake,
            next: Instant::now(),
            retrying: false,
            backoff: FIRST_RETRY,
        }
    }

    // Cancellation safe. Notify keeps a single permit for writes during an in-flight cycle.
    pub async fn wait(&self) {
        tokio::select! {
            _ = sleep_until(self.next) => {},
            _ = self.wake.notified(), if !self.retrying => {},
        }
    }

    pub fn finished(&mut self, result: &Result<SyncCycleSummary, SyncEngineError>) {
        self.retrying = result.is_err();
        let delay = match result {
            Ok(_) => {
                self.backoff = FIRST_RETRY;
                POLL
            }
            Err(SyncEngineError::Transport(TransportError::RateLimited { retry_after })) => {
                (*retry_after).max(Duration::from_secs(1))
            }
            Err(_) => {
                let delay = self.backoff;
                self.backoff = (delay * 2).min(POLL);
                delay
            }
        };
        self.next = Instant::now() + delay;
    }
}

impl Drop for Schedule {
    fn drop(&mut self) {
        self.subscription.abort();
    }
}

// Read complete event fields. TCP may split the word "notify" anywhere. Never parse
// or store the event data itself: the authenticated pull cursor is authoritative.
async fn watch(http: SelfHostTransport, token: String, wake: Arc<Notify>) {
    let mut delay = FIRST_RETRY;
    loop {
        match http.subscribe_sse(&token).await {
            Ok(mut response) => {
                // Include changes made before the subscription was established.
                wake.notify_one();
                let mut line = Vec::new();
                while let Ok(Some(chunk)) = response.chunk().await {
                    delay = FIRST_RETRY;
                    for byte in chunk {
                        if byte == b'\n' {
                            if line
                                .strip_prefix(b"event:")
                                .is_some_and(|v| v.trim_ascii() == b"notify")
                            {
                                wake.notify_one();
                            }
                            line.clear();
                        } else if line.len() < 64 {
                            line.push(byte);
                        }
                    }
                }
            }
            Err(TransportError::DeviceRevoked(_)) => {
                wake.notify_one(); // The RPC cycle persists revocation and stops this schedule.
                return;
            }
            Err(_) => {}
        }
        sleep(delay).await;
        delay = (delay * 2).min(POLL);
    }
}
