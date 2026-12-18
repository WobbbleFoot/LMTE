#!/bin/bash
# Runs an LMTE self-test script against the real app on Hyprland, on a
# headless output, without touching the windows, workspaces, focus or cursor
# of the session it runs in. Screenshots of every `mark <label>` are written
# to the output folder. Not part of ci/run-local.sh: it needs a live Hyprland
# session (0.53+ Lua config) and a debug build of lmte.
#
#   ci/hyprland-selftest.sh SCRIPT OUTDIR [ENVDIR]
#
#   SCRIPT  self-test commands (see crates/lmte/src/selftest.rs). `@FIXTURES@`
#           is replaced by a fresh copy of spikes/fixtures inside OUTDIR, so
#           saves never touch the repository.
#   OUTDIR  created; gets out.log, selftest.txt, <label>.png (window) and
#           <label>-full.png (whole output), opened.txt (URLs the dummy opener
#           received).
#   ENVDIR  private HOME/XDG tree (default OUTDIR/env). Pass the same one twice
#           to test session restore.
#
# Environment: LMTE_BIN (default target/debug/lmte), TIMEOUT (seconds, 180),
# KILL_AT=<label> KILL_SIG=<TERM|KILL> to signal the app at that mark.
#
# What it changes in the running Hyprland, all scoped to LMTE's test instance:
#   - a monitor rule for the output LMTE-SELFTEST ("auto-down", 1280x860),
#     added before the output exists, so the session's own monitors keep
#     their positions (an explicit position re-lays out "auto" monitors and
#     can move the cursor onto the invisible output);
#   - the headless output LMTE-SELFTEST, removed at exit if this run made it;
#   - a window rule for the class io.github.wobbblefoot.LMTE.Test only:
#     its workspace on that output, "silent", no initial focus.
# The two rules stay in Hyprland's runtime config until the next reload; they
# match nothing else. Adding or removing an output can still move the mouse
# pointer (Hyprland re-clamps it), so run this when the mouse is not in use.
set -u

SCRIPT=$1
OUT=$2
ENVDIR=${3:-$OUT/env}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${LMTE_BIN:-$ROOT/target/debug/lmte}
NAME=LMTE-SELFTEST
TIMEOUT=${TIMEOUT:-180}

command -v hyprctl >/dev/null && command -v grim >/dev/null && command -v jq >/dev/null ||
    { echo "needs hyprctl, grim and jq" >&2; exit 2; }
[ -x "$BIN" ] || { echo "no lmte binary at $BIN (cargo build)" >&2; exit 2; }

