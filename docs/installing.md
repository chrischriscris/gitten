# Installing

gitten is pre-release. Version tags publish Linux artifacts; on macOS the
install is `./export` from a checkout (see [Building from source](#building-from-source)).

Every block below is one copy-paste: select the whole block, paste it into a
terminal, and it runs end to end. For aarch64, substitute `aarch64` for
`x86_64` (tarball) or `arm64` for `amd64` (`.deb`).

## Debian / Ubuntu

```sh
cd "$(mktemp -d)"
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/gitten_0.1.0_amd64.deb
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/SHA256SUMS
grep 'amd64.deb' SHA256SUMS | sha256sum -c -
sudo apt install ./gitten_0.1.0_amd64.deb
```

Installs under `/usr`; the dependencies bring the window's runtime libraries
with them.

## Arch Linux

There is no AUR package yet. A submission-ready `PKGBUILD` lives in
[packaging/arch](../packaging/arch/README.md); until a maintainer posts it to
the AUR, build the same package straight from the checkout:

```sh
sudo pacman -S --needed base-devel git
rm -rf ~/gitten-src && git clone --depth 1 https://github.com/chrischriscris/gitten.git ~/gitten-src
cd ~/gitten-src/packaging/arch
makepkg -si
```

Once it is on the AUR this collapses to `paru -S gitten-bin`. The `.deb` is
not a pacman package — do not `pacman -U` it.

Or skip packaging and install the release tarball into `/usr/local`:

```sh
sudo pacman -S --needed git wayland libxkbcommon libxkbcommon-x11 libx11 libxcb vulkan-icd-loader fontconfig
cd "$(mktemp -d)"
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/gitten-0.1.0-linux-x86_64.tar.gz
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/SHA256SUMS
grep 'linux-x86_64.tar.gz' SHA256SUMS | sha256sum -c -
tar -xzf gitten-0.1.0-linux-x86_64.tar.gz
./gitten-0.1.0-linux-x86_64/install.sh --prefix /usr/local
```

## Fedora

```sh
sudo dnf install git libwayland-client libxkbcommon libxkbcommon-x11 libX11 libxcb vulkan-loader fontconfig
cd "$(mktemp -d)"
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/gitten-0.1.0-linux-x86_64.tar.gz
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/SHA256SUMS
grep 'linux-x86_64.tar.gz' SHA256SUMS | sha256sum -c -
tar -xzf gitten-0.1.0-linux-x86_64.tar.gz
./gitten-0.1.0-linux-x86_64/install.sh --prefix /usr/local
```

## Any distro — user install

The tarball carries `gitten`, `gitten-desktop`, `gitten-tui`, the `.desktop`
launcher, hicolor icons and an install script that needs only `bash` and
coreutils. Default prefix is `~/.local`; if `~/.local/bin` is not on your
`PATH`, add it (for example `export PATH="$HOME/.local/bin:$PATH"` in your
shell rc):

```sh
cd "$(mktemp -d)"
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/gitten-0.1.0-linux-x86_64.tar.gz
curl -LOs https://github.com/chrischriscris/gitten/releases/download/v0.1.0/SHA256SUMS
grep 'linux-x86_64.tar.gz' SHA256SUMS | sha256sum -c -
tar -xzf gitten-0.1.0-linux-x86_64.tar.gz
./gitten-0.1.0-linux-x86_64/install.sh
```

The install script puts the binaries in `<prefix>/bin`, icons in
`<prefix>/share/icons/hicolor` and rewrites the launcher's `Exec=` to the
absolute binary path, so it works even when `<prefix>/bin` is not on the
desktop session's `PATH`. It needs `git` on `PATH` plus the desktop libraries
from the Arch/Fedora lists above — on a typical desktop they are already
installed.

## Runtime requirements

The terminal client (`gitten tui`) needs `git` on `PATH` and nothing else. The
window also loads Wayland, X11, Vulkan and fontconfig at runtime and needs
glibc 2.39 or newer — Ubuntu 24.04 and newer, current Arch and current Fedora.
With no usable Vulkan driver it falls back to CPU rendering rather than
refusing to open. The full soname-to-package table and what has and has not
been exercised on Linux live in
[releasing.md](releasing.md#runtime-requirements) and
[releasing.md](releasing.md#verified-and-not).

## Building from source

macOS and Linux, source build: [rustup](https://rustup.rs), `git` on `PATH`,
then from a checkout:

```sh
./dev app                      # the window, on this repository
./export                       # install `gitten`; Gitten.app on macOS, launcher on Linux
```

Linux builds need the same runtime libraries above at run time, not at build
time. `./dev app --watch` rebuilds and relaunches on save.
