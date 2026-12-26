#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Put the drive's own folders and pages on an emulated device's river map (docs/android.md § Device tests).

A throwaway agents server keeps files and makes no graph, so its map is empty. This writes what a server would have made
into the device's own copy: a node for each folder and file the drive really holds, each joined to its entry, and a folder of
sixty made-up notes, for a list that scrolls. keeper is stopped first. For an emulator and a debug build only.

    ADB=adb ANDROID_SERIAL=emulator-5554 android-map-rows.py
"""

import json
import os
import re
import shlex
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

APP = "dev.tgorka.keeper"
ADB = os.environ.get("ADB", "adb")
NOTES = 60


def adb(*words: str, data: bytes | None = None) -> bytes:
    done = subprocess.run([ADB, *words], input=data, stdin=None if data else subprocess.DEVNULL, capture_output=True, check=False)
    if done.returncode != 0:
        sys.exit(f"adb {' '.join(words)[:80]}: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


def replica() -> str:
    """The one drive's copy: `files/hq/servers/<server>/<domain>/<person>.sqlite`."""
    found = adb("shell", f"run-as {APP} find ./files/hq/servers -name '*.sqlite' -size +0").decode().split()
    drives = [path for path in found if re.fullmatch(r"\./files/hq/servers/[^/]+/[^/]+/[^/.]+\.sqlite", path)]
    drives = [path for path in drives if "settings" not in path]
    if len(drives) != 1:
        sys.exit(f"one drive is wanted on the device, there are {len(drives)}: {found}")
    return drives[0]


def uid(number: int) -> str:
    return f"01KBMAP{number:019d}"


