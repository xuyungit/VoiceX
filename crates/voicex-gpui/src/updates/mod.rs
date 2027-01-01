//! The UI owns the offer and generation. A worker may fetch or stage a package,
//! but only the main event loop can admit an installation and request shutdown.
mod client;
mod install;
#[cfg(target_os = "macos")]
mod macho;
mod notes;

use crate::{Bus, Event, Job, Lab, Stage, inputs, shell::Page, work_gate::WorkGate};
use chrono::{DateTime, Local, TimeDelta};
use gpui_kit::App;
use semver::Version;
use std::sync::LazyLock;
use tokio_util::sync::{CancellationToken, DropGuard};

pub const ENABLED: bool = crate::profile::OFFICIAL;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOUR: TimeDelta = TimeDelta::hours(1);
pub use install::{Prepared, cleanup};
pub static GATE: LazyLock<WorkGate> = LazyLock::new(WorkGate::default);

#[derive(Clone, PartialEq, Eq)]
struct Package {
    version: Version,
    target: String,
    url: String,
    signature: String,
}

pub struct Release {
    pub version: Version,
    pub date: Option<String>,
    pub notes: notes::Notes,
}

impl Offer {
    pub fn version(&self) -> &Version {
        &self.package.version
    }
}

pub struct Offer {
    package: Package,
    pub releases: Vec<Release>,
}

#[derive(Default)]
pub enum Report {
    #[default]
    Unknown,
    Current,
    Waiting(Version),
    Available(Offer),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Check,
    Download,
    Signature,
    Busy,
    Disk,
    Cache,
    Install,
    Changed,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading(u64, Option<u64>),
    Preparing,
}

#[derive(Default)]
pub struct State {
    pub enabled: bool,
    pub report: Report,
    pub phase: Phase,
    pub error: Option<Failure>,
    pub generation: u64,
    pub checked: Option<DateTime<Local>>,
    pub confirming: bool,
    // Keep the installable offer and its notes while a newer build is pending.
    pub pending_version: Option<Version>,
    cancel: Option<DropGuard>,
    cache: Option<install::Cache>,
}

pub enum Action {
    Open,
    Visit,
    Tick,
    Check,
    Download(u64),
    CancelDownload(u64),
    Confirm(u64, bool),
    Install(u64),
    Progress(u64, u64, Option<u64>),
    Done(u64, Box<Result<Outcome, Failure>>),
}

pub enum Outcome {
    Checked(Report),
    Changed(Report),
    Ready(install::Cache),
    Prepared(install::Prepared),
}

enum Task {
    Check,
    Download(Package),
    Install(Package, install::Cache),
}

pub struct Request {
    generation: u64,
    task: Task,
    cancel: CancellationToken,
}

impl Request {
    pub fn start(
        self,
        bus: Bus,
        db: Option<&voicex_core::storage::Database>,
        root: std::path::PathBuf,
    ) {
        let id = if matches!(self.task, Task::Install(..)) {
            None
        } else {
            let id = db.and_then(|db| db.get_or_create_updater_client_id().ok());
            if id.is_none() {
                log::warn!("Update identity unavailable, checking anonymously");
            }
            id
        };
        crate::runtime::spawn(async move {
            let generation = self.generation;
            let cancel = self.cancel.clone();
            let task = self.run(|| client::Service::official(id), &bus, root);
            if let Some(result) = cancel.run_until_cancelled(task).await {
                let _ = bus.try_send(Event::Update(Action::Done(generation, Box::new(result))));
            }
        });
    }

