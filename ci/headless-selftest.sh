#!/bin/bash
# Runs an LMTE self-test script against the real app in a private, headless
# Wayland compositor (mutter --headless with one virtual monitor, 1280x860
# logical), on a private session bus, with a private home folder. Nothing
# appears on any screen and the running desktop (Hyprland or GNOME) is not
# touched: no outputs, rules, focus or pointer changes. Not part of
# ci/run-local.sh: it needs mutter and a debug build of lmte. Use the
# self-test `png <path>` command for pictures (GTK renders the window
# offscreen at the monitor's scale); `mark` does not wait here.
#
#   ci/headless-selftest.sh SCRIPT OUTDIR [LMTE-ARGS...]
#
#   SCRIPT     self-test commands (see crates/lmte/src/selftest.rs).
#              `@FIXTURES@` is replaced by a fresh copy of spikes/fixtures
#              inside OUTDIR and `@OUT@` by OUTDIR, so saves never touch the
#              repository. OUTDIR/generated/long-line.md has one line of
#              150,000 characters.
#   OUTDIR     created; gets out.log, selftest.txt, status.txt (lmte's exit
#              status), mutter.log and opened.txt (URLs the dummy opener got).
#
# Exit status: 0 when lmte ran the whole script with no FAIL step and exited
# with 0; 1 otherwise; 2 when it could not run at all (no bus, no mutter).
#   LMTE-ARGS  passed to lmte as command-line files; `@FIXTURES@` and `@OUT@`
#              are replaced in them too.
#
# Environment: LMTE_BIN (default target/debug/lmte), TIMEOUT (seconds, 120),
# SIZE (logical monitor size, 1280x860), SCALE (1; 1.25, 1.5 and 2 work),
# RENDERER (sets GSK_RENDERER for lmte, e.g. cairo or vulkan; default unset),
# SCHEME=dark (what OUTDIR/scheme starts with),
# KEEP_ENV=1 (keep the last run's settings and session), NO_OPENER=1 (no
# application at all for http, https and mailto), LMTE_ENV (extra
# VAR=VALUE words for lmte), FAKE_PORTAL=1 (ci/fake-portal.py answers
# org.freedesktop.portal.OpenURI on the private bus and logs each call in
# OUTDIR/portal.txt; with LMTE_ENV=LMTE_TEST_PORTAL=1 a debug build sends
# links there as it does inside Flatpak; `dark` or `light` written to
# OUTDIR/scheme is the desktop's colour scheme then), FAKE_SESSION=1
# (ci/fake-session.py plays logind and the Inhibit portal on the private
# bus: commands in OUTDIR/session-commands, log in
# OUTDIR/session.log; LMTE then uses its normal application id and the state
# folder env/state/lmte, all still private). See ci/headless-lib.sh.
set -u

SCRIPT=$1
OUT=$2
shift 2
ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/ci/headless-lib.sh"
BIN=${LMTE_BIN:-$ROOT/target/debug/lmte}
TIMEOUT=${TIMEOUT:-120}
NAME=lmte-selftest-$$

hl_need || exit 2
hl_mode >/dev/null || { echo "SIZE times SCALE must be whole pixels" >&2; exit 2; }
[ -x "$BIN" ] || { echo "no lmte binary at $BIN (cargo build)" >&2; exit 2; }

mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
rm -rf "$OUT/fixtures" "$OUT/generated" "$OUT/opened.txt" "$OUT/portal.txt" "$OUT/status.txt" \
    "$OUT/scheme" "$OUT/session-commands" "$OUT/session.log"
[ -n "${SCHEME:-}" ] && echo "$SCHEME" > "$OUT/scheme"
hl_env "$OUT" || exit 2
hl_bus_conf "$OUT" || exit 2
trap hl_bus_cleanup EXIT

cp -R "$ROOT/spikes/fixtures" "$OUT/fixtures"
# Generated: a file with one 150,000-character line (over the long-line
# warning threshold of 20,000, and over the Plain-mode limit of 100,000).
mkdir -p "$OUT/generated"
python3 -I -c 'import sys; open(sys.argv[1], "w").write("# Long line\n\n" + "word " * 30000 + "\n")' \
    "$OUT/generated/long-line.md"
