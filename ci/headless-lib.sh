# shellcheck shell=bash
# Shared by ci/headless-selftest.sh and ci/bench.sh; sourced, never run.
#
# A private headless mutter (one virtual monitor) on a private session bus,
# with a private home folder and XDG tree. Nothing appears on any screen and
# the running desktop (Hyprland or GNOME) is not touched: no outputs, rules,
# focus or pointer changes.
#
# Settings read from the environment:
#   SIZE   logical size of the virtual monitor, WxH (default 1280x860)
#   SCALE  1, 1.25, 1.5, 2, ... (default 1). The monitor's mode is SIZE times
#          SCALE, so the window gets the same logical room at every scale.
#          Fractional scales use mutter's scale-monitor-framebuffer and are
#          set through org.gnome.Mutter.DisplayConfig (ci/mutter-scale.py).
#   KEEP_ENV=1  keep OUT/env (settings, session, drafts) from the last run.
#   NO_OPENER=1  no application at all for http, https and mailto (the
#          private XDG data dirs mirror /usr/share without its applications
#          folder); otherwise a dummy opener records the URIs it gets in
#          OUT/opened.txt.
# GIO_USE_VFS=local keeps gvfs (and so gvfsd-http) out of every run.

HL_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
HL_RUNTIME=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}

hl_need() {
    command -v mutter >/dev/null && command -v dbus-run-session >/dev/null ||
        { echo "needs mutter and dbus-run-session" >&2; return 2; }
    if [ "${SCALE:-1}" != 1 ]; then
        command -v python3 >/dev/null && python3 -c 'import gi' 2>/dev/null ||
            { echo "SCALE needs python3 with PyGObject" >&2; return 2; }
    fi
}

# The virtual monitor's mode for SIZE and SCALE ("1600x1075" for
# 1280x860 at 1.25). Fails when SIZE times SCALE is not whole.
hl_mode() {
    local size=${SIZE:-1280x860} scale=${SCALE:-1}
    awk -v s="$size" -v k="$scale" 'BEGIN {
        split(s, d, "x"); w = d[1] * k; h = d[2] * k
        if (w != int(w) || h != int(h)) exit 1
        printf "%dx%d\n", w, h }'
}