    async fn run(
        self,
        service: impl FnOnce() -> Result<client::Service<'static>, Failure>,
        bus: &Bus,
        root: std::path::PathBuf,
    ) -> Result<Outcome, Failure> {
        // The confirmed package is already pinned to the offer. Re-read and
        // verify it locally even when the update servers are unreachable.
        let package = match self.task {
            Task::Install(package, file) => {
                return tokio::task::spawn_blocking(move || install::prepare(&package, file))
                    .await
                    .map_err(|_| Failure::Install)?
                    .map(Outcome::Prepared);
            }
            Task::Check => return service()?.check(None).await.map(Outcome::Checked),
            Task::Download(package) => package,
        };
        let service = service()?;
        let latest = service.check(Some(&package)).await?;
        if latest.package() != Some(&package) {
            return Ok(Outcome::Changed(latest));
        }
        let result = service
            .download(&package, |done, total| {
                let _ = bus.try_send(Event::Update(Action::Progress(
                    self.generation,
                    done,
                    total,
                )));
            })
            .await;
        let result = match result {
            Ok(data) => {
                let package = package.clone();
                tokio::task::spawn_blocking(move || install::cache(&root, &package, &data))
                    .await
                    .map_err(|_| Failure::Disk)?
            }
            Err(e) => Err(e),
        };
        // A package can disappear between checking and getting it. Refresh once
        // without silently substituting another URL or retrying the download.
        if matches!(result, Err(Failure::Download | Failure::Signature))
            && let Ok(latest) = service.check(Some(&package)).await
            && latest.package() != Some(&package)
        {
            return Ok(Outcome::Changed(latest));
        }
        result.map(Outcome::Ready)
    }
}

impl Report {
    fn package(&self) -> Option<&Package> {
        match self {
            Self::Available(offer) => Some(&offer.package),
            _ => None,
        }
    }
}

impl State {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Default::default()
        }
    }
    pub fn available(&self) -> bool {
        self.report.package().is_some()
    }
    pub fn downloaded(&self) -> bool {
        self.cache.is_some()
    }

    // Use the same wall clock as "last checked", including time asleep.
    fn remaining(&self, action: &Action, now: DateTime<Local>) -> TimeDelta {
        let interval = match action {
            Action::Visit => TimeDelta::minutes(1),
            Action::Tick
                if self.pending_version.is_some() || matches!(self.report, Report::Waiting(_)) =>
            {
                HOUR
            }
            Action::Tick => TimeDelta::days(1),
            _ => return TimeDelta::zero(),
        };
        let Some(last) = self.checked.filter(|last| *last <= now) else {
            return TimeDelta::zero();
        };
        (interval - (now - last)).max(TimeDelta::zero())
    }

    fn cancel_request(&mut self) {
        // Stop the network future and invalidate any queued or blocking work.
        self.cancel = None;
        self.generation += 1;
        self.phase = Phase::Idle;
    }

    pub fn leave_about(&mut self) {
        self.confirming = false;
        if self.phase == Phase::Preparing {
            self.cancel_request();
        }
    }

    fn begin(&mut self, action: Action, auto: bool, busy: bool) -> Option<Request> {
        if matches!(action, Action::CancelDownload(n) if n == self.generation)
            && matches!(self.phase, Phase::Downloading(..))
        {
            self.cancel_request();
            return None;
        }
        if self.phase != Phase::Idle {
            return None;
        }
        let same = |n| n == self.generation;
        let (task, phase) = match action {
            Action::Confirm(n, yes) if same(n) && self.downloaded() => {
                self.confirming = yes;
                self.error = None;
                return None;
            }
            Action::Install(n) if same(n) && self.confirming => {
                self.confirming = false;
                if busy {
                    self.error = Some(Failure::Busy);
                    return None;
                }
                (
                    Task::Install(self.report.package()?.clone(), self.cache.clone()?),
                    Phase::Preparing,
                )
            }
            Action::Download(n) if same(n) && !self.downloaded() => (
                Task::Download(self.report.package()?.clone()),
                Phase::Downloading(0, None),
            ),
            Action::Check if !self.confirming => (Task::Check, Phase::Checking),
            // Returning to About must not put a network check in front of Install.
            Action::Visit if self.downloaded() => return None,
            Action::Tick | Action::Visit
                if auto && !self.confirming && self.remaining(&action, Local::now()).is_zero() =>
            {
                (Task::Check, Phase::Checking)
            }
            _ => return None,
        };
        self.phase = phase;
        self.generation += 1;
        self.error = None;
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone().drop_guard());
        Some(Request {
            generation: self.generation,
            task,
            cancel,
        })
    }

    fn accept_report(&mut self, report: Report) {
        self.checked = Some(Local::now());
        if self.downloaded()
            && let Some(cached) = self.report.package()
        {
            match report {
                Report::Waiting(version) => {
                    if version.cmp_precedence(&cached.version).is_gt() {
                        self.pending_version = Some(version);
                    }
                    return;
                }
                Report::Current => return,
                Report::Available(ref offer)
                    if offer.version().cmp_precedence(&cached.version).is_lt() =>
                {
                    return;
                }
                _ => {}
            }
        }
        if report.package() != self.report.package() {
            self.cache = None;
        }
        self.pending_version = None;
        self.report = report;
    }

    fn finish(
        &mut self,
        generation: u64,
        result: Result<Outcome, Failure>,
    ) -> Option<install::Prepared> {
        if self.generation != generation || self.phase == Phase::Idle {
            return None;
        }
        self.phase = Phase::Idle;
        self.cancel = None;
        let changed = matches!(result, Ok(Outcome::Changed(_)));
        match result {
            Ok(Outcome::Checked(report) | Outcome::Changed(report)) => {
                self.accept_report(report);
                if changed && self.available() {
                    self.error = Some(Failure::Changed);
                }
            }
            Ok(Outcome::Ready(file)) => self.cache = Some(file),
            Ok(Outcome::Prepared(ready)) => return Some(ready),
            Err(error) => {
                if matches!(error, Failure::Signature | Failure::Cache) {
                    self.cache = None;
                    if let Some(version) = self.pending_version.take() {
                        self.report = Report::Waiting(version);
                    }
                }
                log::warn!("Update failed at {error:?}");
                self.error = Some(error);
            }
        }
        None
    }
}