sed -e "s#@FIXTURES@#$OUT/fixtures#g" -e "s#@OUT@#$OUT#g" "$SCRIPT" > "$OUT/script.txt"
: > "$OUT/args.txt"
for a in "$@"; do
    a=${a//@FIXTURES@/$OUT/fixtures}
    printf '%s\0' "${a//@OUT@/$OUT}" >> "$OUT/args.txt"
done

# Everything below runs on the private session bus.
cat > "$OUT/session.sh" <<EOS
#!/bin/bash
. "$ROOT/ci/headless-lib.sh"
hl_mutter_start "$OUT" "$NAME" || exit 2
if [ -n "${FAKE_PORTAL:-}" ]; then
    python3 -I "$ROOT/ci/fake-portal.py" "$OUT/portal.txt" "$OUT/scheme" &
    portal=\$!
    for _ in \$(seq 100); do
        gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \\
            --method org.freedesktop.DBus.NameHasOwner org.freedesktop.portal.Desktop 2>/dev/null |
            grep -q true && break
        sleep 0.05
    done
fi
if [ -n "${FAKE_SESSION:-}" ]; then
    python3 -I "$ROOT/ci/fake-session.py" "$OUT/session-commands" "$OUT/session.log" \\
        "$OUT/env/state/lmte" &
    fakesession=\$!
    for _ in \$(seq 100); do
        gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \\
            --method org.freedesktop.DBus.NameHasOwner org.freedesktop.portal.Desktop 2>/dev/null |
            grep -q true && break
        sleep 0.05
    done
    export DBUS_SYSTEM_BUS_ADDRESS=\$DBUS_SESSION_BUS_ADDRESS
fi
. "$OUT/env/env.sh"
${RENDERER:+export GSK_RENDERER=$RENDERER}
mapfile -d '' args < "$OUT/args.txt"
# GTK watches the session only for the normal, single instance; its
# bus, home and state folder are the private ones here.
if [ -n "${FAKE_SESSION:-}" ]; then
    export GDK_DEBUG=portals # GTK asks the portal, as it does inside Flatpak
else
    export LMTE_TEST_INSTANCE=1
fi
WAYLAND_DISPLAY=$NAME GDK_BACKEND=wayland GTK_A11Y=none \\
    LMTE_SELFTEST="$OUT/script.txt" ${LMTE_ENV:-} timeout $TIMEOUT "$BIN" "\${args[@]}" > "$OUT/out.log" 2>&1
echo \$? > "$OUT/status.txt"
[ -n "\${portal:-}" ] && kill "\$portal" 2>/dev/null
[ -n "\${fakesession:-}" ] && kill "\$fakesession" 2>/dev/null
hl_mutter_stop
EOS
chmod +x "$OUT/session.sh"
SIZE=${SIZE:-1280x860} SCALE=${SCALE:-1} \
    dbus-run-session --config-file="$OUT/bus.conf" -- "$OUT/session.sh"

# A run that never happened (the bus or mutter did not start, lmte never
# ran) is a failure, not "failures: 0".
status=$(cat "$OUT/status.txt" 2>/dev/null)
if [ ! -f "$OUT/out.log" ] || [ -z "$status" ]; then
    echo "exit status: none: lmte did not run (see $OUT/mutter.log and the messages above)" >&2
    exit 2
fi
grep 'LMTE-SELFTEST' "$OUT/out.log" > "$OUT/selftest.txt"
echo "exit status: $status"
failures=$(grep -c ' FAIL ' "$OUT/selftest.txt")
echo "failures: $failures"
# (Release builds and other LMTE_BIN programs run no script at all.)
if grep -q 'LMTE-SELFTEST start' "$OUT/selftest.txt" && ! grep -q 'LMTE-SELFTEST done' "$OUT/selftest.txt"; then
    echo "the script did not finish (see $OUT/out.log)" >&2
    exit 1
fi
[ "$failures" = 0 ] && [ "$status" = 0 ]
