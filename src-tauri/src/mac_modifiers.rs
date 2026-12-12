//! macOS modifier evidence. Only ModifierSample::held decides whether input is
//! safe. The history is process-wide context, never a per-session key state.
use core_graphics::event::{CGEventFlags as Flags, CGKeyCode, KeyCode};
use core_graphics::event_source::CGEventSourceStateID::{
    self as State, CombinedSessionState, HIDSystemState,
};
use rdev::Key;
use std::{
    collections::VecDeque,
    fmt::Write,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceFlagsState(state_id: u32) -> u64;
    fn CGEventSourceKeyState(state_id: State, key: CGKeyCode) -> bool;
}

fn flags(state: State) -> Flags {
    Flags::from_bits_retain(unsafe { CGEventSourceFlagsState(state as u32) })
}

pub(crate) fn fn_key_down() -> bool {
    unsafe { CGEventSourceKeyState(HIDSystemState, KeyCode::FUNCTION) }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ModifierSample {
    pub flags: Flags,
    pub fn_down: bool,
}

impl ModifierSample {
    pub fn read(state: State) -> Self {
        Self {
            flags: flags(state),
            fn_down: unsafe { CGEventSourceKeyState(state, KeyCode::FUNCTION) },
        }
    }

    pub fn held(self) -> Flags {
        // Caps Lock is a toggle. Navigation keys can carry SecondaryFn with Fn up.
        let mut held = self.flags
            & (Flags::CGEventFlagCommand
                | Flags::CGEventFlagControl
                | Flags::CGEventFlagAlternate
                | Flags::CGEventFlagShift);
        held.set(Flags::CGEventFlagSecondaryFn, self.fn_down);
        held
    }
}

fn family(key: Key) -> Option<Flags> {
    Some(match key {
        Key::ShiftLeft | Key::ShiftRight => Flags::CGEventFlagShift,
        Key::ControlLeft | Key::ControlRight => Flags::CGEventFlagControl,
        Key::Alt | Key::AltGr => Flags::CGEventFlagAlternate,
        Key::MetaLeft | Key::MetaRight => Flags::CGEventFlagCommand,
        Key::Function => Flags::CGEventFlagSecondaryFn,
        _ => return None,
    })
}

// The HID callback updates only the sequence and sends the edge through the
// existing hook channel. A delayed worker cannot sample across a new press.
static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static GAPS: AtomicU64 = AtomicU64::new(0);
static HISTORY: Mutex<History> = Mutex::new(History {
    edges: VecDeque::new(),
    last_mismatch: None,
    last_block: None,
});
const MAX_EDGES: usize = 16;
const MAX_AGE: Duration = Duration::from_secs(60);

pub(crate) fn listener_gap() -> u64 {
    GAPS.fetch_add(1, Ordering::SeqCst);
    SEQUENCE.fetch_add(1, Ordering::SeqCst) + 1
}

#[derive(Clone, Copy, Debug)]
struct Probe {
    delay: Duration,
    hid: ModifierSample,
    session: ModifierSample,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edge {
    seq: u64,
    gaps: u64,
    at: Instant,
    // None denotes a bound action changing latch. Never store its main key.
    key: Option<Key>,
    down: bool,
    event: Flags,
    session: Flags,
    latch: [u8; 2],
    suspended: u32,
    swallowed: bool,
    probes: [Option<Probe>; 2],
}

impl Edge {
    pub fn capture(
        key: Option<Key>,
        down: bool,
        event: u64,
        latch: [u8; 2],
        suspended: u32,
        swallowed: bool,
    ) -> Self {
        Self {
            seq: SEQUENCE.fetch_add(1, Ordering::SeqCst) + 1,
            gaps: GAPS.load(Ordering::SeqCst),
            at: Instant::now(),
            key: key.filter(|&k| family(k).is_some()),
            down,
            event: Flags::from_bits_retain(event),
            // CombinedSessionState in the tap can still describe the preceding event.
            session: flags(CombinedSessionState),
            latch,
            suspended,
            swallowed,
            probes: [None; 2],
        }
    }

    fn released(&self) -> Option<Flags> {
        self.key.and_then(family).filter(|_| !self.down)
    }

    fn status(&self, seq: u64, gaps: u64) -> &'static str {
        let Some(bit) = self.released() else {
            return "-";
        };
        if self.event.intersects(bit) {
            return "still_set_on_event";
        }
        if self.gaps != gaps {
            return "listener_gap";
        }
        let Some(first) = self.probes[0] else {
            return if seq == self.seq {
                "pending"
            } else {
                "interrupted"
            };
        };
        if !first.hid.held().intersects(bit) {
            return if first.session.held().intersects(bit) {
                "session_only"
            } else if self.session.intersects(bit) {
                "cleared_after_tap"
            } else {
                "clear"
            };
        }
        match self.probes[1] {
            Some(last) if !last.hid.held().intersects(bit) => "cleared_later",
            Some(_) => "persistent",
            None if seq != self.seq => "interrupted",
            None => "pending",
        }
    }

    // Called on the hotkey worker. No sleep, logging or history lock on the HID tap.
    pub fn record(self) {
        HISTORY.lock().unwrap().push(self);
        let Some(bit) = self.released() else { return };
        if self.event.intersects(bit) {
            return;
        }
        tauri::async_runtime::spawn(async move {
            // A second read only for an unexpected HID bit. Times are measured
            // from the actual callback, including any worker/scheduler delay.
            for (idx, ms) in [25, 125].into_iter().enumerate() {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                if SEQUENCE.load(Ordering::SeqCst) != self.seq {
                    return;
                }
                let hid = ModifierSample::read(HIDSystemState);
                let session = ModifierSample::read(CombinedSessionState);
                let now = Instant::now();
                let probe = Probe {
                    delay: now.duration_since(self.at),
                    hid,
                    session,
                };
                let report = HISTORY.lock().unwrap().observe(
                    self.seq,
                    idx,
                    probe,
                    now,
                    SEQUENCE.load(Ordering::SeqCst),
                );
                if let Some(report) = report {
                    log::warn!("event=modifier_after_release {report}");
                }
                if !hid.held().intersects(bit) {
                    return;
                }
            }
        });
    }
}

#[derive(Default)]
struct History {
    edges: VecDeque<Edge>,
    last_mismatch: Option<Instant>,
    last_block: Option<Instant>,
}

fn due(previous: &mut Option<Instant>, now: Instant, seconds: u64) -> bool {
    if previous.is_some_and(|last| now.duration_since(last) < Duration::from_secs(seconds)) {
        return false;
    }
    *previous = Some(now);
    true
}

impl History {
    fn push(&mut self, edge: Edge) {
        if self.edges.len() == MAX_EDGES {
            self.edges.pop_front();
        }
        self.edges.push_back(edge);
    }

    fn observe(
        &mut self,
        seq: u64,
        index: usize,
        probe: Probe,
        now: Instant,
        current: u64,
    ) -> Option<String> {
        let edge = self.edges.back_mut()?;
        if edge.seq != seq || current != seq || probe.delay > MAX_AGE {
            return None;
        }
        edge.probes[index] = Some(probe);
        let gaps = edge.gaps;
        if edge.status(current, gaps) == "persistent" && due(&mut self.last_mismatch, now, 30) {
            return Some(self.summary(now, current, gaps, probe.hid.held()));
        }
        None
    }

    fn summary(&self, now: Instant, seq: u64, gaps: u64, held: Flags) -> String {
        let recent = self
            .edges
            .iter()
            .rev()
            .filter(|e| e.at <= now && now.duration_since(e.at) <= MAX_AGE);
        let release = recent
            .clone()
            .find(|e| e.released().is_some_and(|bit| held.intersects(bit)));
        let mut out = format!(
            "seq={seq} gaps={gaps} last_up={} later_edges={} recent=[",
            release.map_or_else(|| "unknown".to_string(), |e| e.seq.to_string()),
            release.is_some_and(|e| e.seq != seq)
        );
        // Include the last matching release even if other actions intervened.
        for (i, edge) in recent.enumerate() {
            if i >= 4 && release.is_none_or(|up| up.seq != edge.seq) {
                continue;
            }
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "#{} -{}ms ",
                edge.seq,
                now.duration_since(edge.at).as_millis()
            );
            match edge.key {
                Some(key) => {
                    let _ = write!(out, "{key:?}");
                }
                None => out.push_str("action"),
            }
            let _ = write!(
                out,
                " {} {} latch={:x}->{:x} suspended={} flags={:#x} tap_session={:#x}",
                if edge.down { "down" } else { "up" },
                if edge.swallowed { "swallow" } else { "pass" },
                edge.latch[0],
                edge.latch[1],
                edge.suspended,
                edge.event.bits(),
                edge.session.bits()
            );
            if edge.released().is_some() {
                let _ = write!(out, " post={}", edge.status(seq, gaps));
                for p in edge.probes.iter().flatten() {
                    let _ = write!(
                        out,
                        " +{}ms(hid={:#x},fn={},session={:#x},fn={})",
                        p.delay.as_millis(),
                        p.hid.flags.bits(),
                        p.hid.fn_down,
                        p.session.flags.bits(),
                        p.session.fn_down
                    );
                }
            }
        }
        out.push(']');
        out
    }
}

