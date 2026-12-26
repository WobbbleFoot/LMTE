#!/usr/bin/python3 -I
"""A stand-in OpenURI and Settings portal for the headless self-test.

    python3 -I ci/fake-portal.py LOG SCHEME

Owns org.freedesktop.portal.Desktop on the session bus it is given (the
private bus of ci/headless-selftest.sh, never the desktop's) and implements
org.freedesktop.portal.OpenURI.OpenURI: it appends "<uri> parent=<window>
token=<handle_token>" to LOG, creates the Request object the call names and
emits its Response (0, success) on it. Nothing is opened. A URI containing
"portal-fails" gets Response 2. org.freedesktop.portal.Settings has only the
colour scheme: "dark" or "light" in the file SCHEME (no file: no preference),
with a SettingChanged when the file changes.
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
  <interface name="org.freedesktop.portal.Settings">
    <method name="ReadAll">
      <arg type="as" name="namespaces" direction="in"/>
      <arg type="a{sa{sv}}" name="value" direction="out"/>
    </method>
    <method name="ReadOne">
      <arg type="s" name="namespace" direction="in"/>
      <arg type="s" name="key" direction="in"/>
      <arg type="v" name="value" direction="out"/>
    </method>
    <signal name="SettingChanged">
      <arg type="s"/><arg type="s"/><arg type="v"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>
"""

LOG, SCHEME = sys.argv[1:3]
PATH = "/org/freedesktop/portal/desktop"
APPEARANCE = "org.freedesktop.appearance"


def scheme():
    try:
        with open(SCHEME) as f:
            return GLib.Variant("u", {"dark": 1, "light": 2}.get(f.read().strip(), 0))
    except FileNotFoundError:
        return GLib.Variant("u", 0)


def on_settings(_conn, _sender, _path, _iface, method, _params, invocation):
    if method == "ReadAll":
        value = {APPEARANCE: {"color-scheme": scheme()}}
        invocation.return_value(GLib.Variant("(a{sa{sv}})", (value,)))
    else:
        invocation.return_value(GLib.Variant("(v)", (scheme(),)))


def watch_scheme(conn, last):
    now = scheme()
    if now.unpack() != last:
        conn.emit_signal(None, PATH, "org.freedesktop.portal.Settings", "SettingChanged",
                         GLib.Variant("(ssv)", (APPEARANCE, "color-scheme", now)))
    GLib.timeout_add(50, watch_scheme, conn, now.unpack())
    return False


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
    uris, settings = Gio.DBusNodeInfo.new_for_xml(XML).interfaces
    conn.register_object(PATH, uris, on_call, on_get, None)
    conn.register_object(PATH, settings, on_settings, on_get, None)
    watch_scheme(conn, scheme().unpack())


Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.portal.Desktop",
                 Gio.BusNameOwnerFlags.NONE, on_bus, None, None)
GLib.MainLoop().run()
