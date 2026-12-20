# Releasing

Linux releases are cut from a version tag by
`.github/workflows/release.yml`. macOS is unchanged: `./export` on a Mac
installs `Gitten.app` and the `gitten` dispatcher, and no workflow ships it.

## Cutting a release

```sh
git tag v0.1.0
git push origin v0.1.0
```

That is all of it. The `release` workflow (`.github/workflows/release.yml`)
builds both architectures, smoke-tests the packaged tarball, and creates
the GitHub Release for the tag with generated notes and every artifact
attached, plus one combined `SHA256SUMS`. Re-running a tag's workflow
re-uploads the assets with `--clobber` instead of failing on the existing
release.

The tag is the version. Every Cargo package is `0.0.0`, so `v0.1.0` ships
as version `0.1.0` in the artifact names and the `.deb`'s `Version:`; bump
the crates only when a version in the binaries themselves is wanted.

**Dry run:** run the `release` workflow by hand (`workflow_dispatch`, an
optional `version` input, default `0.0.0~dev.<sha>`). Same builds, same
packaging, artifacts on the run page, no release. The packaging half can
also be run locally around binaries you built yourself:

```sh
cargo build --release -p gitten-tui
(cd desktop && cargo build --release --no-default-features)
desktop/scripts/package-linux.sh --version 0.1.0 --arch x86_64 \
  --desktop-bin desktop/target/release/gitten-desktop \
  --tui-bin target/release/gitten-tui --out dist
```

## Artifacts

Per architecture (`x86_64` and `aarch64`, each on a pinned Ubuntu 24.04
GitHub runner — native, not cross-compiled):

| file | what it is |
|---|---|
| `gitten-<v>-linux-<arch>.tar.gz` | `bin/gitten` (the dispatcher `./export` installs, from `scripts/gitten-dispatcher`), `bin/gitten-desktop`, `bin/gitten-tui`, `share/applications/dev.gitten.desktop.desktop`, hicolor icons (16/32 px from `small.svg`, 48–512 px and scalable from `gitten.svg`, rendered by `desktop/scripts/linux-icons.sh`), docs, and an install script |
| `gitten_<v>_<amd64\|arm64>.deb` | the same tree under `/usr`, built by `desktop/scripts/package-linux.sh` with `dpkg-deb` |
| `SHA256SUMS` | SHA-256 of every tarball and `.deb` in the release (per-arch `SHA256SUMS-<arch>.txt` also ride along in the workflow artifacts) |

Install the tarball with its own script (default prefix `~/.local`):

```sh
tar -xzf gitten-0.1.0-linux-x86_64.tar.gz
./gitten-0.1.0-linux-x86_64/install.sh            # or --prefix DIR
gitten app ~/src/somerepo
```

