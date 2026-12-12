"""Joins one load run (scripts/load/run.sh) into a single JSON report and prints a summary.

Per step: the k6 results (client-side latency, per-connection p99, first snapshot, errors,
sequence gaps, thresholds), the API's own histograms (event -> frame and engine publish ->
frame, per format and kind) and the peak memory and CPU of each container during the step.
"""

import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

UNITS = {"B": 1 / 2**20, "KiB": 1 / 1024, "MiB": 1.0, "GiB": 1024.0, "kB": 1 / 1024, "MB": 1.0,
         "GB": 1024.0}  # fmt: skip
SERVICES = {
    "odds-sim-distribution-api-1": "api",
    "odds-sim-gateway-1": "gateway",
    "odds-sim-pricing-engine-1": "engine",
    "odds-sim-redpanda-1": "redpanda",
}
TRENDS = ("event_to_client", "connection_p99", "time_to_first_snapshot")
COUNTERS = ("ws_opened", "ws_messages", "ws_errors", "sequence_gaps", "unrecovered_gaps")


def mib(text: str) -> float:
    match = re.match(r"([\d.]+)\s*([A-Za-z]+)", text.strip())
    return float(match.group(1)) * UNITS.get(match.group(2), 1.0) if match else 0.0


def resources(stats: Path, start: int, end: int) -> dict[str, dict[str, float]]:
    peaks: dict[str, dict[str, float]] = {}
    if not stats.exists():
        return peaks
    for line in stats.read_text().splitlines():
        parts = line.split(";")
        if len(parts) != 4 or not start <= int(parts[0]) <= end:
            continue
        name = SERVICES.get(parts[1], "k6")
        peak = peaks.setdefault(name, {"mem_mib": 0.0, "cpu_pct": 0.0})
        peak["mem_mib"] = round(max(peak["mem_mib"], mib(parts[2].split("/")[0])), 1)
        peak["cpu_pct"] = round(max(peak["cpu_pct"], float(parts[3].rstrip("%") or 0)), 1)
    return peaks


def trend(values: dict[str, float]) -> dict[str, float]:
    keys = {"count": "count", "med": "p50", "p(90)": "p90", "p(99)": "p99", "p(99.9)": "p999",
            "max": "max"}  # fmt: skip
    return {out: round(values[k], 3) for k, out in keys.items() if k in values}


def k6_step(path: Path) -> dict[str, Any]:
    if not path.exists():
        return {"missing": True}
    metrics = json.loads(path.read_text())["metrics"]
    out: dict[str, Any] = {}
    for name, metric in metrics.items():
        base = name.split("{")[0]
        if base in TRENDS:
            out[name] = trend(metric["values"])
        elif base in COUNTERS and name == base:
            out[name] = int(metric["values"].get("count", 0))
    out["thresholds"] = {
        f"{name} {t}": result["ok"]
        for name, metric in metrics.items()
        for t, result in metric.get("thresholds", {}).items()
    }
    return out


def git(*args: str) -> str:
    try:
        return subprocess.run(["git", *args], capture_output=True, text=True).stdout.strip()
    except OSError:
        return ""


def main() -> None:
    out, work, results = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    scenario, target, fmt, event_load, clients, profiles, hold, rate, broke = sys.argv[4:13]
    steps = []
    for spec in sys.argv[13:]:
        conns, code, start, end, matches, speed, sample_every = spec.split(":")
        api = work / f"api-{conns}.json"
        sim = work / f"simulator-{conns}.json"
        sim_text = sim.read_text().strip() if sim.exists() else ""
        steps.append({
            "connections": int(conns),
            "k6_exit": int(code),
            "duration_s": int(end) - int(start),
            "trend_sample_every": int(sample_every),
            "generator": {"matches": int(matches), "speed": int(speed),
                          "summary": json.loads(sim_text) if sim_text else None},
            "client": k6_step(results / f".k6-{conns}.json"),
            "api_latency": json.loads(api.read_text()).get("latency") if api.exists() else None,
            "resources_peak": resources(work / "stats.txt", int(start), int(end)),
        })  # fmt: skip
    live = 0
    try:
        with open(work / f"api-{steps[0]['connections']}.json") as f:
            live = json.load(f)["book"]["valid_matches"]
    except (OSError, IndexError, KeyError, ValueError):
        pass
    report = {
        "scenario": scenario,
        "commit": git("rev-parse", "--short", "HEAD"),
        "dirty": bool(git("status", "--porcelain", "--untracked-files=no")),
        "params": {
            "target": target,
            "format": fmt,
            "event_load": int(event_load),
            "clients": int(clients),
            "profiles": int(profiles),
            "hold_s": int(hold),
            "open_rate_per_s": int(rate),
        },
        "path": f"generator -> Redpanda -> engine -> Redpanda -> API -> {target} -> k6, all in "
        "the compose network (one clock)",
        "valid_books_in_api": live,
        "broke_at": int(broke) if broke else None,
        "steps": steps,
        "host": subprocess.run(["uname", "-sm"], capture_output=True, text=True).stdout.strip(),
    }
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"wrote {out}")
    for step in steps:
        c = step["client"]
        e2c = c.get("event_to_client", {})
        cp = c.get("connection_p99", {})
        ttfs = c.get("time_to_first_snapshot", {})
        print(
            f"  {step['connections']:>6} sockets  k6 exit {step['k6_exit']}  "
            f"errors {c.get('ws_errors')}  gaps {c.get('sequence_gaps')} "
            f"(unrecovered {c.get('unrecovered_gaps')})  messages {c.get('ws_messages')}"
        )
        print(
            f"         event->client p50 {e2c.get('p50')} p99 {e2c.get('p99')} "
            f"p99.9 {e2c.get('p999')} max {e2c.get('max')} ms (n={e2c.get('count')})"
        )
        for fmt_name in ("json", "binary"):
            f = c.get(f"event_to_client{{format:{fmt_name}}}")
            if f:
                print(f"           {fmt_name:<6} p50 {f.get('p50')} p99 {f.get('p99')} ms")
        print(f"         per-connection p99: p50 {cp.get('p50')} p99 {cp.get('p99')} "
              f"p99.9 {cp.get('p999')} worst {cp.get('max')} ms;  first snapshot p99 "
              f"{ttfs.get('p99')} ms")  # fmt: skip
        api = step["api_latency"] or {}
        for span in ("event_to_frame_ms", "publish_to_frame_ms", "receive_to_frame_ms"):
            for fmt_name, kinds in (api.get(span) or {}).items():
                d = kinds.get("delta")
                if d:
                    print(f"         api {span:<20} {fmt_name:<6} delta p50 {d['p50']} "
                          f"p99 {d['p99']} max {d['max']} ms (n={d['count']})")  # fmt: skip
        for stage, v in (api.get("stages_ms") or {}).items():
            print(f"         api stage {stage:<7} p50 {v['p50']} p99 {v['p99']} p99.9 {v['p999']} "
                  f"max {v['max']} ms (n={v['count']})")  # fmt: skip
        print(f"         peaks: {step['resources_peak']}")
        failed = [k for k, ok in c.get("thresholds", {}).items() if not ok]
        if failed:
            print(f"         FAILED: {', '.join(failed)}")


if __name__ == "__main__":
    main()
