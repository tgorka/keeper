#!/usr/bin/env python3
"""Ask the companion window's page a question, through WebKitGTK's own inspector.

    page.py <host:port> <origin> <javascript expression> [<frame>]

The live test (`companion_window::live_tests`) runs the window with
WEBKIT_INSPECTOR_HTTP_SERVER=<host:port>, which only a debug build's web view
answers on; keeper has no such door of its own. Prints the expression's value
as JSON, awaited when it is a promise, in the page on <origin>, or in its frame
of that number, the first being 0: a frame with no origin tells its page
nothing. Standard library only.
"""
import base64
import json
import os
import re
import socket
import struct
import sys
import urllib.request


class Socket:
    """A WebSocket client: text frames, one at a time."""

    def __init__(self, where, path):
        host, port = where.rsplit(":", 1)
        self.s = socket.create_connection((host, int(port)), timeout=20)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall(
            f"GET {path} HTTP/1.1\r\nHost: {where}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
        )
        self.f = self.s.makefile("rb")
        if b" 101 " not in self.f.readline():
            raise SystemExit("the inspector refused the socket")
        while self.f.readline().strip():
            pass

    def send(self, value):
        data = json.dumps(value).encode()
        n = len(data)
        if n < 126:
            size = bytes([0x80 | n])
        elif n <= 0xFFFF:
            size = bytes([0x80 | 126]) + struct.pack(">H", n)
        else:
            size = bytes([0x80 | 127]) + struct.pack(">Q", n)
        mask = os.urandom(4)
        self.s.sendall(b"\x81" + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def receive(self):
        text = b""
        while True:
            first, second = self.f.read(2)
            n = second & 0x7F
            if n == 126:
                n = struct.unpack(">H", self.f.read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self.f.read(8))[0]
            part = self.f.read(n)
            if first & 0x0F in (0, 1, 2):
                text += part
                if first & 0x80:
                    return json.loads(text)


def find(where, origin):
    """The inspector's socket of the page on `origin`, and its target there."""
    with urllib.request.urlopen(f"http://{where}/", timeout=20) as answer:
        listing = answer.read().decode()
    # One row a page: its address, then the socket it is inspected on. keeper has
    # its quick note's page beside its own, hidden, and in no fixed order.
    rows = re.findall(r"<tr>.*?</tr>", listing, re.S)
    rows = [row for row in rows if origin in row and "capture.html" not in row]
    paths = [m.group(0) for row in rows if (m := re.search(r"/socket/\d+/\d+/\w+", row))]
    if not paths:
        raise SystemExit(f"no page on {origin} is there")
    inspector = Socket(where, paths[0])
    while True:
        said = inspector.receive()
        if said.get("method") == "Target.targetCreated":
            info = said["params"]["targetInfo"]
            if info["type"] == "page" and not info.get("isProvisional"):
                return inspector, info["targetId"]


class Page:
    """One page, asked as often as wanted over one socket."""

    def __init__(self, where, origin):
        self.inspector, self.target = find(where, origin)
        self.number = 0
        # The script world of each frame, by the frame's id.
        self.worlds = {}

    def ask(self, method, params):
        self.number += 1
        number = self.number
        inner = json.dumps({"id": number, "method": method, "params": params})
        self.inspector.send(
            {
                "id": 1000000 + number,
                "method": "Target.sendMessageToTarget",
                "params": {"targetId": self.target, "message": inner},
            }
        )
        while True:
            said = self.inspector.receive()
            if said.get("method") == "Target.targetDestroyed":
                raise SystemExit("the page went")
            if said.get("method") != "Target.dispatchMessageFromTarget":
                continue
            answer = json.loads(said["params"]["message"])
            if answer.get("method") == "Runtime.executionContextCreated":
                context = answer["params"]["context"]
                if context.get("type", "normal") == "normal":
                    self.worlds[context["frameId"]] = context["id"]
            if answer.get("id") == number:
                if "error" in answer:
                    raise SystemExit(f"the page did not answer: {answer['error']}")
                return answer["result"]

    def value(self, expression, frame=None):
        """The expression's value as JSON."""
        wrapped = f"(async () => JSON.stringify(await ({expression})) ?? 'null')()"
        question = {"expression": wrapped}
        if frame is not None:
            self.ask("Runtime.enable", {})
            inside = self.ask("Page.getResourceTree", {})["frameTree"].get("childFrames", [])
            if len(inside) <= frame:
                raise SystemExit(f"the page has no frame {frame}")
            question["contextId"] = self.worlds[inside[frame]["frame"]["id"]]
        promise = self.ask("Runtime.evaluate", question)["result"]
        answer = self.ask(
            "Runtime.awaitPromise",
            {"promiseObjectId": promise["objectId"], "returnByValue": True},
        )
        if answer.get("wasThrown"):
            raise SystemExit(f"the page threw: {answer['result'].get('description')}")
        return answer["result"]["value"]

    def close(self):
        self.inspector.s.close()


if __name__ == "__main__":
    where, origin, expression, *frame = sys.argv[1:]
    print(Page(where, origin).value(expression, int(frame[0]) if frame else None))
