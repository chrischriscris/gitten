#!/usr/bin/env python3
"""GPUI baseline vs Rune desktop: time to interactive, footprint, CPU.

Same external method for both binaries (based on the original scratchpad
benchmark): spawn the window on a large history, measure time to interactive
under ``GITTEN_START_QUIT=1``, then a loaded phase (CPU to loaded, RSS,
``footprint``, thread count) and an idle phase (idle CPU %). Rounds alternate
the launch order between the two apps so a warm disk cache or a busy machine
does not systematically favour whichever ran first; the first startup round
is discarded as a warmup, as in the original.

This opens real windows. ``./dev baseline bench`` builds both binaries and
runs this script; it is never run headless.

Usage:
    ./dev baseline bench [REPO] [LIMIT]
    python3 scripts/bench-baseline.py [REPO] [LIMIT] [--rounds N]

Binary paths come from ``GITTEN_BASELINE_BIN`` / ``GITTEN_DESKTOP_BIN`` or
``--baseline-bin`` / ``--desktop-bin``; the defaults are the paths
``./dev baseline`` and a release build in ``desktop/`` produce.
"""

import argparse
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
APPS = ("baseline", "desktop")


def parse_args(argv=None):
    p = argparse.ArgumentParser(
        description=(
            "Benchmark the pinned GPUI baseline against the Rune desktop: "
            "time to interactive, CPU, RSS, footprint and threads on a large "
            "history. Opens real windows; run via `./dev baseline bench`."
        )
    )
    p.add_argument(
        "repo",
        nargs="?",
        default=os.environ.get("GITTEN_BENCH_REPO"),
        help="repository to open (default: ~/Projects/git)",
    )
    p.add_argument(
        "limit",
        nargs="?",
        type=int,
        default=int(os.environ.get("GITTEN_BENCH_LIMIT", "82000")),
        help="commit limit to load (default: 82000)",
    )
    p.add_argument(
        "--baseline-bin",
        default=os.environ.get("GITTEN_BASELINE_BIN"),
        help=(
            "path to the GPUI baseline binary (env GITTEN_BASELINE_BIN; "
            "default: <repo>/target/baseline/release/gitten-gui, the path "
            "`./dev baseline` prints)"
        ),
    )
    p.add_argument(
        "--desktop-bin",
        default=os.environ.get("GITTEN_DESKTOP_BIN"),
        help=(
            "path to the Rune desktop binary (env GITTEN_DESKTOP_BIN; "
            "default: <repo>/desktop/target/release/gitten-desktop)"
        ),
    )
    p.add_argument(
        "--rounds",
        type=int,
        default=int(os.environ.get("ROUNDS", "3")),
        help="timed rounds per app per phase (default: 3, env ROUNDS)",
    )
    p.add_argument("--load-seconds", type=float, default=10.0,
                   help="loaded phase length in seconds (default: 10)")
    p.add_argument("--idle-seconds", type=float, default=10.0,
                   help="idle phase length in seconds (default: 10)")
    p.add_argument("--timeout", type=float, default=120.0,
                   help="startup timeout in seconds (default: 120)")
    return p.parse_args(argv)


def resolve_bin(value, default, label, hint):
    path = Path(value).expanduser() if value else default
    if not path.is_file() or not os.access(path, os.X_OK):
        print(f"bench-baseline: {label} binary not found or not executable: {path}\n"
              f"  {hint}", file=sys.stderr)
        raise SystemExit(2)
    return path


def work_argv(app, baseline_bin, desktop_bin, repo, limit):
    # The two launch shapes are the whole point of the comparison: the same
    # history view, spelled the way each window spells it.
    if app == "baseline":
        return [str(baseline_bin), "commits", str(repo), str(limit)]
    return [str(desktop_bin), "commits", str(repo), str(limit), "--screen", "history"]


def spawn(argv, env_extra):
    # A benchmarked repository is not one the user opened.
    recents = os.path.join(tempfile.gettempdir(), "gitten-bench-projects")
    env = dict(os.environ, GITTEN_STATS="0", GITTEN_PROJECTS=recents, **env_extra)
    return subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, env=env)


def startup(argv, timeout):
    t0 = time.monotonic()
    p = spawn(argv, {"GITTEN_START_QUIT": "1"})
    try:
        p.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()
        return {"tti_ms": None}
    return {"tti_ms": (time.monotonic() - t0) * 1000}