The install script puts the binaries in `<prefix>/bin`, the icons in
`<prefix>/share/icons/hicolor`, and rewrites the `.desktop` file's `Exec=`
to the absolute binary, so the launcher works even when `<prefix>/bin` is
not on the desktop session's `PATH`. The `.deb` needs no such step
(`/usr/bin` is everyone's `PATH`) and declares its runtime libraries as
`Depends:`. Building from source instead: `./export` on Linux does the
same install from your checkout (binaries into a `PATH` directory, the
launcher and icons into `${XDG_DATA_HOME:-~/.local/share}`; it needs
`rsvg-convert` or node+sharp for the icons and skips just that step
without one).

Two deliberate absences:

- **No AppImage.** Rune dlopens the host's Wayland, X11, Vulkan and
  fontconfig libraries. An AppImage that bundles some of them fights the
  user's GPU drivers, and one that bundles none is a tarball with extra
  steps. The `.deb` names the libraries instead.
- **No `gitten` agent binary.** The Cargo package `gitten` (`cli/`,
  `inspect`/`dispatch`) compiles to a binary also called `gitten`, which
  is the dispatcher's name — `./export` has never shipped it, and the
  release follows `./export`. From a checkout it is still
  `cargo run -p gitten -- …`, as the README's agent section says.

The window is built `--no-default-features`: the shipping feature set,
without Rune's `tooling` (the `--snap`/`--tree`/`--script` headless flags
are a dev build's, `desktop/scripts/shot.sh` photographs those). `./export`
on macOS still builds the default set; that asymmetry is the Cargo
manifest's own comment ("off for a shipping build"), finally applied on
the Linux side.

## Runtime requirements

`git` on `PATH` (every read and write shells out to it, as everywhere).
Beyond that, the desktop binary links almost nothing — `ldd` shows libc,
libm and libgcc_s — and dlopens the rest at runtime. The sonames actually
referenced by the release binary, and the Debian/Ubuntu packages providing
them, are:

| soname | package |
|---|---|
| `libwayland-client.so.0` | `libwayland-client0` |
| `libxkbcommon.so.0`, `libxkbcommon-x11.so.0` | `libxkbcommon0`, `libxkbcommon-x11-0` |
| `libX11.so.6`, `libxcb.so.1` | `libx11-6`, `libxcb1` |
| `libvulkan.so.1` | `libvulkan1` (loader only; the driver is your GPU stack's) |
| `libfontconfig.so.1` | `libfontconfig1` |

On a typical desktop all of these are already installed; the `.deb` pulls
them in if not. Notes:

- **glibc floor:** the workflows pin `ubuntu-24.04`, and the aarch64
  binary's highest `GLIBC_` symbol version measures `GLIBC_2.39` — Ubuntu
  24.04 and newer (or distro equivalents), in practice.
- **No Vulkan driver** is not fatal: with no usable driver Rune falls back
  to CPU rendering rather than refusing to open the window.
- Arch equivalents: `wayland`, `libxkbcommon`, `libxkbcommon-x11`,
  `libx11`, `libxcb`, `vulkan-icd-loader`, `fontconfig`. Fedora:
  `libwayland-client`, `libxkbcommon`, `libxkbcommon-x11`, `libX11`,
  `libxcb`, `vulkan-loader`, `fontconfig`.

## Verified, and not

Verified on Linux (Ubuntu 24.04, aarch64, in Docker — the development
machine here is a Mac), 2026-12:

- `desktop/` compiles: `cargo check`, clippy (`-D warnings`,
  `--all-targets`, both the default and the `--no-default-features`
  feature sets) and its 13 unit tests. The CI canary is the `desktop` job
  in `.github/workflows/check.yml`; it found six pre-existing clippy
  lints in the window, fixed portably (`desktop: clippy-clean…`).
- Both release binaries build (`gitten-tui`, and `gitten-desktop`
  shipping-set), and the packaged tarball and `.deb` install and run:
  the install script into an empty prefix, `dpkg -i` into a clean container,
  the dispatcher's sibling resolution, `gitten tui config`, and
  `gitten-desktop --help` exiting 0 with no display.
- The window renders headless on Linux: the tooling build's `--snap` on
  the changes scene, no `DISPLAY`/`WAYLAND_DISPLAY`, Mesa lavapipe —
  a real PNG and element tree out.

Not verified — nobody has done these yet, and the docs should not pretend
otherwise:

- **x86_64.** The Docker checks ran aarch64 (the host's architecture);
  the workflow's x86_64 job is the same source on a native runner and
  has not been seen to pass yet. First tag will tell.
- **A real desktop session.** No Wayland or X11 session has had the
  window opened in it: window decoration and titlebar, the app's icon
  where the compositor looks for it, IME, clipboard integration and
  fontconfig's system-font look are Rune's to hand over and are
  unexercised here. If the launcher icon is missing on your desktop,
  the install script having run and the pngs being under
  `<prefix>/share/icons/hicolor/<size>/apps/` is where to look first.
- **GPU rendering on hardware.** lavapipe is software Vulkan; a real
  driver path is Rune's code exercised for the first time by whoever
  installs it first.

`./dev bundle` remains macOS-only on purpose (it assembles the `.app`);
its Linux counterpart is `desktop/scripts/package-linux.sh` plus
`./export`'s launcher install. Day-to-day development on Linux — running
`./dev app --watch` under a real session — is still the open half; see
`architecture.md` § "Not built yet".
