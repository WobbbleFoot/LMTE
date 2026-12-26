#!/bin/bash
# Runs every lmte-view unit test, several at a time. GTK allows one thread per
# process, so `cargo test -p lmte-view` runs them one after the other; this
# gives each test a process of its own. It fails if a test fails or if any
# listed test did not report a result. Needs a display (ci/headless-run.sh).
#
#   ci/test-view.sh [FILTER]     FILTER: part of a test's name, as cargo test
#
# Environment:
#   LMTE_TEST_JOBS  tests at the same time (default: half the CPU threads,
#                   so tests that wait for GTK are not starved)
set -euo pipefail
cd "$(dirname "$0")/.."
JOBS=${LMTE_TEST_JOBS:-$(( ($(nproc) + 1) / 2 ))}
LOGS=$(mktemp -d "${TMPDIR:-/tmp}/lmte-view-tests.XXXXXX")
trap 'rm -rf "$LOGS"' EXIT

# Cargo prints "Executable unittests src/lib.rs (PATH)" with --no-run.
cargo test --offline --locked -p lmte-view --lib --no-run 2>&1 | tee "$LOGS/build"
bin=$(sed 's/\x1b\[[0-9;]*m//g' "$LOGS/build" | sed -n 's/^ *Executable .*(\(.*\))$/\1/p')
case $bin in /*) ;; *) bin=$PWD/$bin ;; esac
[ -x "$bin" ] || { echo "test-view: cargo named no test binary" >&2; exit 1; }

cd crates/lmte-view # where cargo runs them
"$bin" --list "$@" | sed -n 's/: test$//p' > "$LOGS/list"
total=$(wc -l < "$LOGS/list")
[ "$total" -gt 0 ] || { echo "test-view: no test matches" >&2; exit 1; }

one() {
    log=$LOGS/${2//:/_}.log
    "$1" --exact "$2" > "$log" 2>&1 || { echo "FAILED $2"; cat "$log"; exit 1; }
}
export -f one
export LOGS
status=0
xargs -a "$LOGS/list" -d '\n' -P "$JOBS" -I{} bash -c 'one "$0" "$1"' "$bin" {} || status=1
count() { cat "$LOGS"/*.log | sed -n "s/^test result: .* \([0-9]*\) $1;.*/\1/p" | awk '{ n += $1 } END { print n + 0 }'; }
passed=$(count passed) ignored=$(count ignored)
echo "lmte-view: $total tests, $passed passed, $ignored ignored ($JOBS at a time)"
[ "$status" = 0 ] && [ $((passed + ignored)) = "$total" ]
