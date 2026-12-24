//! Wake one serial sync cycle for committed writes, server notifications or a periodic check.
//! The host owns the database connection and chooses the transport (including proxy policy).
use super::{
    cycle::{SyncCycleSummary, SyncEngineError},
    transport::{SelfHostTransport, TransportError},
};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
    time::{Instant, sleep, sleep_until},
};

const POLL_WITHOUT_SSE: Duration = Duration::from_secs(60);
const POLL_WITH_SSE: Duration = Duration::from_secs(300);
const MAX_RETRY: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_secs(2);

enum Next {
    Start,
    AfterSuccess(Instant),
    RetryAt(Instant),
}

pub struct Schedule {
    wake: Arc<Notify>,
    subscription: JoinHandle<()>,
    live: watch::Receiver<bool>,
    next: Next,
    backoff: Duration,
}

impl Schedule {
    pub fn start(http: SelfHostTransport, token: String, wake: Arc<Notify>) -> Self {
        let (sender, live) = watch::channel(false);
        Self {
            subscription: tokio::spawn(watch(http, token, wake.clone(), sender)),
            wake,
            live,
            next: Next::Start,
            backoff: FIRST_RETRY,
        }
    }

    // Cancellation safe. Notify keeps a single permit for writes during an in-flight cycle.
    pub async fn wait(&mut self) {
        let last = match self.next {
            Next::Start => return,
            Next::RetryAt(at) => return sleep_until(at).await,
            Next::AfterSuccess(last) => last,
        };
        tokio::select! {
            _ = self.wake.notified() => {},
            _ = sleep_until(last + POLL_WITH_SSE) => {},
            // Recheck the stream after one minute. If it drops later, poll
            // immediately instead of waiting out the five-minute interval.
            _ = async {
                sleep_until(last + POLL_WITHOUT_SSE).await;
                let _ = self.live.wait_for(|live| !*live).await;
            } => {},
        }
    }

    pub fn finished(&mut self, result: &Result<SyncCycleSummary, SyncEngineError>) {
        let delay = match result {
            Ok(_) => {
                self.backoff = FIRST_RETRY;
                self.next = Next::AfterSuccess(Instant::now());
                return;
            }
            Err(SyncEngineError::Transport(TransportError::RateLimited { retry_after })) => {
                (*retry_after).max(Duration::from_secs(1))
            }
            Err(_) => {
                let delay = self.backoff;
                self.backoff = (delay * 2).min(MAX_RETRY);
                delay
            }
        };
        self.next = Next::RetryAt(Instant::now() + delay);
    }
}

impl Drop for Schedule {
    fn drop(&mut self) {
        self.subscription.abort();
    }
}

// Read complete event fields. TCP may split the word "notify" anywhere. Never parse
// or store the event data itself: the authenticated pull cursor is authoritative.
async fn watch(
    http: SelfHostTransport,
    token: String,
    wake: Arc<Notify>,
    live: watch::Sender<bool>,
) {
    let mut delay = FIRST_RETRY;
    loop {
        match http.subscribe_sse(&token).await {
            Ok(mut response) => {
                // Include changes made before the subscription was established.
                wake.notify_one();
                let mut line = Vec::new();
                while let Ok(Some(chunk)) = response.chunk().await {
                    // Headers alone cannot prove the proxy forwards SSE data.
                    if !*live.borrow() {
                        live.send_replace(true);
                    }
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
                live.send_replace(false);
            }
            Err(TransportError::DeviceRevoked(_)) => {
                wake.notify_one(); // The RPC cycle persists revocation and stops this schedule.
                return;
            }
            Err(_) => {}
        }
        sleep(delay).await;
        delay = (delay * 2).min(MAX_RETRY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule() -> (Schedule, watch::Sender<bool>) {
        let (sender, live) = watch::channel(false);
        let schedule = Schedule {
            wake: Arc::new(Notify::new()),
            subscription: tokio::spawn(std::future::pending()),
            live,
            next: Next::Start,
            backoff: FIRST_RETRY,
        };
        (schedule, sender)
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_live_subscription_extends_the_idle_interval() {
        let (mut schedule, live) = schedule();
        for (connected, seconds) in [(false, 60), (true, 300)] {
            live.send_replace(connected);
            let start = Instant::now();
            schedule.finished(&Ok(SyncCycleSummary::default()));
            schedule.wait().await;
            assert_eq!(start.elapsed(), Duration::from_secs(seconds));
        }

        let start = Instant::now();
        schedule.finished(&Ok(SyncCycleSummary::default()));
        tokio::join!(schedule.wait(), async {
            sleep(Duration::from_secs(90)).await;
            live.send_replace(false);
        });
        assert_eq!(start.elapsed(), Duration::from_secs(90));
    }

    #[tokio::test(start_paused = true)]
    async fn pending_notifications_bypass_idle_but_respect_retry_after() {
        let (mut schedule, live) = schedule();
        live.send_replace(true);
        let start = Instant::now();
        schedule.wake.notify_one();
        schedule.finished(&Ok(SyncCycleSummary::default()));
        schedule.wait().await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        let retry_after = Duration::from_secs(120);
        schedule.finished(&Err(TransportError::RateLimited { retry_after }.into()));
        schedule.wake.notify_one();
        schedule.wait().await;
        assert_eq!(start.elapsed(), retry_after);
    }
}
