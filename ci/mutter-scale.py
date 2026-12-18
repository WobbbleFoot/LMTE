#!/usr/bin/python3 -I
"""Sets the scale of a private headless mutter's only monitor.

    python3 -I ci/mutter-scale.py SCALE

Runs on the session bus it is given (ci/headless-lib.sh runs it inside the
private bus, never on the desktop's). It reads the monitor layout with
org.gnome.Mutter.DisplayConfig.GetCurrentState, applies SCALE to the current
mode with ApplyMonitorsConfig (temporary: nothing is written to
monitors.xml) and checks the result. Fractional scales need mutter's
scale-monitor-framebuffer feature and a mode that SCALE divides evenly.
"""

import sys
import time

from gi.repository import Gio, GLib

NAME = "org.gnome.Mutter.DisplayConfig"
PATH = "/org/gnome/Mutter/DisplayConfig"
STATE = "(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})"


def state(bus):
    return bus.call_sync(NAME, PATH, NAME, "GetCurrentState", None,
                         GLib.VariantType(STATE), 0, 10000, None).unpack()


def main():
    want = float(sys.argv[1])
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    # DisplayConfig appears shortly after the Wayland socket.
    for _ in range(100):
        try:
            serial, monitors, _, _ = state(bus)
            break
        except GLib.Error:
            time.sleep(0.05)
    else:
        sys.exit("org.gnome.Mutter.DisplayConfig did not appear")
    spec, modes, _ = monitors[0]
    mode = next(m for m in modes if m[6].get("is-current"))
    scales = [s for s in mode[5] if abs(s - want) < 0.01]
    if not scales:
        sys.exit(f"scale {want} is not offered for {mode[0]}: {list(mode[5])}")
    config = GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", (
        serial, 1, [(0, 0, scales[0], 0, True, [(spec[0], mode[0], {})])], {}))
    bus.call_sync(NAME, PATH, NAME, "ApplyMonitorsConfig", config, None, 0,
                  10000, None)
    _, _, logical, props = state(bus)
    got = logical[0][2]
    if abs(got - want) > 0.01:
        sys.exit(f"asked for scale {want}, got {got}")
    print(f"mutter-scale: {mode[0]} scale {got} layout-mode {props.get('layout-mode')}")


if __name__ == "__main__":
    main()
