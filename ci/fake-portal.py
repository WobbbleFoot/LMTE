#!/usr/bin/python3 -I
"""A stand-in OpenURI portal for the headless self-test.

    python3 -I ci/fake-portal.py LOG

Owns org.freedesktop.portal.Desktop on the session bus it is given (the
private bus of ci/headless-selftest.sh, never the desktop's) and implements
org.freedesktop.portal.OpenURI.OpenURI: it appends "<uri> parent=<window>
token=<handle_token>" to LOG, creates the Request object the call names and
emits its Response (0, success) on it. Nothing is opened. A URI containing
"portal-fails" gets Response 2.
"""

import sys

from gi.repository import Gio, GLib

XML = """
<node>
  <interface name="org.freedesktop.portal.OpenURI">
    <method name="OpenURI">
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="uri" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="o" name="handle" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>
"""

LOG = sys.argv[1]


def on_call(conn, sender, path, iface, method, params, invocation):
    parent, uri, options = params.unpack()
    token = options.get("handle_token", "t")
    handle = "/org/freedesktop/portal/desktop/request/%s/%s" % (
        sender.lstrip(":").replace(".", "_"), token)
    with open(LOG, "a") as f:
        f.write("%s parent=%r token=%s\n" % (uri, parent, token))
    invocation.return_value(GLib.Variant("(o)", (handle,)))
    code = 2 if "portal-fails" in uri else 0
    GLib.idle_add(lambda: conn.emit_signal(
        sender, handle, "org.freedesktop.portal.Request", "Response",
        GLib.Variant("(ua{sv})", (code, {}))) and False)


def on_get(conn, sender, path, iface, name):
    return GLib.Variant("u", 4)


def on_bus(conn, name):
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    conn.register_object("/org/freedesktop/portal/desktop", info, on_call, on_get, None)


Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.portal.Desktop",
                 Gio.BusNameOwnerFlags.NONE, on_bus, None, None)
GLib.MainLoop().run()
