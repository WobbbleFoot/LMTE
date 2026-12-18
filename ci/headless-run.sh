#!/bin/bash
# Runs a command with a private headless mutter as its only display, on a
# private session bus (see ci/headless-lib.sh). The tests that need GTK then
# connect to that compositor, never to the running desktop.
#
#   ci/headless-run.sh [COMMAND [ARG...]]      (default: ci/run-local.sh)
#
# Exit status: the command's, or 2 when mutter or the bus could not start.
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/ci/headless-lib.sh"

if [ "${1:-}" = --inside ]; then
    shift
    OUT=$1 NAME=$2
    shift 2
    hl_mutter_start "$OUT" "$NAME" || exit 2
    env -u DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE WAYLAND_DISPLAY="$NAME" GDK_BACKEND=wayland "$@"
    status=$?
    hl_mutter_stop
    exit "$status"
fi

[ $# -gt 0 ] || set -- "$ROOT/ci/run-local.sh"
hl_need || exit 2
OUT=$(mktemp -d "$HL_RUNTIME/lmte-run.XXXXXX") || exit 2
mkdir -p "$OUT/env/mutter"
hl_bus_conf "$OUT" || exit 2
trap 'hl_bus_cleanup; rm -rf "$OUT"' EXIT
dbus-run-session --config-file="$OUT/bus.conf" -- "$0" --inside "$OUT" "lmte-run-$$" "$@"
