#!/usr/bin/env bash
# Assemble the Linux release artifacts around already-built binaries:
#
#   package-linux.sh --version V --arch ARCH --desktop-bin P --tui-bin P --out DIR [--skip-deb]
#
#     gitten-V-linux-ARCH.tar.gz   bin/ (gitten dispatcher, gitten-desktop,
#                                  gitten-tui), share/ (.desktop, hicolor
#                                  icons, docs), install.sh into a --prefix
#                                  (default ~/.local)
#     gitten_V_DEBARCH.deb         the same tree under /usr, for dpkg/apt
#
# ARCH is x86_64 or aarch64 (the .deb architecture is amd64/arm64). V is the
# release version without the tag's `v` (or a dev stamp on a manual run);
# the Cargo packages are all 0.0.0 and say nothing about it.
#
# The dispatcher is the one ./export installs (scripts/gitten-dispatcher,
# its bundle placeholder emptied — there is no .app off macOS), and the
# icons are linux-icons.sh's. Nothing is built here: the workflow builds,
# this lays out. AppImage is deliberately absent: Rune dlopens the host's
# Wayland, X11, Vulkan and fontconfig libraries, and bundling those into an
# AppImage that still finds the user's GPU drivers is the fragile kind of
# robust. The .deb names them as dependencies instead; the tarball's
# install.sh prints them.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root="$here/../.."

version=""
arch=""
desktop_bin=""
tui_bin=""
out=""
skip_deb=0

while [ $# -gt 0 ]; do
  case "$1" in
    --version)     [ $# -ge 2 ] || { echo "package-linux.sh: --version needs a value" >&2; exit 2; }; version=$2; shift 2 ;;
    --version=*)   version=${1#--version=}; shift ;;
    --arch)        [ $# -ge 2 ] || { echo "package-linux.sh: --arch needs a value" >&2; exit 2; }; arch=$2; shift 2 ;;
    --arch=*)      arch=${1#--arch=}; shift ;;
    --desktop-bin) [ $# -ge 2 ] || { echo "package-linux.sh: --desktop-bin needs a value" >&2; exit 2; }; desktop_bin=$2; shift 2 ;;
    --desktop-bin=*) desktop_bin=${1#--desktop-bin=}; shift ;;
    --tui-bin)     [ $# -ge 2 ] || { echo "package-linux.sh: --tui-bin needs a value" >&2; exit 2; }; tui_bin=$2; shift 2 ;;
    --tui-bin=*)   tui_bin=${1#--tui-bin=}; shift ;;
    --out)         [ $# -ge 2 ] || { echo "package-linux.sh: --out needs a value" >&2; exit 2; }; out=$2; shift 2 ;;
    --out=*)       out=${1#--out=}; shift ;;
    --skip-deb)    skip_deb=1; shift ;;
    -h|--help)
      echo "usage: package-linux.sh --version V --arch x86_64|aarch64 --desktop-bin P --tui-bin P --out DIR [--skip-deb]" >&2
      exit 2
      ;;
    *)
      echo "package-linux.sh: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

