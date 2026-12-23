#!/bin/sh
# Photograph a screen headless: no window, no focus taken.
#
#   scripts/shot.sh NAME [--repo PATH] [--script steps.json] [rune flags…]
#
# Builds, then writes shots/NAME.png (the screen at 1440×900, 2x) and
# shots/NAME.json (the element tree: every keyed element's rect, fill and
# text — what to assert on). NAME is also the scene: changes, review,
# history, branches, operations; any other NAME opens on Changes.
set -e
cd "$(dirname "$0")/.."
name=$1
[ -n "$name" ] || { echo "usage: scripts/shot.sh NAME [flags…]" >&2; exit 2; }
shift
cargo build -q
mkdir -p shots
# The window opens before its slowest read; a photograph waits for all of them.
export GITTEN_HOLD_LOADING=1
# Never the real list of recent repositories: photographing one is not
# opening it.
export GITTEN_PROJECTS="${GITTEN_PROJECTS:-shots/.projects}"
case "$name" in
  changes|review|history|branches|operations) scene="--scene $name" ;;
  settings|settings-*) scene="--scene settings" ;;
  *) scene="" ;;
esac
# --repo is this script's: the window takes the repository positionally,
# the shared `commits [REPO]` shape, ahead of Rune's flags.
repo=".."
rest=""
while [ $# -gt 0 ]; do
  case "$1" in
    --repo) repo=$2; shift 2 ;;
    *) rest="$rest $(printf '%s' "$1" | sed "s/'/'\\\\''/g; s/^/'/; s/$/'/")"; shift ;;
  esac
done
eval "set -- $rest"
# Without a script the snap is the first frame, before any background read
# lands. Six script-seconds of nothing (about one real second: script time
# is not wall time) lets them, so a screen never needs to fetch
# early just to be photographed. Pass --script to drive it instead.
settle=""
case " $* " in *" --script "*) ;; *)
  echo '[{"t":6.0,"type":"mark","name":"settled"}]' > shots/.settle.json
  settle="--script shots/.settle.json" ;;
esac
# The binary cargo build just left, honouring CARGO_TARGET_DIR like
# everything else that builds here; a relative one is this directory's,
# which is where the build above ran.
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  bin="$CARGO_TARGET_DIR/debug/gitten-desktop"
else
  bin="./target/debug/gitten-desktop"
fi
"$bin" commits "$repo" $scene $settle "$@" \
  --snap "shots/$name.png" --tree "shots/$name.json" --scale 2
echo "shots/$name.png shots/$name.json"
