# Arch / AUR packaging

`PKGBUILD` here repacks the x86_64 release tarball from the `v<version>` tag
as `gitten-bin`. It is submission-ready; it is not on the AUR yet because
posting it needs a maintainer AUR account with an SSH key uploaded.

To submit (from a machine with `makepkg`, e.g. Arch):

```sh
# 1. regenerate .SRCINFO so it matches PKGBUILD exactly
makepkg --printsrcinfo > .SRCINFO

# 2. adopt this directory as its own git repo and push to the AUR
git init
git add PKGBUILD .SRCINFO gitten-bin.install
git commit -m 'initial import'
git remote add aur ssh://aur@aur.archlinux.org/gitten-bin.git
git push aur master
```

Once it is on the AUR, users install with any AUR helper:

```sh
paru -S gitten-bin   # or: yay -S gitten-bin
```

Until then, anyone on Arch can build it straight from this checkout with
`makepkg -si` — see [docs/installing.md](../../docs/installing.md).

For a new release: bump `pkgver`, set `pkgrel=1`, update the `sha256sums`
entry with the new tarball's digest from the release's `SHA256SUMS`, and
regenerate `.SRCINFO`.
