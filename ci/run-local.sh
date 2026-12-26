#!/bin/sh
# Local CI for LMTE: formatting, lints and tests, all offline.
#
#   ci/run-local.sh
#
# Environment:
#   CARGO_TARGET_DIR   build directory (default: target/)
#   LMTE_CI_SKIP_DATA  set to skip the .desktop / AppStream / SVG checks
#
# Network is never used: every cargo step runs with --offline --locked, and
# the AppStream check runs with --no-net. The GTK tests need a display (they
# never show a window): run this through ci/headless-run.sh, which gives them
# a private headless compositor instead of your desktop.
set -eu

cd "$(dirname "$0")/.."

step() {
    printf '\n==> %s\n' "$*"
}

step "cargo fmt --check"
cargo fmt --all -- --check

step "cargo clippy (workspace, all targets, -D warnings)"
cargo clippy --offline --locked --workspace --all-targets -- -D warnings

step "cargo test (workspace; lmte-view's unit tests follow)"
cargo test --offline --locked --workspace --exclude lmte-view
cargo test --offline --locked -p lmte-view --doc

step "lmte-view tests, several at a time"
ci/test-view.sh

if [ -z "${LMTE_CI_SKIP_DATA:-}" ]; then
    step "data files"
    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate data/io.github.wobbblefoot.LMTE.desktop
    else
        echo "desktop-file-validate not installed; skipped"
    fi
    if command -v appstreamcli >/dev/null 2>&1; then
        appstreamcli validate --no-net data/io.github.wobbblefoot.LMTE.metainfo.xml
    else
        echo "appstreamcli not installed; skipped"
    fi
    if command -v xmllint >/dev/null 2>&1; then
        xmllint --noout \
            data/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg \
            data/icons/hicolor/symbolic/apps/io.github.wobbblefoot.LMTE-symbolic.svg
    else
        echo "xmllint not installed; skipped"
    fi
    # The Flatpak's crate list is generated from Cargo.lock.
    if command -v python3 >/dev/null 2>&1; then
        python3 -I packaging/flatpak/cargo-sources.py Cargo.lock |
            cmp - packaging/flatpak/cargo-sources.json ||
            { echo "packaging/flatpak/cargo-sources.json does not match Cargo.lock; run" \
                "packaging/flatpak/cargo-sources.py Cargo.lock > packaging/flatpak/cargo-sources.json" >&2
              exit 1; }
    else
        echo "python3 not installed; cargo-sources.json not checked"
    fi
fi

step "all checks passed"
