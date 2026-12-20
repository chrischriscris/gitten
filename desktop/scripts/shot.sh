#!/bin/sh
# Photograph a screen headless: no window, no focus taken.
#
#   scripts/shot.sh NAME [--repo PATH] [--script steps.json] [rune flags…]
#
# Builds, then writes shots/NAME.png (the screen at 1440×900, 2x) and
# shots/NAME.json (the element tree: every keyed element's rect, fill and
# text — what to assert on). NAME is also the scene: changes, review,
# history, map, operations; any other NAME opens on Changes.
set -e
cd "$(dirname "$0")/.."
name=$1
[ -n "$name" ] || { echo "usage: scripts/shot.sh NAME [flags…]" >&2; exit 2; }
shift
cargo build -q
mkdir -p shots
case "$name" in
  changes|review|history|map|operations) scene="--scene $name" ;;
  *) scene="" ;;
esac
repo=".."
case " $* " in *" --repo "*) repo="" ;; esac
./target/debug/gitten-desktop ${repo:+--repo "$repo"} $scene "$@" \
  --snap "shots/$name.png" --tree "shots/$name.json" --scale 2
echo "shots/$name.png shots/$name.json"
