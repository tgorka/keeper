#!/usr/bin/env python3
"""A small window at the display's corner to drag a file from, for the live test
of the view inside keeper.

    offer.py <file>

Runs until it is ended; prints a line once it is ready.
"""
import pathlib
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

window = Gtk.Window(title="Files")
window.set_default_size(60, 40)
box = Gtk.EventBox()
window.add(box)
box.drag_source_set(
    Gdk.ModifierType.BUTTON1_MASK,
    [Gtk.TargetEntry.new("text/uri-list", 0, 0)],
    Gdk.DragAction.COPY,
)
uri = pathlib.Path(sys.argv[1]).as_uri()
box.connect("drag-data-get", lambda _w, _c, data, _i, _t: data.set_uris([uri]))
window.show_all()
window.move(0, 0)
window.set_keep_above(True)
GLib.timeout_add(300, lambda: print("ready", flush=True))
Gtk.main()
