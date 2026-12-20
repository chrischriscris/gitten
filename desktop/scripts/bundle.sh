#!/usr/bin/env bash
# Assemble a macOS .app bundle around an already-built gitten-desktop:
#
#   bundle.sh <binary> <bundle-path> <name> <bundle-id> [version]
#
#     Gitten.app/
#       Contents/
#         MacOS/gitten-desktop      the binary, copied in
#         Resources/gitten.icns     assets/icon/gitten.icns
#         Info.plist                name, bundle id, icon, version
#
# Why a bundle at all: a bare Unix binary gets the generic "exec" icon in
# the Dock, ⌘-Tab and Finder. A binary living at Contents/MacOS inside a
# .app is one of ours — macOS takes the bundle's icon and name for it, so
# `./dev app` execs the bundle's copy directly (its terminal stays
# attached: stdout, stderr and Ctrl-C are the terminal's, not Launch
# Services') and the Dock still shows T7.
#
# The binary is replaced atomically (write a sibling temp file, then mv):
# `./dev app --watch` rebuilds the bundle on every save while the previous
# instance is still running from it, and copying in place over a running
# executable is the one way to break that instance. The version defaults
# to desktop/Cargo.toml's [package] version.
set -euo pipefail

bin="${1:-}"
bundle="${2:-}"
name="${3:-}"
bundle_id="${4:-}"
version="${5:-}"
if [ -z "$bin" ] || [ -z "$bundle" ] || [ -z "$name" ] || [ -z "$bundle_id" ]; then
  echo "usage: bundle.sh <binary> <bundle-path> <name> <bundle-id> [version]" >&2
  exit 2
fi
[ "$(uname -s)" = Darwin ] || {
  echo "bundle.sh: .app bundles are macOS-only (uname: $(uname -s))" >&2
  exit 1
}
[ -x "$bin" ] || { echo "bundle.sh: no executable binary at $bin" >&2; exit 1; }

here=$(cd "$(dirname "$0")" && pwd)
icon="$here/../assets/icon/gitten.icns"
[ -f "$icon" ] || {
  echo "bundle.sh: $icon missing — run desktop/scripts/icon.sh first" >&2
  exit 1
}
exe=$(basename "$bin")
if [ -z "$version" ]; then
  version=$(awk '/^\[package\]/{pkg=1; next} /^\[/{pkg=0} pkg && /^version[[:space:]]*=/{gsub(/"/, "", $3); print $3; exit}' "$here/../Cargo.toml")
  version=${version:-0.1.0}
fi

macos_dir="$bundle/Contents/MacOS"
resources_dir="$bundle/Contents/Resources"
mkdir -p "$macos_dir" "$resources_dir"

# Atomic replace, for the reasons in the header.
tmp="$macos_dir/.$exe.tmp.$$"
cp "$bin" "$tmp"
chmod 755 "$tmp"
mv -f "$tmp" "$macos_dir/$exe"

tmp="$resources_dir/.gitten.icns.tmp.$$"
cp "$icon" "$tmp"
mv -f "$tmp" "$resources_dir/gitten.icns"

tmp="$resources_dir/.Info.plist.tmp.$$"
cat > "$tmp" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleExecutable</key>
	<string>$exe</string>
	<key>CFBundleDisplayName</key>
	<string>$name</string>
	<key>CFBundleName</key>
	<string>$name</string>
	<key>CFBundleIconFile</key>
	<string>gitten.icns</string>
	<key>CFBundleIdentifier</key>
	<string>$bundle_id</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleVersion</key>
	<string>$version</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.developer-tools</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
</dict>
</plist>
EOF
mv -f "$tmp" "$bundle/Contents/Info.plist"

# A malformed plist would fail silently in the Dock — refuse it here.
if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$bundle/Contents/Info.plist" >/dev/null
fi

# Register with Launch Services so Finder and the Dock pick the icon up
# without waiting for their own rescan. Best-effort: absence is not fatal.
lsregister="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [ -x "$lsregister" ]; then
  "$lsregister" -f "$bundle" >/dev/null 2>&1 || true
fi

printf '\033[2m── bundle: %s ──\033[0m\n' "$bundle" >&2