# hl_env OUT: the private tree in OUT/env and OUT/env/env.sh, which sets
# the environment LMTE runs in. Checks that only the dummy opener (or, with
# NO_OPENER, nothing) handles http, https and mailto.
hl_env() {
    local out=$1 envdir=$1/env share entry name s handler
    # KEEP_ENV=1 keeps the settings, session and drafts of the last run in
    # OUT/env (to test session restore).
    [ -n "${KEEP_ENV:-}" ] || rm -rf "$envdir"
    mkdir -p "$envdir"/{config,state,data/applications,cache,home,sysdata,mutter/glib-2.0/settings}
    # System data (icons, schemas, GtkSourceView languages and styles, MIME
    # data), without the system's applications when NO_OPENER is set.
    for share in /usr/local/share /usr/share; do
        [ -d "$share" ] || continue
        for entry in "$share"/*; do
            name=$(basename "$entry")
            [ -n "${NO_OPENER:-}" ] && [ "$name" = applications ] && continue
            [ -e "$envdir/sysdata/$name" ] || ln -s "$entry" "$envdir/sysdata/$name"
        done
    done
    if [ -z "${NO_OPENER:-}" ]; then
        cat > "$envdir/opener.sh" <<EOS
#!/bin/sh
printf '%s\n' "\$@" >> "$out/opened.txt"
EOS
        chmod +x "$envdir/opener.sh"
        cat > "$envdir/data/applications/lmte-selftest-opener.desktop" <<EOS
[Desktop Entry]
Type=Application
Name=LMTE self-test opener
Exec=$envdir/opener.sh %u
MimeType=x-scheme-handler/http;x-scheme-handler/https;x-scheme-handler/mailto;
NoDisplay=true
EOS
        cat > "$envdir/config/mimeapps.list" <<EOS
[Default Applications]
x-scheme-handler/http=lmte-selftest-opener.desktop
x-scheme-handler/https=lmte-selftest-opener.desktop
x-scheme-handler/mailto=lmte-selftest-opener.desktop
EOS
    fi
    # mutter reads its experimental features from this private key file.
    cat > "$envdir/mutter/glib-2.0/settings/keyfile" <<EOS
[org/gnome/mutter]
experimental-features=['scale-monitor-framebuffer']
EOS
    cat > "$envdir/env.sh" <<EOS
export HOME="$envdir/home" XDG_CONFIG_HOME="$envdir/config" XDG_STATE_HOME="$envdir/state"
export XDG_DATA_HOME="$envdir/data" XDG_CACHE_HOME="$envdir/cache"
export XDG_DATA_DIRS="$envdir/sysdata" XDG_CONFIG_DIRS="$envdir/config"
export GIO_USE_VFS=local
unset GTK_USE_PORTAL GDK_DEBUG GIO_USE_PORTALS DISPLAY HYPRLAND_INSTANCE_SIGNATURE GSK_RENDERER
EOS
    for s in http https mailto; do
        handler=$(. "$envdir/env.sh"; gio mime "x-scheme-handler/$s" 2>/dev/null | head -1)
        if [ -n "${NO_OPENER:-}" ]; then
            echo "$handler" | grep -q 'No default' ||
                { echo "a $s handler is still visible: $handler; refusing to run" >&2; return 2; }
        else
            echo "$handler" | grep -q lmte-selftest-opener ||
                { echo "the dummy $s handler is not the default; refusing to run" >&2; return 2; }
        fi
    done
}

# hl_bus_conf OUT: a private session bus with no service files, so nothing
# is started on demand (no portals, no gvfs): only mutter and lmte are on it.
# Its socket lives in a short private folder under XDG_RUNTIME_DIR
# (HL_BUS_DIR; hl_bus_cleanup removes it): a socket path inside a long OUT
# passes the 108-byte limit of Unix socket names and dbus-daemon refuses
# to start.
hl_bus_conf() {
    local out=$1
    rm -rf "$out/bus"
    HL_BUS_DIR=$(mktemp -d "$HL_RUNTIME/lmte-bus.XXXXXX") ||
        { echo "cannot make a bus folder in $HL_RUNTIME" >&2; return 2; }
    cat > "$out/bus.conf" <<EOS
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir=$HL_BUS_DIR</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOS
}

hl_bus_cleanup() {
    [ -n "${HL_BUS_DIR:-}" ] && rm -rf "$HL_BUS_DIR"
    HL_BUS_DIR=
}

# Inside the private bus: hl_mutter_start OUT NAME starts mutter on the
# Wayland display NAME, waits for its socket and sets the scale. Sets
# HL_MUTTER_PID. hl_mutter_stop ends it.
hl_mutter_start() {
    local out=$1 name=$2 envdir=$1/env mode
    mode=$(hl_mode) || { echo "SIZE ${SIZE:-1280x860} times SCALE ${SCALE:-1} is not whole" >&2; return 2; }
    env -u WAYLAND_DISPLAY -u DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE \
        HOME="$envdir/mutter" XDG_CONFIG_HOME="$envdir/mutter" XDG_CACHE_HOME="$envdir/mutter" \
        XDG_STATE_HOME="$envdir/mutter" GSETTINGS_BACKEND=keyfile GIO_USE_VFS=local \
        mutter --headless --wayland --no-x11 --wayland-display="$name" \
        --virtual-monitor "$mode" > "$out/mutter.log" 2>&1 &
    HL_MUTTER_PID=$!
    for _ in $(seq 200); do [ -S "$HL_RUNTIME/$name" ] && break; sleep 0.05; done
    [ -S "$HL_RUNTIME/$name" ] || { echo "mutter did not start" >&2; hl_mutter_stop; return 2; }
    if [ "${SCALE:-1}" != 1 ]; then
        python3 -I "$HL_ROOT/ci/mutter-scale.py" "$SCALE" >> "$out/mutter.log" 2>&1 ||
            { echo "mutter refused scale $SCALE (see $out/mutter.log)" >&2; hl_mutter_stop; return 2; }
    fi
}

hl_mutter_stop() {
    [ -n "${HL_MUTTER_PID:-}" ] || return 0
    kill "$HL_MUTTER_PID" 2>/dev/null
    wait "$HL_MUTTER_PID" 2>/dev/null
    HL_MUTTER_PID=
}