mkdir -p "$OUT/ack"
rm -f "$OUT"/ack/* "$OUT/out.log" "$OUT/pid"

# Private HOME/XDG tree with a dummy opener for http, https and mailto, so a
# Ctrl+click opens nothing real.
mkdir -p "$ENVDIR"/{config,state,data/applications,cache,home}
cat > "$ENVDIR/opener.sh" <<EOS
#!/bin/sh
printf '%s\n' "\$@" >> "$OUT/opened.txt"
EOS
chmod +x "$ENVDIR/opener.sh"
cat > "$ENVDIR/data/applications/lmte-selftest-opener.desktop" <<EOS
[Desktop Entry]
Type=Application
Name=LMTE self-test opener
Exec=$ENVDIR/opener.sh %u
MimeType=x-scheme-handler/http;x-scheme-handler/https;x-scheme-handler/mailto;
NoDisplay=true
EOS
cat > "$ENVDIR/config/mimeapps.list" <<EOS
[Default Applications]
x-scheme-handler/http=lmte-selftest-opener.desktop
x-scheme-handler/https=lmte-selftest-opener.desktop
x-scheme-handler/mailto=lmte-selftest-opener.desktop
EOS
runenv() {
    env -u GTK_USE_PORTAL -u GDK_DEBUG -u GIO_USE_PORTALS HOME="$ENVDIR/home" \
        XDG_CONFIG_HOME="$ENVDIR/config" XDG_STATE_HOME="$ENVDIR/state" \
        XDG_DATA_HOME="$ENVDIR/data" XDG_CACHE_HOME="$ENVDIR/cache" "$@"
}
for s in http https mailto; do
    runenv gio mime "x-scheme-handler/$s" | head -1 | grep -q lmte-selftest-opener ||
        { echo "the dummy $s handler is not the default; refusing to run" >&2; exit 2; }
done

# Fixtures copy and script.
rm -rf "$OUT/fixtures"
cp -r "$ROOT/spikes/fixtures" "$OUT/fixtures"
sed "s#@FIXTURES@#$OUT/fixtures#g" "$SCRIPT" > "$OUT/script.txt"

# Headless output and rules.
made_output=0
cleanup() {
    pid=$(cat "$OUT/pid" 2>/dev/null)
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null &&
        tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null | grep -q '^LMTE_TEST_INSTANCE=1$'; then
        kill -TERM "$pid"
    fi
    [ $made_output = 1 ] && hyprctl output remove "$NAME" >/dev/null
}
trap cleanup EXIT
if ! hyprctl monitors -j | jq -e --arg n "$NAME" '.[] | select(.name == $n)' >/dev/null; then
    hyprctl eval "hl.monitor({ output = \"$NAME\", mode = \"1280x860@60\", position = \"auto-down\", scale = 1 })" >/dev/null
    hyprctl output create headless "$NAME" >/dev/null && made_output=1
    sleep 1
fi
WS=$(hyprctl monitors -j | jq -r --arg n "$NAME" '.[] | select(.name == $n) | .activeWorkspace.id')
[ -n "$WS" ] && [ "$WS" != null ] || { echo "no workspace on $NAME" >&2; exit 2; }
hyprctl eval "hl.window_rule({ name = \"lmte-selftest\", match = { class = \"^(io\\\\.github\\\\.wobbblefoot\\\\.LMTE\\\\.Test)\$\" }, workspace = \"$WS silent\", no_initial_focus = true })" >/dev/null

cat > "$OUT/launch.sh" <<EOS
#!/bin/sh
echo \$\$ > "$OUT/pid"
exec env -u GTK_USE_PORTAL -u GDK_DEBUG -u GIO_USE_PORTALS HOME="$ENVDIR/home" \
    XDG_CONFIG_HOME="$ENVDIR/config" XDG_STATE_HOME="$ENVDIR/state" \
    XDG_DATA_HOME="$ENVDIR/data" XDG_CACHE_HOME="$ENVDIR/cache" \
    LMTE_TEST_INSTANCE=1 GTK_A11Y=none LMTE_SELFTEST="$OUT/script.txt" \
    LMTE_SELFTEST_ACK="$OUT/ack" "$BIN" > "$OUT/out.log" 2>&1
EOS
chmod +x "$OUT/launch.sh"
hyprctl eval "hl.exec_cmd('$OUT/launch.sh', { workspace = '$WS silent', no_initial_focus = true })" >/dev/null

start=$(date +%s)
while :; do
    sleep 0.1
    [ -f "$OUT/out.log" ] || { [ $(($(date +%s) - start)) -gt 20 ] && { echo "the app did not start" >&2; break; }; continue; }
    pid=$(cat "$OUT/pid" 2>/dev/null)
    for label in $(grep -o 'LMTE-SELFTEST MARK .*' "$OUT/out.log" | sed 's/LMTE-SELFTEST MARK //'); do
        [ -f "$OUT/ack/$label" ] && continue
        geo=$(hyprctl clients -j | jq -r --arg p "$pid" \
            '.[] | select(.pid == ($p|tonumber)) | "\(.at[0]),\(.at[1]) \(.size[0])x\(.size[1])"' | head -1)
        grim -o "$NAME" "$OUT/$label-full.png"
        [ -n "$geo" ] && grim -g "$geo" "$OUT/$label.png"
        if [ -n "${KILL_AT:-}" ] && [ "$label" = "$KILL_AT" ]; then
            kill "-${KILL_SIG:-TERM}" "$pid"
        fi
        touch "$OUT/ack/$label"
    done
    [ -n "$pid" ] && ! kill -0 "$pid" 2>/dev/null && break
    if grep -q 'LMTE-SELFTEST done' "$OUT/out.log"; then
        sleep 5
        kill -0 "$pid" 2>/dev/null && kill -TERM "$pid"
        break
    fi
    [ $(($(date +%s) - start)) -gt "$TIMEOUT" ] && { echo "timeout" >&2; break; }
done
grep 'LMTE-SELFTEST' "$OUT/out.log" > "$OUT/selftest.txt"
grep -c ' FAIL ' "$OUT/selftest.txt" | sed 's/^/failures: /'
