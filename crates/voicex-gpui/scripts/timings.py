"""Summarize callbacks only. All times are ms and use the nearest-rank quantile."""
from collections import defaultdict
from pathlib import Path
import argparse
import math
import re

def summary(values):
    if not values:
        return 'n/a'
    s = sorted(values)
    return '/'.join(f'{s[math.ceil(len(s)*q)-1]:.2f}' for q in (.5,.95,.99,1))

def intervals(timestamps):
    return [b-a for a,b in zip(timestamps, timestamps[1:])]

def live_timeline(r):
    def elapsed(name, origin='start'):
        if not r[name] or not r[origin]:
            return '-'
        if r[name][0][0] < r[origin][0][0]:
            return 'before-request'
        return f'{r[name][0][0]-r[origin][0][0]:.2f}'

    stats = ' '.join(r['stop'][0][1]) if r['stop'] else 'no stop stats'
    print(' ',r['start'][0][1][0], 'target',elapsed('target'),
          'ui',elapsed('ui_submit'), 'render',elapsed('render'),
          'paint',elapsed('paint'), 'pcm',elapsed('first_pcm'),
          'stop->drop',elapsed('stream_dropped','stop_request'),
          'errors',len(r['audio_error']),stats)

def native(path,limit):
    runs = defaultdict(lambda: defaultdict(list))
    for line in path.read_text(encoding="utf-8").splitlines():
        t, epoch, label = line.split('\t', 2)
        name, *args = label.split()
        runs[epoch][name].append((int(t)/1000, args))
    for style in ('Classic','Enhanced'):
        sessions = [r for r in runs.values() if r['start'] and r['start'][0][1][-1]==style]
        if not sessions:
            continue
        first, submit, gaps, pcm, stop = [], [], [], [], []
        different, active, hidden,shown = 0,0,0,0
        for r in sessions:
            start=r['start'][0][0]
            if r['ui_submit']:
                submit.append(r['ui_submit'][0][0]-start)
            if r['paint']:
                first.append(r['paint'][0][0]-start)
            if r['first_pcm']:
                pcm.append(r['first_pcm'][0][0]-start)
            if (r['first_pcm'] and not r['audio_error'] and r['stream_dropped']
                    and r['stop_request'] and r['stream_dropped'][0][0] >= r['stop_request'][0][0]):
                stop.append(r['stream_dropped'][0][0]-r['stop_request'][0][0])
            gaps.extend(intervals([t for t,_ in r['paint'] if 0<=t-start<30000]))
            different+=sum('focus_same=false' in a for _,a in r['shown'])
            active+=sum('active=true' in a for _,a in r['shown'])
            hidden+=sum('visible=false' in a for _,a in r['hidden'])
            shown+=sum('visible=true' in a for _,a in r['shown'])
        print(path.stem,style,'sessions/shown/paint/hidden',len(sessions),shown,len(first),hidden,
              'changed/active',different,active,'submit',summary(submit),'first',summary(first),
              'intervals',len(gaps),summary(gaps),'long',sum(g>limit for g in gaps),
              'pcm',summary(pcm),'stop->drop',summary(stop))
        for r in sessions:
            if r['start'][0][1][0] != 'replay':
                live_timeline(r)

def input_timeline(path):
    """Only report stage codes, elapsed times and numeric identifiers."""
    sessions = defaultdict(dict)
    for line in path.read_text(encoding="utf-8").splitlines():
        match = re.match(r"^\[[^]]+ voicex_gpui::stage\] session=(\d+) \+(\d+)us (.+)$", line)
        if match:
            epoch, stamp, event = match.groups()
        else:
            fields = line.split("\t", 2)
            if len(fields) != 3:
                continue
            stamp, epoch, event = fields
        if epoch == "0" and event.startswith("build version="):
            sessions.clear()
        if not stamp.isdigit() or not epoch.isdigit() or epoch == "0":
            continue
        key, _, code = event.partition(" ")
        if key not in {"key_up", "stop", "stop_request", "asr_result", "correction_done",
                       "correction_failed", "text_ready", "input_stage", "input_result",
                       "input_target", "input_native_start", "input_native_end"}:
            continue
        row = sessions[epoch]
        t = int(stamp) / 1000
        if key == "input_target" and (pid := re.fullmatch(r"Some\((\d+)\)", code)):
            row["pid"] = pid.group(1)
        if key == "input_result" and re.fullmatch("[a-z_]+", code):
            row["result"] = code
        if key == "input_stage" and re.fullmatch("[a-z_]+", code):
            if code.startswith("restore"):
                row["restore"] = (t, code)
            else:
                row.setdefault("stages", []).append((t, code))
        if key in ("input_native_start", "input_native_end"):
            row.setdefault("stages", []).append((t, "native" if key.endswith("start") else "cleanup"))
        row[key] = t

    def ms(a, b):
        return f"{b-a:.1f}" if a is not None and b is not None and b >= a else "-"

    for epoch, row in sessions.items():
        if not any(k in row for k in ("input_target", "input_stage", "input_result")):
            continue
        stop = next((row[k] for k in ("stop_request", "key_up", "stop") if k in row), None)
        ready = next((row[k] for k in ("text_ready", "correction_done", "correction_failed", "asr_result") if k in row), None)
        end = row.get("input_result", row.get("input_target"))
        print(f"#{epoch} pid={row.get('pid', '-')} {row.get('result', '-')} ms",
              "stop→asr=" + ms(stop, row.get("asr_result")), "asr→ready=" + ms(row.get("asr_result"), ready),
              "ready→return=" + ms(ready, end), "stop→return=" + ms(stop, end))
        stages = sorted(row.get("stages", []))
        print(" ", *(code + "=" + ms(t, until) for (t, code), (until, _) in
                     zip(stages, stages[1:] + [(end, "")])))
        if "restore" in row:
            t, code = row["restore"]
            print(" ", code, "after native=" + ms(row.get("input_native_end"), t))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path, nargs="+")
    parser.add_argument("--input", action="store_true", help="report injection stages from TSV or log")
    parser.add_argument("--hz", type=float, default=60, help="frame rate for the 1.5-frame gap threshold")
    args = parser.parse_args()
    for path in args.trace:
        if args.input:
            input_timeline(path)
        else:
            print("p50/p95/p99/max in ms")
            native(path, 1500 / args.hz)
