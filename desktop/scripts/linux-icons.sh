#!/usr/bin/env bash
# Render the hicolor icon theme for Linux into a directory:
#
#   linux-icons.sh <hicolor-dir>
#
#     <hicolor-dir>/16x16/apps/dev.gitten.desktop.png    (small.svg)
#     <hicolor-dir>/32x32/apps/dev.gitten.desktop.png    (small.svg)
#     <hicolor-dir>/48x48/apps/dev.gitten.desktop.png    (gitten.svg)
#     <hicolor-dir>/64x64/apps/dev.gitten.desktop.png    (gitten.svg)
#     <hicolor-dir>/128x128/apps/dev.gitten.desktop.png  (gitten.svg)
#     <hicolor-dir>/256x256/apps/dev.gitten.desktop.png  (gitten.svg)
#     <hicolor-dir>/512x512/apps/dev.gitten.desktop.png  (gitten.svg)
#     <hicolor-dir>/scalable/apps/dev.gitten.desktop.svg (gitten.svg, copied)
#
# The same two masters as scripts/icon.sh, which makes the .icns from them:
# gitten.svg for 64 px and up, small.svg (no ring strokes, no halo, chunkier
# paw) for 16 and 32. Rasterising needs rsvg-convert (librsvg2-bin on
# Debian/Ubuntu, librsvg on macOS) or node with sharp — the same two options
# icon.sh accepts, and for the same reason (ImageMagick's SVG renderer drops
# the filters and clip paths the master uses). The repo depends on neither;
# the release workflow installs librsvg2-bin.
set -euo pipefail
cd "$(dirname "$0")/.."

out="${1:-}"
[ -n "$out" ] || { echo "usage: linux-icons.sh <hicolor-dir>" >&2; exit 2; }
big="assets/icon/gitten.svg"
small="assets/icon/small.svg"
for f in "$big" "$small"; do
  [ -f "$f" ] || { echo "linux-icons.sh: no such file: $f" >&2; exit 1; }
done

raster=""
if command -v rsvg-convert >/dev/null 2>&1; then
  raster="rsvg"
elif command -v node >/dev/null 2>&1 && node -e "require('sharp')" >/dev/null 2>&1; then
  raster="sharp"
else
  echo "linux-icons.sh: needs rsvg-convert (apt install librsvg2-bin, brew install librsvg)" >&2
  echo "                or node with sharp (NODE_PATH=<dir containing node_modules>)" >&2
  exit 1
fi

# The icon name the .desktop file (assets/gitten.desktop) asks for.
name="dev.gitten.desktop"

render() { # render <svg> <pixels>
  local src=$1 size=$2
  local dest="$out/${size}x${size}/apps/$name.png"
  mkdir -p "$(dirname "$dest")"
  if [ "$raster" = rsvg ]; then
    rsvg-convert -w "$size" -h "$size" -o "$dest" "$src"
  else
    node -e '
      const sharp = require("sharp");
      sharp(process.argv[1]).resize(Number(process.argv[2]), Number(process.argv[2]))
        .png().toFile(process.argv[3]);
    ' "$src" "$size" "$dest"
  fi
}

for size in 16 32; do render "$small" "$size"; done
for size in 48 64 128 256 512; do render "$big" "$size"; done

mkdir -p "$out/scalable/apps"
cp "$big" "$out/scalable/apps/$name.svg"

echo "linux-icons.sh: wrote $name icons into $out (via $raster)" >&2
