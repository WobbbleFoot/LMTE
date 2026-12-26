# Installing LMTE from source (no Makefile)

The README's "Installing" section also covers the Arch Linux package and the
Flatpak ([packaging/](../packaging/)). Paths follow the standard layout:
`bin/lmte`, `share/applications/`, `share/metainfo/`, `share/icons/hicolor/`,
`share/lmte/fonts/`.

## Build

```sh
cargo build --release --locked
```

Needs Rust 1.92 or newer and the GTK 4.18, GtkSourceView 5.16 and Pango 1.56
development files (or newer).

## Install for one user (`~/.local`)

```sh
PREFIX="$HOME/.local"
install -Dm755 target/release/lmte "$PREFIX/bin/lmte"
install -Dm644 data/io.github.wobbblefoot.LMTE.desktop \
    "$PREFIX/share/applications/io.github.wobbblefoot.LMTE.desktop"
install -Dm644 data/io.github.wobbblefoot.LMTE.metainfo.xml \
    "$PREFIX/share/metainfo/io.github.wobbblefoot.LMTE.metainfo.xml"
install -Dm644 data/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg \
    "$PREFIX/share/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg"
install -Dm644 data/icons/hicolor/symbolic/apps/io.github.wobbblefoot.LMTE-symbolic.svg \
    "$PREFIX/share/icons/hicolor/symbolic/apps/io.github.wobbblefoot.LMTE-symbolic.svg"
install -Dm644 -t "$PREFIX/share/lmte/fonts" data/fonts/*
update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
gtk-update-icon-cache -qtf "$PREFIX/share/icons/hicolor" 2>/dev/null || true
```

`~/.local/bin` must be on `PATH` for the desktop file's `Exec=lmte %F`.

For a system-wide install use `PREFIX=/usr/local` with `sudo`. The PKGBUILD and
the Flatpak manifest in `packaging/` do the same steps with their own prefix.
LMTE looks for bundled fonts in `<prefix>/share/lmte/fonts`, found from the
binary's location (`<prefix>/bin/lmte`), and in `data/fonts` of the source tree
for development builds; without them it uses the system fonts.

## Uninstall

```sh
PREFIX="$HOME/.local"
rm -f "$PREFIX/bin/lmte" \
    "$PREFIX/share/applications/io.github.wobbblefoot.LMTE.desktop" \
    "$PREFIX/share/metainfo/io.github.wobbblefoot.LMTE.metainfo.xml" \
    "$PREFIX/share/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg" \
    "$PREFIX/share/icons/hicolor/symbolic/apps/io.github.wobbblefoot.LMTE-symbolic.svg"
rm -rf "$PREFIX/share/lmte"
```

Settings live in `~/.config/lmte/settings.ini`; open tabs and unsaved drafts in
`~/.local/state/lmte/` (mode 0700, files 0600).

## Running a separate test instance

`LMTE_TEST_INSTANCE=1 lmte` runs an instance with the application id
`io.github.wobbblefoot.LMTE.Test` that never attaches to (or receives files
from) a running LMTE. Point `XDG_CONFIG_HOME` and `XDG_STATE_HOME` at a
temporary folder to keep its settings and session apart too.