pub(super) fn handoff(
    gate: &WorkGate,
    busy: bool,
) -> Result<crate::work_gate::InstallPermit, Failure> {
    if busy {
        return Err(Failure::Busy);
    }
    gate.try_install().ok_or(Failure::Busy)
}

impl Lab {
    pub(crate) fn busy_for_restart(&self, cx: &App) -> bool {
        self.session.stage() != Stage::Idle
            || self.reader.is_some()
            || self.pending_recording.is_some()
            || self.shell.read(cx).update_blocked()
    }

    pub fn update_action(&mut self, action: Action, cx: &mut App) -> anyhow::Result<bool> {
        if !ENABLED || self.testing || self.jobs.is_none() {
            return Ok(false);
        }
        if matches!(action, Action::Open) {
            self.handle(Event::Show, cx)?;
            self.input_action(inputs::Action::Navigate(Page::About), cx)?;
            return Ok(false);
        }
        if matches!(action, Action::Tick) {
            // A check finishes after its tick. Wake for the remaining fraction
            // of the hour instead of rounding up to another full hour.
            let remaining = self.shell.read(cx).updates.remaining(&action, Local::now());
            let delay = if remaining.is_zero() {
                HOUR
            } else {
                remaining.min(HOUR)
            };
            self.later(
                delay.num_milliseconds().max(1) as u64,
                Event::Update(Action::Tick),
                cx,
            );
        }
        let busy = matches!(action, Action::Install(_) | Action::Done(..))
            && (self.shell.read(cx).inputs.page != Page::About || self.busy_for_restart(cx));
        let mut request = None;
        let prepared = self.shell.update(cx, |s, cx| {
            let state = &mut s.updates;
            cx.notify();
            match action {
                Action::Progress(n, done, total) => {
                    if n == state.generation && matches!(state.phase, Phase::Downloading(..)) {
                        state.phase = Phase::Downloading(done, total);
                    }
                }
                Action::Done(n, result) => return state.finish(n, *result),
                other => {
                    let auto = s
                        .inputs
                        .settings
                        .as_ref()
                        .is_some_and(|s| s.auto_check_updates);
                    request = state.begin(other, auto, busy);
                }
            }
            None
        });
        self.tray
            .update_available(self.shell.read(cx).updates.available());
        if let (Some(request), Some(jobs)) = (request, &self.jobs) {
            jobs.send(Job::Update(request))?;
        }
        if let Some(prepared) = prepared {
            // Audio work may have started during local verification or staging.
            // No UI event can slip in between this check and normal shutdown.
            let failure = match handoff(&GATE, busy) {
                Ok(permit) => {
                    self.installation = Some((permit, prepared));
                    return Ok(true);
                }
                Err(e) => e,
            };
            self.shell.update(cx, |s, cx| {
                s.updates.error = Some(failure);
                cx.notify();
            });
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_handoff_rechecks_audio_and_model_work_and_reopens_on_failure() {
        let gate = WorkGate::default();
        assert!(matches!(handoff(&gate, true), Err(Failure::Busy)));
        let download = gate.try_work().unwrap();
        assert!(matches!(handoff(&gate, false), Err(Failure::Busy)));
        drop(download);
        let permit = handoff(&gate, false).unwrap();
        assert!(gate.try_work().is_none());
        drop(permit);
        assert!(gate.try_work().is_some());
    }

    fn offer(package: Package) -> Report {
        let release = Release {
            version: package.version.clone(),
            notes: Default::default(),
            date: None,
        };
        Report::Available(Offer {
            package,
            releases: vec![release],
        })
    }

    #[test]
    fn invalid_package_is_discarded_but_installation_failure_is_retryable() {
        for failure in [Failure::Install, Failure::Signature, Failure::Cache] {
            let mut state = State {
                phase: Phase::Preparing,
                cache: Some(std::sync::Arc::new(
                    tempfile::NamedTempFile::new().unwrap().into_temp_path(),
                )),
                ..Default::default()
            };
            state.finish(state.generation, Err(failure));
            assert_eq!(state.cache.is_some(), failure == Failure::Install);
        }
    }

    fn package() -> Package {
        Package {
            version: Version::new(1, 0, 0),
            target: "darwin-aarch64".into(),
            url: "https://example.invalid/app".into(),
            signature: "sig".into(),
        }
    }

    #[test]
    fn stale_checks_never_authorize_a_different_package_or_reuse_its_cache() {
        let package = package();
        for change in [
            Package {
                version: Version::new(1, 0, 1),
                ..package.clone()
            },
            Package {
                target: "windows-x86_64".into(),
                ..package.clone()
            },
            Package {
                url: "https://example.invalid/other".into(),
                ..package.clone()
            },
            Package {
                signature: "replacement".into(),
                ..package.clone()
            },
        ] {
            let mut state = State {
                report: offer(package.clone()),
                ..Default::default()
            };
            let n = state
                .begin(Action::Download(0), true, true)
                .unwrap()
                .generation;
            state.finish(
                n,
                Ok(Outcome::Ready(std::sync::Arc::new(
                    tempfile::NamedTempFile::new().unwrap().into_temp_path(),
                ))),
            );
            assert!(state.downloaded());
            let next = state.begin(Action::Check, true, false).unwrap().generation;
            state.finish(n, Ok(Outcome::Checked(Report::Current)));
            assert!(state.phase == Phase::Checking);
            state.finish(next, Ok(Outcome::Checked(offer(change))));
            assert!(!state.downloaded() && !state.confirming);
            assert!(state.begin(Action::Download(n), true, false).is_none());
            let request = state.begin(Action::Download(next), true, false).unwrap();
            state.finish(
                request.generation,
                Ok(Outcome::Changed(offer(package.clone()))),
            );
            assert_eq!(state.error, Some(Failure::Changed));
        }
    }

    #[tokio::test]
    async fn cached_install_skips_network_and_still_rejects_tampered_bytes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"tampered").unwrap();
        let mut state = State {
            report: offer(package()),
            cache: Some(std::sync::Arc::new(file.into_temp_path())),
            ..Default::default()
        };
        let newer = Version::new(2, 0, 0);
        state.accept_report(Report::Waiting(newer.clone()));
        assert!(state.begin(Action::Visit, true, false).is_none());
        let n = state.begin(Action::Check, true, false).unwrap().generation;
        state.finish(n, Err(Failure::Check));
        assert!(state.downloaded());
        assert!(state.begin(Action::Install(n), true, false).is_none());
        state.begin(Action::Confirm(n, true), true, false);
        assert!(state.begin(Action::Install(n), true, true).is_none());
        assert_eq!(state.error, Some(Failure::Busy));
        state.begin(Action::Confirm(n, true), true, false);
        let request = state.begin(Action::Install(n), true, false).unwrap();
        let (bus, _rx) = async_channel::unbounded();
        let result = request
            .run(
                || panic!("unexpected update client"),
                &bus,
                Default::default(),
            )
            .await;
        assert!(matches!(result, Err(Failure::Signature)));
        state.finish(state.generation, result);
        assert!(!state.downloaded());
        assert!(matches!(state.report, Report::Waiting(v) if v == newer));
    }

