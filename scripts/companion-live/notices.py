#!/usr/bin/env python3
"""A desktop's notification service for `joint.py`, on the scenario's own bus:
shows nothing, writes what it is asked as lines of JSON to standard output, and
presses a notice when told `press <id>` on standard input."""
import json
import sys

from gi.repository import Gio, GLib

NAME, PATH = "org.freedesktop.Notifications", "/org/freedesktop/Notifications"
XML = f"""<node><interface name="{NAME}">
<method name="GetCapabilities"><arg direction="out" type="as"/></method>
<method name="Notify"><arg direction="in" type="s"/><arg direction="in" type="u"/><arg direction="in" type="s"/>
<arg direction="in" type="s"/><arg direction="in" type="s"/><arg direction="in" type="as"/>
<arg direction="in" type="a{{sv}}"/><arg direction="in" type="i"/><arg direction="out" type="u"/></method>
<method name="CloseNotification"><arg direction="in" type="u"/></method>
<method name="GetServerInformation"><arg direction="out" type="s"/><arg direction="out" type="s"/>
<arg direction="out" type="s"/><arg direction="out" type="s"/></method>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
</interface></node>"""
last = 0


def say(**what):
    print(json.dumps(what), flush=True)


def called(_bus, _by, _path, _interface, method, given, answer):
    global last
    if method == "GetCapabilities":
        answer.return_value(GLib.Variant("(as)", (["actions", "body"],)))
    elif method == "GetServerInformation":
        answer.return_value(GLib.Variant("(ssss)", ("stand-in", "keeper", "1", "1.2")))
    elif method == "Notify":
        last += 1
        _, _, _, title, body, actions, _, _ = given.unpack()
        say(id=last, title=title, body=body, actions=actions)
        answer.return_value(GLib.Variant("(u)", (last,)))
    else:
        say(closed=given.unpack()[0])
        answer.return_value(None)


def told(source, _condition):
    line = source.readline()
    if not line:
        loop.quit()
        return False
    press = GLib.Variant("(us)", (int(line.split()[1]), "default"))
    bus.emit_signal(None, PATH, NAME, "ActionInvoked", press)
    return True


loop = GLib.MainLoop()
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
bus.register_object(PATH, Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], called, None, None)
Gio.bus_own_name_on_connection(bus, NAME, 0, lambda *_: say(ready=True), None)
GLib.io_add_watch(sys.stdin, GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP, told)
loop.run()