class Rows:
    """The rows of one drive's graph, as its server would have written them."""

    def __init__(self, db: sqlite3.Connection, domain: str) -> None:
        self.db, self.domain, self.edges = db, domain, 10_000_000
        self.by_server = {"graph": domain, "author_actor": "server", "author_client": "server"}
        self.head = json.loads(db.execute("SELECT drives FROM files_head WHERE id = ?", [domain]).fetchone()[0])[0]

    def put(self, table: str, row: dict) -> None:
        have = {column[1] for column in self.db.execute(f"PRAGMA table_info({table})")}
        if unknown := set(row) - have:
            sys.exit(f"{table} has no {unknown}: this script is older than keeper's schema")
        names = [*row, "_syncular_version"]
        marks = ",".join("?" * len(names))
        self.db.execute(f"INSERT OR REPLACE INTO {table} ({','.join(names)}) VALUES ({marks})", [*row.values(), 1])

    def node(self, number: int, title: str, entry: str | None, path: str = "", folder: bool = True) -> None:
        kind, about = ("Collection" if folder else "Resource"), {"okf:profile_version": 2}
        if entry is not None:
            text = f"files:{self.domain}/{entry}"
            about = {"okf:source": {"entry_id": entry, "path": path}}
            about |= {"okf:directory": text} if folder else {
                "okf:type": "note",
                "$locator": {"kind": "internal", "locator": text, "selector": None, "version": None},
            }
            self.put("kg_file_refs", {"graph": self.domain, "entry_id": entry, "node_id": uid(number), "node_kind": kind})
        self.put("kg_nodes", self.by_server | {
            "id": uid(number), "kind": kind, "title": title, "description": None, "description_source_id": None,
            "properties": json.dumps(about), "lifecycle": "active", "merged_into_id": None, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        })

    def holds(self, owner: int, number: int) -> None:
        self.edges += 1
        self.put("kg_edges", self.by_server | {
            "id": uid(self.edges), "from_id": uid(owner), "to_id": uid(number), "type": "contains",
            "properties": json.dumps({"order_key": "a"}), "lifecycle": "active", "revision": "1",
            "created_event_id": "e", "updated_event_id": "e",
        })

    def file(self, number: int, parent: str, name: str, folder: bool) -> str:
        entry = f"01KBFAR{number:019d}"
        self.put("files_entries", {
            "id": entry, "domain": self.domain, "drive_key": f"{self.domain}/{self.head['name']}", "parent_id": parent,
            "name": name, "name_fold": name.lower(), "kind": "dir" if folder else "file",
            "content_id": None if folder else f"sha256:{number:064x}", "size": None if folder else 900,
            "media_type": None if folder else "text/markdown", "mtime_ms": 1_797_000_000_000 + number, "mode": "normal",
            "revision": "1", "lifecycle": "live", "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
            "author_actor": "server", "author_client": "server",
        })
        return entry

    def write(self) -> int:
        for table in ("kg_edges", "kg_nodes", "kg_file_refs"):
            self.db.execute(f"DELETE FROM {table}")
        real = self.db.execute(
            "SELECT id, parent_id, name, kind FROM files_entries WHERE lifecycle = 'live' AND id NOT LIKE '01KBFAR%'"
        ).fetchall()
        root = self.head["root_id"]
        self.node(1, "Root", None)
        number, where, waiting = {root: 1}, {root: ""}, [root]
        while waiting:
            parent = waiting.pop(0)
            for entry, owner, name, kind in real:
                if owner != parent or entry in number:
                    continue
                number[entry] = len(number) + 1
                path = where[parent] + name
                title = name.removesuffix(".page.html").removesuffix(".md")
                self.node(number[entry], title, entry, path, kind == "dir")
                self.holds(number[parent], number[entry])
                if kind == "dir":
                    where[entry] = f"{path}/"
                    waiting.append(entry)
        # Last by its name, so that the way to the notebooks is not under it.
        far = self.file(500_000, root, "Zharbour", True)
        self.node(500_000, "Zharbour", far, "Zharbour")
        self.holds(1, 500_000)
        for at in range(500_001, 500_001 + NOTES):
            name = f"note {at - 500_000} of the harbour.md"
            self.node(at, name.removesuffix(".md").capitalize(), self.file(at, far, name, False), f"Zharbour/{name}", False)
            self.holds(500_000, at)
        if not self.db.execute("SELECT 1 FROM kg_head WHERE id = ?", [self.domain]).fetchone():
            self.put("kg_head", self.by_server | {"id": self.domain, "graph_seq": "1", "event_id": "e"})
        return len(number) + NOTES + 1


def main() -> None:
    if adb("shell", "getprop ro.boot.qemu").strip() != b"1":
        sys.exit("made-up rows go to an emulator only")
    adb("shell", f"am force-stop {APP}")
    there = replica()
    try:
        with tempfile.TemporaryDirectory() as folder:
            here = Path(folder) / "replica.sqlite"
            for end in ("", "-wal"):
                # What is not there reads as nothing: `cat`'s own words must not become a file.
                quoted = shlex.quote(f"{there}{end}")
                held = adb("exec-out", f"run-as {APP} sh -c {shlex.quote(f'test -f {quoted} && cat {quoted} || true')}")
                if held:
                    Path(f"{here}{end}").write_bytes(held)
            db = sqlite3.connect(here)
            made = Rows(db, there.split("/")[-2]).write()
            db.commit()
            db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
            db.close()
            adb("push", str(here), "/data/local/tmp/keeper-map.sqlite")
        q_db = shlex.quote(there)
        q_wal = shlex.quote(f"{there}-wal")
        q_shm = shlex.quote(f"{there}-shm")
        cmd = f"rm -f {q_wal} {q_shm}; cat /data/local/tmp/keeper-map.sqlite > {q_db}"
        adb("shell", f"run-as {APP} sh -c {shlex.quote(cmd)}")
    finally:
        subprocess.run(
            [ADB, "shell", "rm -f /data/local/tmp/keeper-map.sqlite"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            check=False,
        )
    print(f"{made} entries on the map")


if __name__ == "__main__":
    main()
