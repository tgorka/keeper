#!/usr/bin/env python3
"""Measure how much an agent reads through keeper's MCP door to find a file.

    python3 scripts/measure-levels.py --questions <file> --read files|levels --out <record>

The walk is fixed, so two runs differ only by what keeper answers. For each
question it asks `graph.search` with the question's words and takes the hits in
order until the right one, the first 20 at most. Counted are the search
answers it read and, for each hit before the right one:

- `--read files`: the whole file (its size; the file is never fetched), or a
  folder's whole listing;
- `--read levels`: the hit's level 1 (`graph.level`). A file with no node on
  the map has no level to ask for and counts whole.

The right file itself is not counted. A right answer that is not among the 20
is `found: false`, with the bytes of all of them. Bytes are those of the door's
text block, as an agent gets it. What the walk looks up to learn a file's size
is not counted, and a file whose size keeper does not say is counted in
`unsized`. A hit whose level 1 is missing, none or unreadable told the agent
nothing for its few bytes: it is counted in `untold`.

The questions file names the domain and, for each question, the ids that are
right: a node's, or a file entry's (`scripts/measure-levels.example.json`).
Real questions name private things: keep them, and the record, out of this
repository. The record holds each question's number and never its words.
"""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import subprocess
import sys

MOST = 20
# The states of a level that tells nothing of its node.
UNTOLD = {"missing", "none", "unreadable"}


class Trouble(Exception):
    """Why there is no measurement."""


