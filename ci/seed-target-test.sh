#!/bin/bash
# Proves that worktrees with seeded build folders (ci/seed-target.sh) run
# their own code: with older file times than the seed, after a killed build
# and after a file was edited during a build. Needs no display and no network.
#
#   ci/seed-target-test.sh
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/lmte-seed-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
unset CARGO_TARGET_DIR

fail() { echo "FAIL: $*" >&2; exit 1; }
# mark TREE NAME: a constant in lmte-model, printed by a test in lmte-md.
mark() { echo "pub const WHO: &str = \"$2\";" > "$WORK/$1/crates/lmte-model/src/who.rs"; }
tree() {
    mkdir "$WORK/$1"
    (cd "$ROOT" && git ls-files -z | tar --null -T - -cf -) | tar -C "$WORK/$1" -xf -
    echo 'pub mod who;' >> "$WORK/$1/crates/lmte-model/src/lib.rs"
    echo '#[cfg(test)] #[test] fn who() { println!("who={}", lmte_model::who::WHO); }' \
        >> "$WORK/$1/crates/lmte-md/src/lib.rs"
    mark "$1" "$1"
}
run() {
    (cd "$WORK/$1" && cargo test --offline --locked -p lmte-md --lib who -- --nocapture) \
        > "$WORK/out" 2>&1 || { cat "$WORK/out" >&2; fail "cargo test in $1"; }
    sed -n 's/.*who=//p' "$WORK/out"
}
expect() {
    local got
    got=$(run "$1")
    [ "$got" = "$2" ] || fail "$3: worktree $1 ran '$got', expected '$2'"
    echo "ok: $3"
}

tree a
tree b
find "$WORK/b" -type f -exec touch -d 2020-01-01 {} +
expect a a "a, cold"

# The check has teeth: a plain copy of the whole folder runs a's code in b.
cp -a "$WORK/a/target" "$WORK/b/target"
[ "$(run b)" = a ] && echo "ok: (control) a plain copy runs the wrong code" ||
    echo "note: this cargo rebuilds even after a plain copy"
rm -rf "$WORK/b/target"

CARGO_TARGET_DIR=$WORK/b/target "$ROOT/ci/seed-target.sh" "$WORK/a/target"
expect b b "b, seeded from a, with files older than the seed"
! grep -q 'Compiling pulldown-cmark' "$WORK/out" || fail "b compiled a dependency again"
echo "ok: b compiled no dependency again"
expect a a "a, after b was built"

for n in 1 2 3; do
    mark b "killed$n"
    (cd "$WORK/b" && exec setsid cargo test --offline --locked -p lmte-md --no-run) > /dev/null 2>&1 &
    sleep "0.$((n * 2))"
    kill -9 -- "-$!" 2>/dev/null || true
    wait "$!" 2>/dev/null || true
    expect b "killed$n" "b, after a build killed at 0.$((n * 2)) s"

    mark b "before$n"
    (cd "$WORK/b" && exec cargo test --offline --locked -p lmte-md --no-run) > /dev/null 2>&1 &
    sleep "0.$((n * 2))"
    mark b "after$n"
    wait "$!"
    expect b "after$n" "b, edited 0.$((n * 2)) s into a build"
done
expect a a "a, at the end"
echo "all passed"
