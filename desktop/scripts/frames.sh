#!/bin/sh
# Time a screen's frames headless: no window, no focus taken.
#
#   scripts/frames.sh SCREEN [REPO] [--script steps.json]
#
# Release build. Prints the slowest frame while the screen loads (before
# script-second 13) and the frames after it, where the steps belong: start
# them at t=14. With no script the screen is scrolled for three seconds.
set -e
cd "$(dirname "$0")/.."
screen=${1:?usage: scripts/frames.sh SCREEN [REPO] [--script steps.json]}
shift
repo=..
case "${1:-}" in "" | --script) ;; *) repo=$1; shift ;; esac
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
steps=$out/steps.json
if [ "${1:-}" = --script ]; then
  steps=$2
else
  python3 -c 'import json; print(json.dumps([
    {"t": 14 + i / 2, "type": "scroll", "x": 500, "y": 500, "dy": -1800, "dur": 0.4}
    for i in range(6)]))' > "$steps"
fi
cargo build -q --release --features rune/frame-profile
# The reads are waited for, and the desks and recents files are scratch.
GITTEN_HOLD_LOADING=1 GITTEN_STATS=0 GITTEN_DESKS=$out/desks.toml \
  GITTEN_PROJECTS=$out/projects \
  RUNE_FRAME_LOG=$out/frames.jsonl \
  "${CARGO_TARGET_DIR:-./target}/release/gitten-desktop" commits "$repo" \
  --screen "$screen" --script "$steps" --fps 120 --frames 2040 \
  --size 1440x900 > /dev/null 2>&1
python3 - "$out/frames.jsonl" <<'PY'
import json, sys
rows = [r for r in map(json.loads, open(sys.argv[1])) if "k" in r]
load = [r["cpu_ms"] for r in rows if r["k"] < 1560]
act = sorted(r["cpu_ms"] for r in rows if r["k"] >= 1560 and r["cpu_ms"] > 1)
print(f"load  max {max(load):.1f} ms")
if act:
    print(f"act   p50 {act[len(act) // 2]:.1f}  p95 {act[int(len(act) * .95)]:.1f}  max {act[-1]:.1f} ms")
else:
    print("act   at rest")
PY