    #[test]
    fn cached_offer_remains_installable_until_the_platform_build_arrives() {
        let old = package();
        let new = Package {
            version: Version::new(2, 0, 0),
            ..old.clone()
        };
        let file = tempfile::NamedTempFile::new().unwrap().into_temp_path();
        let path = file.to_path_buf();
        let mut state = State {
            report: offer(old.clone()),
            cache: Some(std::sync::Arc::new(file)),
            ..Default::default()
        };
        for _ in 0..2 {
            let check = state.begin(Action::Check, true, false).unwrap();
            state.finish(
                check.generation,
                Ok(Outcome::Checked(Report::Waiting(new.version.clone()))),
            );
            assert_eq!(state.pending_version.as_ref(), Some(&new.version));
            assert_eq!(state.remaining(&Action::Tick, state.checked.unwrap()), HOUR);
        }
        assert!(state.available() && path.exists());
        let n = state.generation;
        state.begin(Action::Confirm(n, true), true, false);
        let install = state.begin(Action::Install(n), true, false).unwrap();
        assert!(matches!(&install.task, Task::Install(p, _) if p == &old));
        state.leave_about();
        drop(install);

        state.checked = Some(Local::now() - HOUR);
        let check = state.begin(Action::Tick, true, false).unwrap();
        state.finish(check.generation, Ok(Outcome::Checked(offer(new.clone()))));
        assert!(state.report.package() == Some(&new));
        assert!(state.pending_version.is_none() && !state.downloaded() && !path.exists());
        assert_eq!(
            state.remaining(&Action::Tick, state.checked.unwrap()),
            TimeDelta::days(1)
        );
    }

