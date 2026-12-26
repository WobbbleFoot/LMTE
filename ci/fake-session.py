#!/usr/bin/python3 -I
"""A stand-in logind and Inhibit portal for the headless self-test.

    python3 -I ci/fake-session.py COMMANDS LOG STATE

Owns org.freedesktop.login1 and org.freedesktop.portal.Desktop on the private
bus of ci/headless-selftest.sh, which is also LMTE's "system" bus there; the
real session and system buses are never used. GTK 4.22 and later hear of a
logout through the portal only (GTK 4.18 through org.gnome.SessionManager,
which is not played here). A script appends words to COMMANDS:

    shutdown      logind's PrepareForShutdown(true)
    cancel        logind's PrepareForShutdown(false)
    query-end     the portal's session state "query end" (logout)

LOG gets "monitor" when GTK asks for the session state, "inhibit <what>
<mode>", "released <drafts>" when LMTE lets go of its shutdown inhibitor and
"query-end-response <drafts>" when GTK answers, with the drafts in STATE at
that moment.
"""

import glob
import os
import sys

from gi.repository import Gio, GLib

COMMANDS, LOG, STATE = sys.argv[1:4]
PORTAL = "/org/freedesktop/portal/desktop"
XML = """
<node>
  <interface name="org.freedesktop.login1.Manager">
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="h" direction="out"/>
    </method>
    <signal name="PrepareForShutdown"><arg type="b"/></signal>
  </interface>
  <interface name="org.freedesktop.portal.Inhibit">
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="u" direction="in"/>
      <arg type="a{sv}" direction="in"/><arg type="o" direction="out"/>
    </method>
    <method name="CreateMonitor">
      <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
      <arg type="o" direction="out"/>
    </method>
    <method name="QueryEndResponse"><arg type="o" direction="in"/></method>
    <signal name="StateChanged"><arg type="o"/><arg type="a{sv}"/></signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>
"""
monitors = []


def log(line):
    with open(LOG, "a") as f:
        f.write(line + "\n")


def drafts():
    out = []
    for p in sorted(glob.glob(os.path.join(STATE, "drafts", "*.md"))):
        with open(p, errors="replace") as f:
            out.append(f.read().replace("\n", "\\n"))
    return repr(out)


def on_released(fd, _condition):
    os.close(fd)
    log("released " + drafts())
    return False


def on_call(conn, sender, _path, iface, method, params, invocation):
    args = params.unpack()
    if iface.startswith("org.freedesktop.login1"):
        ours, theirs = os.pipe()
        fds = Gio.UnixFDList.new()
        fds.append(theirs)
        os.close(theirs)
        # Hung up once LMTE, the only other holder, has closed its end.
        GLib.io_add_watch(ours, GLib.IO_HUP, on_released)
        log("inhibit %s %s" % (args[0], args[3]))
        invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (0,)), fds)
    elif method == "QueryEndResponse":
        log("query-end-response " + drafts())
        invocation.return_value(None)
    else:
        options = args[-1]
        name = sender.lstrip(":").replace(".", "_")
        handle = "%s/request/%s/%s" % (PORTAL, name, options.get("handle_token", "t"))
        invocation.return_value(GLib.Variant("(o)", (handle,)))
        results = {}
        if method == "CreateMonitor":
            session = "%s/session/%s/%s" % (PORTAL, name, options["session_handle_token"])
            monitors.append((sender, session))
            results["session_handle"] = GLib.Variant("s", session)
            log("monitor")
        conn.emit_signal(sender, handle, "org.freedesktop.portal.Request", "Response",
                         GLib.Variant("(ua{sv})", (0, results)))


def on_get(_conn, _sender, _path, _iface, _name):
    return GLib.Variant("u", 3)


def command(word):
    if word == "query-end":
        for sender, session in monitors:
            state = {"screensaver-active": GLib.Variant("b", False),
                     "session-state": GLib.Variant("u", 2)}
            bus.emit_signal(sender, PORTAL, "org.freedesktop.portal.Inhibit", "StateChanged",
                            GLib.Variant("(oa{sv})", (session, state)))
    else:
        bus.emit_signal(None, "/org/freedesktop/login1", "org.freedesktop.login1.Manager",
                        "PrepareForShutdown", GLib.Variant("(b)", (word == "shutdown",)))


bus = Gio.bus_get_sync(Gio.BusType.SESSION)
for info, path in zip(Gio.DBusNodeInfo.new_for_xml(XML).interfaces,
                      ("/org/freedesktop/login1", PORTAL)):
    bus.register_object(path, info, on_call, on_get, None)
done = 0


def poll():
    global done
    try:
        with open(COMMANDS) as f:
            lines = f.read().split()
    except FileNotFoundError:
        return True
    for line in lines[done:]:
        command(line)
    done = len(lines)
    return True


GLib.timeout_add(20, poll)
for name in ("org.freedesktop.login1", "org.freedesktop.portal.Desktop"):
    Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.NONE, None, None)
GLib.MainLoop().run()
