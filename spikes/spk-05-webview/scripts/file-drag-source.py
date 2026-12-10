#!/usr/bin/python3
"""Stand-in for a file manager: one GTK row per path, each a drag source that offers the
path as text/uri-list, like Nautilus or Dolphin. Rows are 40 px high, from the top."""

import sys
from pathlib import Path

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gtk  # noqa: E402

window = Gtk.Window(title="SPK-05 file source")
window.set_default_size(240, 40 * (len(sys.argv) - 1))
rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
for path in sys.argv[1:]:
    uri = Path(path).resolve().as_uri()
    row = Gtk.EventBox()
    row.set_size_request(240, 40)
    row.add(Gtk.Label(label=Path(path).name))
    row.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, [], Gdk.DragAction.COPY)
    row.drag_source_add_uri_targets()
    row.connect("drag-data-get", lambda _w, _c, data, _i, _t, uri=uri: data.set_uris([uri]))
    rows.pack_start(row, False, False, 0)
window.add(rows)
window.connect("destroy", Gtk.main_quit)
window.move(1100, 600)
window.show_all()
Gtk.main()
