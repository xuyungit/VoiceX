"""Summarize native post-edit timings without reading document content."""
import argparse
import json
import math
from pathlib import Path


def times(values):
    samples = sorted(us / 1000 for us in values)
    if not samples:
        raise ValueError("Missing timing samples")
    return dict(n=len(samples), p50_ms=samples[math.ceil(len(samples) / 2) - 1],
                p95_ms=samples[math.ceil(len(samples) * .95) - 1], max_ms=samples[-1])


def dispatch(text):
    rows = json.loads(text)
    off, on = (times(r["dispatch_us"] for r in rows if r["enabled"] is flag)
               for flag in (False, True))
    return dict(off=off, on=on, p95_increment_ms=on["p95_ms"] - off["p95_ms"])


def cpu(value):
    seconds = 0
    for field in value.split(":"):
        seconds = seconds * 60 + float(field)
    return seconds


def reader(text):
    operations, phases = {}, {}
    for line in text.splitlines():
        key, _, value = line.partition("=")
        if key == "native_read_metric":
            row = json.loads(value)
            operations.setdefault(row["operation"], []).append(row)
        elif key == "native_target_metric":
            row = json.loads(value)
            phases[row["phase"]] = row
    if not operations:
        raise ValueError("No native reader measurements")
    for name, rows in operations.items():
        counts = sorted(r["attributeQueries"] for r in rows)
        operations[name] = dict(
            **times(r["elapsedUs"] for r in rows),
            medianAttributeQueries=counts[(len(rows) - 1) // 2],
            frameworkChecks=sum(r["frameworkChecks"] for r in rows),
            capabilityChecks=sum(r["capabilityChecks"] for r in rows))
    intervals = {}
    for name, start, end in [("idle", "idle_start", "idle_end"), ("twentyReads", "idle_end", "read_end")]:
        if start in phases and end in phases:
            a, b = phases[start], phases[end]
            intervals[name] = dict(elapsedSeconds=(b["elapsedUs"] - a["elapsedUs"]) / 1e6,
                                   targetCpuSeconds=cpu(b["cpuTime"]) - cpu(a["cpuTime"]),
                                   targetRssDeltaKiB=b["rssKiB"] - a["rssKiB"])
    return dict(operations=operations, intervals=intervals, scope="Synthetic AppKit target only")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["dispatch", "reader"])
    parser.add_argument("file", type=Path)
    args = parser.parse_args()
    summarize = dispatch if args.mode == "dispatch" else reader
    print(json.dumps(summarize(args.file.read_text(encoding="utf-8")), indent=2))
