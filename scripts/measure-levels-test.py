#!/usr/bin/env python3
"""Self-test of measure-levels.py against a made-up MCP door."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
PIER, LAMP = "01JH0000000000000000000010", "01JH0000000000000000000021"

# The door: a harbour whose search has a folder, two files and a page.
DOOR = '''#!%s
import json, sys

PIER, LAMP = %r, %r
OLD = "levels" not in sys.argv[0]


def node(id, kind, holder="folder"):
    return {"file": None, "placed": {
        "node": {"id": id, "kind": kind}, "collection": {"id": holder}}}


# A file its folder's listing gives no size of.
UNSIZED = {"placed": None, "file": {"entry": "z", "folder": "quay", "name": "z"}}
LOOSE = {"placed": None, "file": {"entry": "loose", "folder": "quay", "name": "x"}}


def answer(op, args, cursor):
    if op == "app.domains":
        return {"domains": [{"server": "s", "domain": "harbour"}]}, None
    if op == "graph.search":
        index = {"words": "ready", "indexed": 4, "total": 4}
        if "lamp" in args["text"]:
            if cursor is None:
                hits = [node("folder", "Collection"), node("page", "Resource")]
                return {"index": index, "hits": hits}, "2"
            return {"index": index, "hits": [LOOSE, node("lamp", "Resource")]}, None
        if "nowhere" in args["text"]:
            start = int(cursor or 0)
            hits = [node("idea", "Concept")] * 10
            return {"index": index, "hits": hits}, str(start + 10)
        if "unsized" in args["text"]:
            return {"index": index, "hits": [UNSIZED, LOOSE]}, None
        return {"index": index, "hits": [node(PIER, "Resource")]}, None
    if op == "graph.view_node":
        entry = {"page": "page-file", "lamp": LAMP}.get(args["node"])
        held = [{"key": "okf:directory", "value": "files:harbour/dir"}]
        return {"locator": entry and {"entry_id": entry},
                "properties": held if args["node"] == "folder" else []}, None
    if op == "files.drives":
        return {"drives": [{"name": "other"}, {"name": "main"}]}, None
    if op == "files.ls":
        if args.get("drive") == "other":
            return None, None
        if args.get("drive") == "main":
            assert args["path"] == "quay"
            return {"entries": [{"id": "loose", "size": 70000}, {"id": "z", "size": None}]}, None
        assert args["entry"] == "dir"
        if cursor is None:
            return {"entries": [{"id": "z", "size": None}]}, "1"
        return {"entries": [{"id": "page-file", "size": 5000}]}, None
    if op == "graph.find":
        return {"groups": ["\\u017c" * 100]}, None if cursor else "1"
    if op == "graph.level" and not OLD:
        assert args["level"] == 1
        # The folder has an overview, the page none.
        if args["node"] == "folder":
            return {"state": "current", "text": "short"}, None
        return {"state": "missing", "text": None}, None
    return None, None


for line in sys.stdin:
    asked = json.loads(line)
    if "id" not in asked:
        continue
    result = {}
    if asked["method"] == "tools/call":
        call = asked["params"]["arguments"]
        told, cursor = answer(call["operation"], call["arguments"], call.get("cursor"))
        text = "NOT_FOUND: not found"
        if told is not None:
            body = {"operation": call["operation"], "result": told}
            if cursor:
                body["next_cursor"] = cursor
            text = json.dumps(body, ensure_ascii=False)
        result = {"content": [{"type": "text", "text": text}], "isError": told is None}
    print(json.dumps({"jsonrpc": "2.0", "id": asked["id"], "result": result}), flush=True)
''' % (sys.executable, PIER, LAMP)


def size(operation, result, cursor=None):
    body = {"operation": operation, "result": result}
    if cursor:
        body["next_cursor"] = cursor
    return len(json.dumps(body, ensure_ascii=False).encode("utf-8"))


LISTING = {"groups": ["ż" * 100]}
FOLDER = size("graph.find", LISTING, "1") + size("graph.find", LISTING)
LEVELS = (size("graph.level", {"state": "current", "text": "short"})
          + size("graph.level", {"state": "missing", "text": None}))
IDEA = size("graph.view_node", {"locator": None, "properties": []})


class Measure(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = Path(self.dir.name)

    def run_it(self, read, questions=None, door="door-levels"):
        program = self.root / door
        program.write_text(DOOR, encoding="utf-8")
        os.chmod(program, 0o700)
        asked = HERE / "measure-levels.example.json"
        if questions is not None:
            asked = self.root / "questions.json"
            asked.write_text(json.dumps(questions), encoding="utf-8")
        out = self.root / "record.json"
        ran = subprocess.run(
            [sys.executable, str(HERE / "measure-levels.py"), "--questions", str(asked),
             "--read", read, "--out", str(out), "--keeper-cli", str(program)],
            capture_output=True, text=True, timeout=60)
        return ran, json.loads(out.read_text()) if out.exists() else None

    def record(self, read):
        ran, record = self.run_it(read)
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(record["read"], read)
        self.assertEqual(record["found"], 2)
        self.assertEqual(record["index"]["indexed"], 4)
        self.assertEqual(record["total_bytes"], sum(q["bytes"] for q in record["questions"]))
        first, second = record["questions"]
        self.assertEqual((first["found"], first["hits_before"]), (True, 0))
        self.assertEqual((second["found"], second["hits_before"]), (True, 3))
        self.assertEqual((first["unsized"], second["unsized"]), (0, 0))
        # Only the page's level tells nothing, and only levels are asked.
        self.assertEqual((first["untold"], second["untold"]), (0, int(read == "levels")))
        # The words of a question are in no record.
        self.assertNotIn("lighthouse", json.dumps(record))
        return second["bytes"]

    def test_files_and_levels_differ_only_by_what_is_read_of_a_hit(self):
        files, levels = self.record("files"), self.record("levels")
        # The loose file has no level and counts whole in both.
        self.assertEqual(files - levels, FOLDER + 5000 - LEVELS)
        self.assertGreater(levels, 70000 + LEVELS)

    def test_a_file_with_no_node_is_a_right_answer_and_one_with_no_size_is_said(self):
        ran, record = self.run_it("files", {"domain": "harbour", "questions": [
            {"question": "unsized", "right": ["loose"]}]})
        self.assertEqual(ran.returncode, 0, ran.stderr)
        only = record["questions"][0]
        self.assertEqual((only["found"], only["hits_before"], only["unsized"]), (True, 1, 1))
        # The right file itself is not counted.
        self.assertLess(only["bytes"], 70000)

    def test_a_right_answer_past_twenty_hits_is_not_found(self):
        ran, record = self.run_it("files", {
            "domain": "harbour", "questions": [{"question": "nowhere", "right": ["x"]}]})
        self.assertEqual(ran.returncode, 0, ran.stderr)
        only = record["questions"][0]
        self.assertEqual((only["found"], only["hits_before"]), (False, 20))
        self.assertGreater(only["bytes"], 20 * IDEA)
        self.assertEqual(record["found"], 0)

    def test_a_door_without_levels_leaves_no_record(self):
        ran, record = self.run_it("levels", door="door-old")
        self.assertEqual(ran.returncode, 1)
        self.assertIn("graph.level", ran.stderr)
        self.assertIsNone(record)

    def test_what_is_no_questions_file_is_refused(self):
        for bad in [
            {},
            {"domain": "harbour", "questions": []},
            {"domain": "harbour", "questions": [{"question": "a", "right": "x"}]},
            {"domain": "harbour", "questions": [{"question": " ", "right": ["x"]}]},
            {"domain": "elsewhere", "questions": [{"question": "a", "right": ["x"]}]},
        ]:
            ran, record = self.run_it("files", bad)
            self.assertEqual(ran.returncode, 1, bad)
            self.assertIsNone(record)


if __name__ == "__main__":
    unittest.main()