    #[test]
    fn manual_retry_and_hourly_platform_retry_respect_background_preferences() {
        let mut state = State::default();
        assert!(state.begin(Action::Tick, false, false).is_none());
        assert!(state.begin(Action::Visit, false, false).is_none());
        let n = state.begin(Action::Check, false, false).unwrap().generation;
        state.finish(
            n,
            Ok(Outcome::Checked(Report::Waiting(Version::new(2, 0, 0)))),
        );
        let start = state.checked.unwrap() - TimeDelta::seconds(1);
        assert!(state.begin(Action::Visit, true, false).is_none());
        for hours in [1, 24] {
            let tick = start + TimeDelta::hours(hours);
            assert_eq!(state.remaining(&Action::Tick, tick), TimeDelta::seconds(1));
            let due = tick + TimeDelta::seconds(1);
            assert!(state.remaining(&Action::Tick, due).is_zero());
            state.report = Report::Current;
        }
        assert!(
            state
                .remaining(&Action::Tick, start + TimeDelta::days(3))
                .is_zero()
        );
        assert!(state.begin(Action::Check, false, false).is_some());
    }

    #[test]
    fn cancellation_interrupts_download_and_invalidates_late_results() {
        let mut state = State {
            report: offer(package()),
            ..Default::default()
        };
        let first = state.begin(Action::Download(0), true, false).unwrap();
        state.begin(Action::CancelDownload(first.generation), true, false);
        assert!(first.cancel.is_cancelled());
        let retry = state
            .begin(Action::Download(state.generation), true, false)
            .unwrap();
        state.begin(Action::CancelDownload(first.generation), true, false);
        state.finish(first.generation, Err(Failure::Download));
        assert!(matches!(state.phase, Phase::Downloading(..)));
        state.finish(
            retry.generation,
            Ok(Outcome::Ready(std::sync::Arc::new(
                tempfile::NamedTempFile::new().unwrap().into_temp_path(),
            ))),
        );
        state.begin(Action::Confirm(retry.generation, true), true, false);
        let install = state
            .begin(Action::Install(retry.generation), true, false)
            .unwrap();
        state.leave_about();
        assert!(install.cancel.is_cancelled());
        state.finish(install.generation, Err(Failure::Busy));
        assert!(state.phase == Phase::Idle && state.downloaded() && state.error.is_none());
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
#[gpui_kit::test]
async fn about_shows_skipped_releases_and_requires_install_confirmation(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::inputs::{Action as Input, Edit};
    use crate::shell::settings_tests::{click, mount};
    use gpui_kit::{AppContext, test::TestWindowExt};
    let (window, shell, rx) = mount(cx, Page::About, &Default::default());
    let version = Version::new(99, 0, 1);
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            assert!(!s.updates.enabled);
            let mut state = State::new(true);
            state.report = Report::Available(Offer {
                package: Package {
                    version: version.clone(),
                    target: String::new(),
                    url: String::new(),
                    signature: String::new(),
                },
                releases: vec![
                    Release {
                        version,
                        date: Some("2026-12-16".into()),
                        notes: "## 中文\n- **最新改进**\n## English\n- **Latest change**".into(),
                    },
                    Release {
                        version: Version::new(99, 0, 0),
                        date: None,
                        notes: "## 中文\n上次更新\n## English\nEarlier change".into(),
                    },
                ],
            });
            state.cache = Some(std::sync::Arc::new(
                tempfile::NamedTempFile::new().unwrap().into_temp_path(),
            ));
            state.accept_report(Report::Waiting(Version::new(99, 0, 2)));
            s.updates = state;
            cx.notify();
        })
    });
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        let text = gpui_kit::base::test_support::texts(w)
            .into_iter()
            .filter(|t| t.visible())
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let (latest, earlier, other) = if crate::i18n::english() {
            ("Latest change", "Earlier change", "最新改进")
        } else {
            ("最新改进", "上次更新", "Latest change")
        };
        assert!(
            text.split_once(latest)
                .is_some_and(|(_, tail)| tail.contains(earlier)),
            "{text}"
        );
        assert!(!text.contains(other), "{text}");
        assert!(
            w.find("update-confirm")
                .label()
                .unwrap()
                .ends_with("v99.0.1")
        );
        assert!(!text.contains("**") && !text.contains("##"), "{text}");
    })
    .unwrap();
    click(cx, window, "update-auto");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Input::Save(Edit::AutoCheckUpdates(false))))
    ));
    click(cx, window, "update-confirm");
    let Event::Update(action @ Action::Confirm(0, true)) = rx.try_recv().unwrap() else {
        panic!()
    };
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            assert!(s.updates.begin(action, true, false).is_none());
            cx.notify();
        })
    });
    click(cx, window, "update-restart");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Update(Action::Install(0)))
    ));
    shell.update(cx, |s, cx| {
        s.updates.confirming = false;
        s.updates.phase = Phase::Checking;
        cx.notify();
    });
    cx.update_window(window.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("update-confirm").disabled(), Some(true));
    })
    .unwrap();
    shell.update(cx, |s, cx| {
        s.updates.cache = None;
        s.updates.pending_version = None;
        s.updates.phase = Phase::Downloading(42, Some(100));
        cx.notify();
    });
    click(cx, window, "update-cancel-download");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Update(Action::CancelDownload(0)))
    ));
}
