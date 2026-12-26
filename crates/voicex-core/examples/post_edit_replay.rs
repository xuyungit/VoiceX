//! Paired, offline replay. All strings are fixtures. The expected edit is
//! supplied by the scenario, never inferred from the observer's answer.
use std::time::{Duration, Instant};
use voicex_core::post_edit::{
    CompositionState, OwnedSnapshot,
    observation::{EndReason, Observation, ObservationResult, SampleError},
    range::{RangeError, RangeTracker, Snapshot},
};

#[derive(serde::Deserialize)]
struct Case {
    group: String,
    name: String,
    #[serde(default)]
    prefix: String,
    original: String,
    steps: Vec<Step>,
    expected: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Read(String),
    Notify,
    Clear,
    Switch,
    Reinject,
    Composing,
    NoValue,
}
use Step::*;

fn main() {
    if std::env::args().any(|a| a == "--bench") {
        bench();
        return;
    }
    if std::env::args().any(|a| a == "--timing") {
        timing();
        return;
    }
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../../scripts/post-edit/replay.json")).unwrap();
    println!("set,scenario,reset,expected,candidate,accepted,decision,reads");
    for case in cases {
        replay(case);
    }
}

fn setup(prefix: &str, original: &str, now: Instant) -> Observation {
    let text = format!("{prefix}{original}");
    let end = text.encode_utf16().count();
    let snapshot = Snapshot {
        target: 1,
        text: &text,
        selection_utf16: Some(end..end),
    };
    Observation::new(
        1,
        RangeTracker::from_post_anchored(&snapshot, original).unwrap(),
        now,
    )
}

fn replay(
    Case {
        group,
        name,
        prefix,
        original,
        steps,
        expected,
    }: Case,
) {
    let expected = expected.as_deref();
    let baseline = [Read(original.clone()), Read(original.clone())];
    for reset in [true, false] {
        let now = Instant::now();
        let mut obs = setup(&prefix, &original, now);
        let mut end = EndReason::Timeout;
        for (i, step) in baseline.iter().chain(&steps).enumerate() {
            match step {
                Notify => obs.text_changed(),
                Clear => {
                    end = EndReason::FieldCleared;
                    break;
                }
                Switch => {
                    end = EndReason::TargetChanged;
                    break;
                }
                Reinject => {
                    end = EndReason::NextInjection;
                    break;
                }
                Composing | NoValue => obs.unresolved_input(),
                Read(s) => {
                    let text = format!("{prefix}{s}");
                    let pos = text.encode_utf16().count();
                    let snapshot = OwnedSnapshot {
                        target: 1,
                        process_id: 1,
                        text,
                        selection_utf16: Some(pos..pos),
                        read_at: now + Duration::from_millis((i + 1) as u64 * 500),
                        event_driven: true,
                        composition: CompositionState::Unknown,
                        reset_detection: reset,
                    };
                    let _ = obs.sample_read(1, &snapshot);
                }
            }
        }
        let result = if end == EndReason::Timeout {
            obs.finish(end)
        } else {
            obs.progress(end)
        };
        let (old, new, kind) = compare(&obs, &result, expected);
        println!(
            "{group},{name},{reset},{},{old},{new},{kind},{}",
            expected.is_some(),
            result.read_count
        );
    }
}

fn compare(
    obs: &Observation,
    result: &ObservationResult,
    expected: Option<&str>,
) -> (&'static str, &'static str, String) {
    let old = result
        .confirmed
        .as_ref()
        .map(|v| v.text.as_str())
        .filter(|s| *s != obs.original_text());
    let score = |v: Option<&str>| match (v, expected) {
        _ if v == expected => "correct",
        (None, _) => "miss",
        (_, None) => "false",
        _ => "wrong",
    };
    let verdict = obs.decision(result);
    (
        score(old),
        score(old.filter(|_| verdict.accepts())),
        format!("{verdict:?}"),
    )
}

