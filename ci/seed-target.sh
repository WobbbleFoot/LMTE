#!/bin/bash
# Gives a new worktree a warm build folder: copies the compiled dependencies
# (GTK bindings and so on) of another checkout's build folder, so the first
# build here compiles only LMTE's own crates.
#
#   ci/seed-target.sh [FROM_TARGET]     (default: target/ of the main checkout)
#
# The copy goes to CARGO_TARGET_DIR, or target/ here, which must have no build
# in it yet. LMTE's own crates are never copied: cargo judges them by file
# time, so a copy could run the other checkout's code
# (ci/seed-target-test.sh proves both). Cargo builds dependencies again by
# itself when versions, features, flags or the compiler differ.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TO=${CARGO_TARGET_DIR:-$ROOT/target}
FROM=${1:-$(git -C "$ROOT" worktree list --porcelain | sed -n '1s/^worktree //p')/target}

[ -d "$FROM" ] || { echo "seed-target: no build folder at $FROM" >&2; exit 1; }
seeded=
for profile in debug release; do
    [ -d "$FROM/$profile" ] || continue
    if [ -e "$TO/$profile" ]; then
        echo "seed-target: $TO/$profile exists; left alone" >&2
        continue
    fi
    mkdir -p "$TO"
    part=$(mktemp -d "$TO/seed.XXXXXX")
    trap 'rm -rf "$part"' EXIT
    # Cargo's own locks, so no build is writing while we read. Which of them
    # exist depends on the cargo version.
    (
        for lock in "$FROM/$profile"/.cargo-*lock; do
            [ -e "$lock" ] || continue
            exec {fd}<"$lock"
            flock -s "$fd"
        done
        # posix: keeps file times to the nanosecond, which cargo compares.
        tar -C "$FROM/$profile" --format=posix --exclude='lmte*' --exclude='liblmte*' \
            --exclude=incremental --exclude='.cargo-*lock' -cf - . | tar -C "$part" -xpf -
    )
    chmod 755 "$part"
    mv -T "$part" "$TO/$profile"
    trap - EXIT
    seeded="$seeded $profile"
done
[ -n "$seeded" ] || { echo "seed-target: nothing copied" >&2; exit 1; }
echo "seed-target: copied the dependencies of$seeded from $FROM"