class Door:
    """`keeper-cli mcp`, spoken to over its pipes."""

    def __init__(self, program, state):
        command = [program, "mcp"] + (["--state", state] if state else [])
        try:
            self.process = subprocess.Popen(
                command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
        except OSError as error:
            raise Trouble(f"{program} did not start: {error}") from error
        self.asked = 0
        self.request("initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "measure-levels", "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def send(self, message):
        try:
            self.process.stdin.write(json.dumps(message) + "\n")
            self.process.stdin.flush()
        except OSError as error:
            raise Trouble("the MCP door closed") from error

    def request(self, method, params):
        self.asked += 1
        self.send({"jsonrpc": "2.0", "id": self.asked, "method": method, "params": params})
        for line in self.process.stdout:
            answer = json.loads(line)
            if answer.get("id") == self.asked and "method" not in answer:
                if "error" in answer:
                    raise Trouble(f"{method}: {answer['error'].get('message')}")
                return answer["result"]
        raise Trouble("the MCP door closed")

    def pages(self, operation, arguments, detail="concise"):
        """Each page of an operation's answer, with the bytes of its text."""
        call = {"operation": operation, "arguments": arguments, "detail": detail}
        while True:
            result = self.request("tools/call", {"name": "call_operation", "arguments": call})
            text = result["content"][0]["text"]
            if result.get("isError"):
                raise Trouble(f"{operation}: {text}")
            answer = json.loads(text)
            yield answer["result"], len(text.encode("utf-8"))
            if not answer.get("next_cursor"):
                return
            call["cursor"] = answer["next_cursor"]

    def one(self, operation, arguments):
        return next(self.pages(operation, arguments, "full"))[0]

    def bytes(self, operation, arguments):
        return sum(size for _, size in self.pages(operation, arguments))

    def close(self):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()


class Walk:
    def __init__(self, door, target, read):
        self.door = door
        self.target = target
        self.read = read
        self.drives = None
        self.index = None
        self.untold = 0

    def ask(self, **more):
        return {"target": self.target, **more}

    def question(self, words, right):
        """The bytes read before a hit in `right`, and how it went."""
        total = hits = unsized = self.untold = 0
        for page, size in self.door.pages("graph.search", self.ask(text=words, limit=MOST)):
            self.index = page["index"]
            total += size
            for hit in page["hits"]:
                if self.is_right(hit, right):
                    return self.told(True, hits, total, unsized)
                hits += 1
                cost = self.cost(hit)
                total += cost or 0
                unsized += cost is None
                if hits == MOST:
                    break
            if hits == MOST:
                break
        return self.told(False, hits, total, unsized)

    def told(self, found, hits, total, unsized):
        return {"found": found, "hits_before": hits, "bytes": total,
                "unsized": unsized, "untold": self.untold}

    def is_right(self, hit, right):
        if hit["file"]:
            return hit["file"]["entry"] in right
        node = hit["placed"]["node"]
        if node["id"] in right:
            return True
        entry = self.entry_of(node["id"]) if node["kind"] == "Resource" else None
        return entry in right

    def cost(self, hit):
        """What reading a wrong hit takes; `None` where keeper does not say."""
        if hit["file"]:
            return self.file_size(hit["file"])
        node = hit["placed"]["node"]
        if self.read == "levels":
            pages = list(self.door.pages("graph.level", self.ask(node=node["id"], level=1)))
            self.untold += pages[0][0]["state"] in UNTOLD
            return sum(size for _, size in pages)
        if node["kind"] == "Collection":
            return self.door.bytes("graph.find", self.ask(collection=node["id"], direct=True))
        entry = self.entry_of(node["id"])
        if entry is None:
            return self.door.bytes("graph.view_node", self.ask(node=node["id"]))
        holder = hit["placed"]["collection"]
        folder = self.folder_of(holder["id"]) if holder else None
        return self.sizes(entry=folder).get(entry) if folder else None

    def entry_of(self, node):
        """The file entry a node of this domain is of."""
        locator = self.door.one("graph.view_node", self.ask(node=node)).get("locator") or {}
        return locator.get("entry_id")

    def folder_of(self, collection):
        """The folder a collection stands for."""
        view = self.door.one("graph.view_node", self.ask(node=collection))
        for held in view["properties"]:
            if held["key"] == "okf:directory" and isinstance(held["value"], str):
                return held["value"].rpartition("/")[2]
        return None

    def file_size(self, file):
        """The size of a file that has no node, from its folder's listing."""
        if self.drives is None:
            answer = self.door.one("files.drives", self.ask())
            self.drives = [drive["name"] for drive in answer["drives"]]
        for drive in self.drives:
            try:
                size = self.sizes(drive=drive, path=file["folder"]).get(file["entry"])
            except Trouble:
                continue  # Another drive has the folder.
            if size is not None:
                return size
        return None

    def sizes(self, **folder):
        pages = self.door.pages("files.ls", self.ask(**folder), "full")
        return {entry["id"]: entry["size"] for page, _ in pages for entry in page["entries"]}


def questions_of(path):
    try:
        asked = json.loads(Path(path).read_text(encoding="utf-8"))
        domain, questions = asked["domain"], asked["questions"]
        pairs = [(q["question"], q["right"]) for q in questions]
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise Trouble(f"{path} is no questions file: {error!r}") from error
    for words, right in pairs:
        if not (isinstance(words, str) and words.strip() and isinstance(right, list) and right
                and all(isinstance(one, str) for one in right)):
            raise Trouble(f"{path}: a question has its words and a list of the ids that are right")
    if not pairs:
        raise Trouble(f"{path} has no question")
    return domain, pairs


def target_of(door, domain):
    held = [d for d in door.one("app.domains", {})["domains"] if d["domain"] == domain]
    if len(held) != 1:
        raise Trouble(f"the MCP door reaches {len(held)} domains of that name")
    return {"server": held[0]["server"], "domain": domain}


def measure(door, domain, pairs, read):
    walk = Walk(door, target_of(door, domain), read)
    answers = [{"question": n, **walk.question(words, right)}
               for n, (words, right) in enumerate(pairs, 1)]
    return {
        "measured_at": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "read": read,
        "domain": domain,
        # A search answers from what is indexed: two records compare only
        # where this is alike.
        "index": walk.index,
        "questions": answers,
        "found": sum(answer["found"] for answer in answers),
        "total_bytes": sum(answer["bytes"] for answer in answers),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--questions", required=True)
    parser.add_argument("--read", required=True, choices=["files", "levels"])
    parser.add_argument("--out", required=True, help="where the record is written")
    parser.add_argument("--keeper-cli", default="keeper-cli")
    parser.add_argument("--state", help="the state directory keeper listens in")
    args = parser.parse_args()
    try:
        domain, pairs = questions_of(args.questions)
        door = Door(args.keeper_cli, args.state)
        try:
            record = measure(door, domain, pairs, args.read)
        finally:
            door.close()
    except Trouble as trouble:
        print(f"measure-levels: {trouble}", file=sys.stderr)
        return 1
    Path(args.out).write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    print(f"{record['found']} of {len(pairs)} found, {record['total_bytes']} bytes read before them")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
