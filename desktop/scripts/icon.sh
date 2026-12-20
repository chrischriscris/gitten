#!/usr/bin/env bash
# Regenerate assets/icon/gitten.icns from the two SVG masters:
#
#   assets/icon/gitten.svg   the full-size art (T7 Orbit), for 64 px and up
#   assets/icon/small.svg    the simplified small master, for 16 and 32 px
#
#   scripts/icon.sh [OUT.icns]        (default: assets/icon/gitten.icns)
#
# Rasterising an SVG needs one of:
#   * rsvg-convert     (brew install librsvg), or
#   * node with sharp  (NODE_PATH=<dir containing node_modules> scripts/icon.sh)
#
# The repo does not depend on Node, and this script adds none: the .icns is
# committed, so regenerating it is a deliberate, occasional act on a machine
# that already has one of the two. The other macOS-only piece is iconutil.
# ImageMagick's built-in SVG renderer ignores filters and clip paths, which
# gitten.svg uses, so it is deliberately not an option here.
set -euo pipefail
cd "$(dirname "$0")/.."

out="${1:-assets/icon/gitten.icns}"
big="assets/icon/gitten.svg"
small="assets/icon/small.svg"
for f in "$big" "$small"; do
  [ -f "$f" ] || { echo "icon.sh: no such file: $f" >&2; exit 1; }
done
command -v iconutil >/dev/null 2>&1 || {
  echo "icon.sh: iconutil not found — this script builds a macOS .icns and needs macOS" >&2
  exit 1
}

# Pick a rasteriser once: rsvg-convert if present, else sharp via node.
raster=""
if command -v rsvg-convert >/dev/null 2>&1; then
  raster="rsvg"
elif command -v node >/dev/null 2>&1 && node -e "require('sharp')" >/dev/null 2>&1; then
  raster="sharp"
else
  echo "icon.sh: needs rsvg-convert (brew install librsvg) or node with sharp" >&2
  echo "         (NODE_PATH=<dir containing node_modules>), to rasterise the SVG masters" >&2
  exit 1
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
iconset="$tmp/gitten.iconset"
mkdir -p "$iconset"

render() { # render <svg> <pixels> <iconset-name>
  local src=$1 size=$2 name=$3
  if [ "$raster" = rsvg ]; then
    rsvg-convert -w "$size" -h "$size" -o "$iconset/$name" "$src"
  else
    node -e '
      const sharp = require("sharp");
      sharp(process.argv[1]).resize(Number(process.argv[2]), Number(process.argv[2]))
        .png().toFile(process.argv[3]);
    ' "$src" "$size" "$iconset/$name"
  fi
}

# 16 and 32 px come from the small master; 64 px and up from the full art.
render "$small" 16  "icon_16x16.png"
render "$small" 32  "icon_16x16@2x.png"
render "$small" 32  "icon_32x32.png"
render "$big"   64  "icon_32x32@2x.png"
render "$big"   128 "icon_128x128.png"
render "$big"   256 "icon_128x128@2x.png"
render "$big"   256 "icon_256x256.png"
render "$big"   512 "icon_256x256@2x.png"
render "$big"   512 "icon_512x512.png"
render "$big"   1024 "icon_512x512@2x.png"

iconutil -c icns -o "$out" "$iconset"
echo "icon.sh: wrote $out (from $big and $small, via $raster)" >&2