[ -n "$version" ] && [ -n "$arch" ] && [ -n "$desktop_bin" ] && [ -n "$tui_bin" ] && [ -n "$out" ] || {
  echo "usage: package-linux.sh --version V --arch x86_64|aarch64 --desktop-bin P --tui-bin P --out DIR [--skip-deb]" >&2
  exit 2
}
case "$version" in
  *[[:space:]/*]*|"")
    echo "package-linux.sh: not a usable version: $version" >&2
    exit 2
    ;;
esac
case "$arch" in
  x86_64)  deb_arch=amd64 ;;
  aarch64) deb_arch=arm64 ;;
  *)
    echo "package-linux.sh: --arch must be x86_64 or aarch64 (got: $arch)" >&2
    exit 2
    ;;
esac
[ -x "$desktop_bin" ] || { echo "package-linux.sh: no executable gitten-desktop at $desktop_bin" >&2; exit 1; }
[ -x "$tui_bin" ] || { echo "package-linux.sh: no executable gitten-tui at $tui_bin" >&2; exit 1; }
if [ "$skip_deb" = 0 ]; then
  command -v dpkg-deb >/dev/null 2>&1 || {
    echo "package-linux.sh: dpkg-deb not found — install dpkg-dev, or pass --skip-deb for the tarball alone" >&2
    exit 1
  }
fi

mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

top="$stage/gitten-$version-linux-$arch"
mkdir -p "$top/bin" "$top/share/applications" "$top/share/doc/gitten"

install -m 755 "$desktop_bin" "$top/bin/gitten-desktop"
install -m 755 "$tui_bin" "$top/bin/gitten-tui"
# The dispatcher's __GITTEN_APP_BUNDLE__ placeholder, emptied: no bundle on
# Linux, and the sibling resolution in the template launches the binaries
# beside it either way.
sed 's|__GITTEN_APP_BUNDLE__||' "$root/scripts/gitten-dispatcher" > "$top/bin/gitten"
chmod 755 "$top/bin/gitten"

install -m 644 "$here/../assets/gitten.desktop" "$top/share/applications/dev.gitten.desktop.desktop"
"$here/linux-icons.sh" "$top/share/icons/hicolor"

for doc in LICENSE-MIT LICENSE-APACHE README.md; do
  [ -f "$root/$doc" ] && install -m 644 "$root/$doc" "$top/share/doc/gitten/$doc"
done

cat > "$top/install.sh" <<'EOF'
#!/usr/bin/env bash
# Install this gitten tarball into a prefix (default ~/.local):
#
#   ./install.sh [--prefix DIR]     (or PREFIX=DIR ./install.sh)
#
# Binaries go to PREFIX/bin, the .desktop file to
# PREFIX/share/applications (its Exec rewritten to the absolute binary, so
# the launcher works even when PREFIX/bin is not on the session PATH) and
# the icons to PREFIX/share/icons/hicolor.
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix)     [ $# -ge 2 ] || { echo "install.sh: --prefix needs a directory" >&2; exit 2; }; PREFIX=$2; shift 2 ;;
    --prefix=*)   PREFIX=${1#--prefix=}; shift ;;
    -h|--help)    echo "usage: install.sh [--prefix DIR]  (default: \$HOME/.local)" >&2; exit 2 ;;
    *)            echo "install.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$PREFIX" in
  /*) ;;
  *) echo "install.sh: --prefix must be an absolute path (got: $PREFIX)" >&2; exit 2 ;;
esac

here=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)

mkdir -p "$PREFIX/bin" "$PREFIX/share/applications" "$PREFIX/share/icons/hicolor" "$PREFIX/share/doc/gitten"
install -m 755 "$here/bin/gitten" "$here/bin/gitten-desktop" "$here/bin/gitten-tui" "$PREFIX/bin/"
cp -a "$here/share/icons/hicolor/." "$PREFIX/share/icons/hicolor/"
sed "s|^Exec=gitten-desktop|Exec=$PREFIX/bin/gitten-desktop|" \
  "$here/share/applications/dev.gitten.desktop.desktop" > "$PREFIX/share/applications/.dev.gitten.desktop.desktop.tmp"
mv "$PREFIX/share/applications/.dev.gitten.desktop.desktop.tmp" \
   "$PREFIX/share/applications/dev.gitten.desktop.desktop"
chmod 644 "$PREFIX/share/applications/dev.gitten.desktop.desktop"
if [ -d "$here/share/doc/gitten" ]; then
  cp -a "$here/share/doc/gitten/." "$PREFIX/share/doc/gitten/"
fi

# Pick the new icon and launcher up without a re-login. Best-effort: both
# tools are popular, neither is owed to anyone, and every desktop rescan
# finds the files on its own in time.
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -qt "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true

echo "gitten installed into $PREFIX/bin"
case ":$PATH:" in
  *:"$PREFIX/bin":*)
    echo "Ready to use: gitten app <repo>   ·   gitten tui diff <repo>"
    ;;
  *)
    echo "Note: $PREFIX/bin is not on your PATH. Add it with:"
    echo "  export PATH=\"$PREFIX/bin:\$PATH\""
    echo "then: gitten app <repo>   ·   gitten tui diff <repo>"
    ;;
esac
echo
echo "Runtime requirements: git on PATH, and the Wayland/X11/Vulkan/fontconfig"
echo "libraries your desktop already ships (libwayland-client0, libxkbcommon0,"
echo "libxkbcommon-x11-0, libx11-6, libxcb1, libvulkan1, libfontconfig1 on"
echo "Debian/Ubuntu; the window dlopens them, nothing is linked at build time)."
echo "With no Vulkan driver installed the window falls back to CPU rendering"
echo "rather than failing to open."
EOF
chmod 755 "$top/install.sh"

tar -czf "$out/gitten-$version-linux-$arch.tar.gz" -C "$stage" "gitten-$version-linux-$arch"
echo "package-linux.sh: wrote $out/gitten-$version-linux-$arch.tar.gz" >&2

if [ "$skip_deb" = 1 ]; then
  exit 0
fi

debroot="$stage/deb-root"
mkdir -p "$debroot/DEBIAN" "$debroot/usr"
cp -a "$top/bin" "$top/share" "$debroot/usr/"

cat > "$debroot/DEBIAN/control" <<EOF
Package: gitten
Version: $version
Section: devel
Priority: optional
Architecture: $deb_arch
Maintainer: gitten contributors
Depends: git, libc6, libgcc-s1, libwayland-client0, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcb1, libvulkan1, libfontconfig1
Description: Review, shape and undo changes — yours and your agents'
 gitten is a native desktop window (on Rune) with a terminal client and a
 JSON door for agents over the same core, built for reviewing the work
 agents hand you: diffs, branches, history and the reflog.
 .
 \`gitten app [repo]\` opens the window, \`gitten tui diff [repo]\` the
 terminal client. git must be installed; the window loads the desktop's
 Wayland/X11 and Vulkan libraries at runtime and falls back to CPU
 rendering when no Vulkan driver is present.
EOF
chmod 644 "$debroot/DEBIAN/control"

dpkg-deb --root-owner-group --build "$debroot" "$out/gitten_${version}_${deb_arch}.deb" >/dev/null
echo "package-linux.sh: wrote $out/gitten_${version}_${deb_arch}.deb" >&2