#[derive(Default)]
pub(crate) struct WaitSamples {
    first: Option<(Instant, Flags)>,
    last: ModifierSample,
    polls: u32,
    changes: u32,
}

impl WaitSamples {
    pub fn observe(&mut self, sample: ModifierSample) {
        let held = sample.held();
        if self.first.is_none() {
            self.first = Some((Instant::now(), sample.flags));
        } else if self.last.held() != held {
            self.changes += 1;
        }
        self.polls += 1;
        self.last = sample;
    }

    pub fn report(&self, stage: &str, injection_id: Option<uuid::Uuid>) {
        let now = Instant::now();
        let hid = self.last;
        let Some((start, first)) = self.first else {
            return;
        };
        // Serialize only the short snapshot. Never hold the history lock over
        // Quartz calls or the logger. These reads follow the deciding sample.
        let history = {
            let mut history = HISTORY.lock().unwrap();
            if !due(&mut history.last_block, now, 1) {
                return;
            }
            history.summary(
                now,
                SEQUENCE.load(Ordering::SeqCst),
                GAPS.load(Ordering::SeqCst),
                hid.held(),
            )
        };
        let session = ModifierSample::read(CombinedSessionState);
        let shift_keys = |state| unsafe {
            (
                CGEventSourceKeyState(state, KeyCode::SHIFT),
                CGEventSourceKeyState(state, KeyCode::RIGHT_SHIFT),
            )
        };
        let (hid_left_shift, hid_right_shift) = shift_keys(HIDSystemState);
        let (session_left_shift, session_right_shift) = shift_keys(CombinedSessionState);
        let id = injection_id.map_or_else(|| "none".to_string(), |id| id.to_string());
        log::warn!(
            "event=modifier_blocked stage={stage} injection_id={id} elapsed_ms={} polls={} changes={} first_flags={:#x} \
             hid_flags={:#010x} hid_modifiers={:?} hid_fn_down={} hid_left_shift={hid_left_shift} hid_right_shift={hid_right_shift} \
             session_flags={:#010x} session_modifiers={:?} session_fn_down={} session_left_shift={session_left_shift} session_right_shift={session_right_shift} {history}",
            now.duration_since(start).as_millis(), self.polls, self.changes, first.bits(), hid.flags.bits(), hid.held(), hid.fn_down,
            session.flags.bits(), session.held(), session.fn_down);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: Flags = Flags::CGEventFlagShift;

    fn release(seq: u64, at: Instant) -> Edge {
        Edge {
            seq,
            gaps: 0,
            at,
            key: Some(Key::ShiftRight),
            down: false,
            event: Flags::from_bits_retain(0x100),
            session: SHIFT,
            latch: [1, 0],
            suspended: 0,
            swallowed: true,
            probes: [None; 2],
        }
    }

    fn probe(ms: u64, flags: Flags) -> Probe {
        let sample = ModifierSample {
            flags,
            fn_down: false,
        };
        Probe {
            delay: Duration::from_millis(ms),
            hid: sample,
            session: sample,
        }
    }

    #[test]
    fn ordinary_release_lag_and_another_held_shift_stay_quiet() {
        let now = Instant::now();
        let mut history = History::default();
        for (seq, session, status) in [
            (1, Flags::empty(), "clear"),
            (2, SHIFT, "cleared_after_tap"),
        ] {
            history.push(Edge {
                session,
                ..release(seq, now)
            });
            assert!(history
                .observe(seq, 0, probe(26, Flags::empty()), now, seq)
                .is_none());
            assert_eq!(history.edges.back().unwrap().status(seq, 0), status);
        }
        let opposite = Edge {
            event: SHIFT,
            ..release(3, now)
        };
        assert_eq!(opposite.status(3, 0), "still_set_on_event");
    }

    #[test]
    fn re_press_and_listener_gaps_prevent_stale_attribution() {
        let now = Instant::now();
        let mut history = History::default();
        history.push(release(1, now));
        assert!(history.observe(1, 0, probe(25, SHIFT), now, 1).is_none());
        // The new press reached the tap but has not yet reached the worker.
        assert!(history.observe(1, 1, probe(151, SHIFT), now, 2).is_none());
        assert!(history
            .summary(now, 2, 0, SHIFT)
            .contains("post=interrupted"));
        assert!(history
            .summary(now, 2, 1, SHIFT)
            .contains("post=listener_gap"));
        history.push(Edge {
            down: true,
            ..release(2, now)
        });
        assert!(history
            .summary(now, 2, 0, SHIFT)
            .contains("last_up=1 later_edges=true"));
        assert!(history
            .summary(now, 2, 0, Flags::CGEventFlagControl)
            .contains("last_up=unknown"));
    }

    #[test]
    fn only_two_consistent_samples_warn_and_repeated_warnings_are_bounded() {
        let start = Instant::now();
        let mut history = History::default();
        for (seq, seconds, warn) in [(1, 0, false), (2, 1, true), (3, 2, false), (4, 31, true)] {
            let at = start + Duration::from_secs(seconds);
            history.push(release(seq, at));
            assert!(history.observe(seq, 0, probe(27, SHIFT), at, seq).is_none());
            let last = if seq == 1 { Flags::empty() } else { SHIFT };
            let report = history.observe(
                seq,
                1,
                probe(155, last),
                at + Duration::from_millis(155),
                seq,
            );
            assert_eq!(report.is_some(), warn);
            if seq == 1 {
                assert_eq!(
                    history.edges.back().unwrap().status(seq, 0),
                    "cleared_later"
                );
            }
            if let Some(report) = report {
                assert!(report.contains("ShiftRight up swallow latch=1->0"));
                assert!(report.contains("post=persistent +27ms"));
                assert!(report.contains("+155ms"));
            }
        }
    }

    #[test]
    fn old_edges_expire_and_an_action_never_records_the_chord_main_key() {
        let now = Instant::now();
        let mut history = History::default();
        history.push(release(1, now));
        for seq in 2..=40 {
            history.push(Edge {
                key: None,
                ..release(seq, now)
            });
        }
        assert_eq!(history.edges.len(), MAX_EDGES);
        assert!(history
            .summary(now, 40, 0, SHIFT)
            .contains("last_up=unknown"));
        assert!(history
            .summary(now + MAX_AGE + Duration::from_secs(1), 40, 0, SHIFT)
            .ends_with("recent=[]"));
    }

    #[test]
    fn wait_observations_follow_the_deciding_samples() {
        let mut wait = WaitSamples::default();
        for flags in [SHIFT, SHIFT, Flags::CGEventFlagControl] {
            wait.observe(ModifierSample {
                flags,
                fn_down: false,
            });
        }
        assert_eq!((wait.polls, wait.changes), (3, 1));
        assert_eq!(wait.first.unwrap().1, SHIFT);
        assert_eq!(wait.last.held(), Flags::CGEventFlagControl);
    }

    #[test]
    #[ignore = "Isolated production logger and read-only Quartz snapshot"]
    fn blocked_summary_reaches_the_diagnostic_log() {
        let directory = tempfile::tempdir().unwrap();
        crate::logging::init(directory.path()).unwrap();
        let path = directory.path().join(crate::logging::LOG_FILE_NAME);
        let mut samples = WaitSamples::default();
        let id = uuid::Uuid::new_v4();
        for _ in 0..300 {
            samples.observe(ModifierSample {
                flags: SHIFT,
                fn_down: false,
            });
        }
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("modifier_blocked"));
        for _ in 0..2 {
            samples.report("dispatch_wait", Some(id));
        }
        let output = std::fs::read_to_string(path).unwrap();
        assert_eq!(output.matches("event=modifier_blocked").count(), 1);
        assert!(output.contains(&format!("stage=dispatch_wait injection_id={id}")));
        assert!(output.contains("polls=300 changes=0 first_flags=0x20000"));
    }
}
