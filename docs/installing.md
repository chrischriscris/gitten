# Installing

gitten is pre-release. Version tags publish Linux artifacts; on macOS the
install is `./export` from a checkout (see [Building](#building-from-source)).

Linux releases attach two tarballs (`x86_64`, `aarch64`), two `.deb`s
(`amd64`, `arm64`) and one `SHA256SUMS` to the GitHub Release for the tag.
Verify the download before installing:

```sh
grep 'linux-x86_64.tar.gz' SHA256SUMS | sha256sum -c -
```

## Tarball — any Linux distro

The tarball carries `gitten`, `gitten-desktop`, `gitten-tui`, the `.desktop`
launcher, hicolor icons and an installer that needs only `bash` and
coreutils. Default prefix is `~/.local`:

```sh
curl -LO https://github.com/chrischriscris/gitten/releases/download/v0.1.0/gitten-0.1.0-linux-x86_64.tar.gz
curl -LO https://github.com/chrischriscris/gitten/releases/download/v0.1.0/SHA256SUMS
grep 'linux-x86_64.tar.gz' SHA256SUMS | sha256sum -c -
tar -xzf gitten-0.1.0-linux-x86_64.tar.gz
./gitten-0.1.0-linux-x86_64/install.sh              # or --prefix /usr/local
```

The install script puts the binaries in `<prefix>/bin`, icons in
`<prefix>/share/icons/hicolor` and rewrites the launcher's `Exec=` to the
absolute binary path, so it works even when `<prefix>/bin` is not on the
desktop session's `PATH`.

## Debian / Ubuntu

```sh
sudo apt install ./gitten_0.1.0_amd64.deb
```

The `.deb` installs under `/usr` and declares the window's runtime libraries as
dependencies. On other Debian-based distributions without `apt`:

```sh
sudo dpkg -i gitten_0.1.0_amd64.deb
sudo apt-get -f install
```

## Arch Linux

There is no Arch package or AUR entry; the `.deb` is not a pacman package. Use
the tarball above. The desktop window dlopens the host's libraries, so install
the ones a desktop session may not already carry:

```sh
sudo pacman -S --needed git wayland libxkbcommon libxkbcommon-x11 libx11 libxcb vulkan-loader fontconfig
```

Vulkan drivers come from your GPU stack (`vulkan-intel`, `vulkan-radeon`,
`vulkan-nouveau`, …). With no usable driver the window falls back to CPU
rendering rather than refusing to open.

## Fedora

Use the tarball above with the Fedora package names:

```sh
sudo dnf install git libwayland-client libxkbcommon libxkbcommon-x11 libX11 libxcb vulkan-loader fontconfig
```

## Runtime requirements

The terminal client (`gitten tui`) needs `git` on `PATH` and nothing else. The
window also loads Wayland, X11, Vulkan and fontconfig at runtime and needs
glibc 2.39 or newer — Ubuntu 24.04 and newer, current Arch and current Fedora.
The full soname-to-package table and what has and has not been exercised on
Linux live in [releasing.md](releasing.md#runtime-requirements) and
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