def cpu_seconds(pid):
    t = subprocess.run(["ps", "-o", "time=", "-p", str(pid)],
                       capture_output=True, text=True).stdout.strip()
    if not t:
        return None
    secs = 0.0
    for part in t.replace("-", ":").split(":"):
        secs = secs * 60 + float(part)
    return secs


def footprint_mb(pid):
    s = subprocess.run(["footprint", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint:\s*([\d.]+)\s*(KB|MB|GB)", s)
    if not m:
        return None
    v = float(m.group(1))
    return v / 1024 if m.group(2) == "KB" else v * 1024 if m.group(2) == "GB" else v


def steady(argv, load_s, idle_s):
    p = spawn(argv, {})
    time.sleep(load_s)
    c1 = cpu_seconds(p.pid)
    rss = subprocess.run(["ps", "-o", "rss=", "-p", str(p.pid)],
                         capture_output=True, text=True).stdout.strip()
    thr = subprocess.run(["ps", "-M", "-p", str(p.pid)],
                         capture_output=True, text=True).stdout.count("\n") - 1
    fp = footprint_mb(p.pid)
    time.sleep(idle_s)
    c2 = cpu_seconds(p.pid)
    p.kill()
    p.wait()
    return {
        "cpu_to_loaded_s": c1,
        "idle_cpu_pct": None if c1 is None or c2 is None else (c2 - c1) / idle_s * 100,
        "rss_mb": int(rss) / 1024 if rss else None,
        "footprint_mb": fp,
        "threads": thr,
    }


def med(xs):
    xs = [x for x in xs if x is not None]
    return round(statistics.median(xs), 2) if xs else None


def fmt(v, digits=2):
    return "—" if v is None else f"{v:.{digits}f}"


def main(argv=None):
    args = parse_args(argv)
    repo = Path(args.repo).expanduser() if args.repo else Path.home() / "Projects" / "git"
    baseline_bin = resolve_bin(
        args.baseline_bin,
        REPO_ROOT / "target" / "baseline" / "release" / "gitten-gui",
        "baseline (GPUI)",
        "build it with ./dev baseline (it prints this path).",
    )
    desktop_bin = resolve_bin(
        args.desktop_bin,
        REPO_ROOT / "desktop" / "target" / "release" / "gitten-desktop",
        "desktop (Rune)",
        "build it with `cargo build --release` inside desktop/.",
    )
    bins = {"baseline": baseline_bin, "desktop": desktop_bin}
    labels = {"baseline": "baseline (GPUI)", "desktop": "desktop (Rune)"}
    work_name = f"history ({repo}, {args.limit} commits)"

    results = {app: {"startup": [], "steady": []} for app in APPS}
    # Startup gets two extra rounds: the first run of the whole benchmark
    # warms the disk cache and is discarded below, as in the original.
    for phase, rounds in (("startup", args.rounds + 2), ("steady", args.rounds)):
        for r in range(rounds):
            # Alternate launch order per round so cache/machine state does
            # not systematically favour one binary.
            order = APPS if r % 2 == 0 else APPS[::-1]
            for app in order:
                argv = work_argv(app, baseline_bin, desktop_bin, repo, args.limit)
                if phase == "startup":
                    res = startup(argv, args.timeout)
                else:
                    res = steady(argv, args.load_seconds, args.idle_seconds)
                results[app][phase].append(res)
                print(work_name, phase, app, r, res, file=sys.stderr, flush=True)
                time.sleep(1)

    sizes = {app: round(path.stat().st_size / 1e6, 1) for app, path in bins.items()}
    rows = []
    for app in APPS:
        phases = results[app]
        s = {"tti_ms": med([x["tti_ms"] for x in phases["startup"][1:]])}
        for k in ("cpu_to_loaded_s", "idle_cpu_pct", "rss_mb", "footprint_mb", "threads"):
            s[k] = med([x.get(k) for x in phases["steady"]])
        rows.append((labels[app], s, sizes[app]))

    print(f"\n{work_name}")
    print(f"  {'app':<18} {'TTI ms':>9} {'CPU loaded s':>13} {'idle CPU %':>11} "
          f"{'RSS MB':>9} {'footprint MB':>13} {'threads':>8} {'binary MB':>10}")
    for label, s, size in rows:
        print(f"  {label:<18} {fmt(s['tti_ms']):>9} {fmt(s['cpu_to_loaded_s']):>13} "
              f"{fmt(s['idle_cpu_pct']):>11} {fmt(s['rss_mb']):>9} "
              f"{fmt(s['footprint_mb']):>13} {fmt(s['threads'], 0):>8} {fmt(size, 1):>10}")
    print("\nMedians; first startup round discarded (disk-cache warmup).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