// Fixed input schedules isolate the effect of missing a boundary. They
// deliberately do not model native event delivery or the host's scheduler.
fn timing() {
    println!("gap_ms,phase_ms,delivery,draft,empty_seen,candidate,accepted,decision,reads");
    for gap in [0, 50, 150, 400, 1000] {
        for phase in (0..1000).step_by(50) {
            for (delivery, extra) in [
                ("lost", vec![]),
                ("early", vec![25, gap + 25]),
                ("delayed", vec![180, gap + 180]),
                ("merged", vec![gap + 150]),
            ] {
                let mut times = vec![phase, phase + 1000, phase + 2000, phase + 3000];
                times.extend(extra);
                times.sort_unstable();
                times.dedup();
                for (draft, next) in [
                    ("similar", "请后天检查数据"),
                    ("different", "下班去哪里吃饭"),
                ] {
                    let now = Instant::now();
                    let mut obs = setup("前", "请明天检查数据", now);
                    let mut empty_seen = false;
                    for &at in &times {
                        let empty = at < gap;
                        empty_seen |= empty;
                        let text = format!("前{}", if empty { "" } else { next });
                        let pos = text.encode_utf16().count();
                        let snapshot = OwnedSnapshot {
                            target: 1,
                            process_id: 1,
                            text,
                            selection_utf16: Some(pos..pos),
                            read_at: now + Duration::from_millis(2000 + at),
                            event_driven: true,
                            composition: CompositionState::Unknown,
                            reset_detection: true,
                        };
                        let read = obs.sample_read(1, &snapshot);
                        if empty {
                            assert_eq!(read, Err(SampleError::Range(RangeError::Ambiguous)));
                        } else {
                            read.unwrap();
                        }
                    }
                    let result = obs.finish(EndReason::Timeout);
                    let (old, new, kind) = compare(&obs, &result, None);
                    println!(
                        "{gap},{phase},{delivery},{draft},{empty_seen},{old},{new},{kind},{}",
                        result.read_count
                    );
                }
            }
        }
    }
}

fn bench() {
    use std::hint::black_box;
    let long = "请检查桥梁的".repeat(64);
    let long_original = format!("{long}返力数据");
    let long_edit = format!("{long}反力数据");
    let original = "请检查桥梁的返力数据";
    let edit = "请检查桥梁的反力数据";
    for (name, original, reads) in [
        ("idle", original, vec![original; 36]),
        ("short", original, vec![edit; 3]),
        ("long", &long_original, vec![long_edit.as_str(); 3]),
        (
            "append",
            original,
            vec![edit, edit, "请检查桥梁的反力数据并回复"],
        ),
        (
            "progressive",
            "请复核支座返力数据",
            vec![
                "请检查支座返力数据",
                "请检查轴承返力数据",
                "请检查轴承受压数据",
                "请检查轴承受压数据",
            ],
        ),
    ] {
        let now = Instant::now();
        let snapshots: Vec<_> = reads
            .into_iter()
            .map(|text| {
                let caret = text.encode_utf16().count();
                Snapshot {
                    target: 1,
                    text,
                    selection_utf16: Some(caret..caret),
                }
            })
            .collect();
        let n = if name == "long" { 200 } else { 2000 };
        let mut samples = Vec::new();
        for _ in 0..9 {
            let start = Instant::now();
            for _ in 0..n {
                let mut obs = setup("", black_box(original), now);
                for (i, snapshot) in snapshots.iter().enumerate() {
                    let read = obs.sample(
                        1,
                        black_box(snapshot),
                        now + Duration::from_secs(i as u64 + 1),
                    );
                    let _ = black_box(read);
                }
                let result = obs.progress(EndReason::FieldCleared);
                black_box(obs.decision(&result));
                black_box(result);
            }
            samples.push(start.elapsed().as_nanos() / n);
        }
        samples.sort_unstable();
        println!(
            "{name},median_ns={},observer_bytes={}",
            samples[4],
            size_of::<Observation>()
        );
    }
}
