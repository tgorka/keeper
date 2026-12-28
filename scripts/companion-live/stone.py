"""T3 Code's client on the map's large stone (D-122), for `inside.py`: from a row
of the map to the stone, to the whole window and back by one key and by the
buttons, what covers it, too little room, a step back, dictation, and a node
asked about. The page and the person's hand are `joint.Whole`'s.
"""
import hashlib
import json
import math
import os
import pathlib
import re
import select
import signal
import socket
import sqlite3
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.request import ProxyHandler, Request, build_opener

from inside import free_port, same, wait
from joint import ACTOR, DRIVE, GARDEN, PICNIC, Whole, drive_rows, node_id

LONG = "SAY: " + " ".join(f"Line {n}: the boats lie at the north quay until spring.\n\n" for n in range(1, 90))
SCROLLER = (
    "[...document.querySelectorAll('*')].filter((e) => e.scrollHeight > e.clientHeight + 200"
    " && /auto|scroll/.test(getComputedStyle(e).overflowY)).sort((a, b) => b.scrollHeight - a.scrollHeight)[0]"
)
BAR = "[data-slot=stone-bar]"
FILL = "[data-slot=companion-fill]"
SHRINK = "[data-slot=companion-shrink]"
AWAY = "[data-slot=stone-away]"
MAP = "document.querySelector('.journey-map')?.getAttribute('aria-label') ?? ''"
STANDS = "document.querySelector('[data-place-stone=conversation]') !== null"


class Stone(Whole):
    """A keeper whose map stands at a folder of the drive, with a list that scrolls."""

    def to_folder(self, *titles):
        self.go("River")
        for title in titles:
            self.twice(self.map_row(title))
            wait(f"{title} is open", lambda: title in (self.own(MAP) or ""), 20)

    def menu(self, wide):
        """keeper's menu beside the map, folded to its icons or not."""
        nav = "document.querySelector('nav[aria-label=Views]')"
        if (self.own(f"{nav}.getBoundingClientRect().width") > 60) != wide:
            self.tap(f"{nav}.querySelector('button[aria-expanded]')")
        wait("the menu", lambda: (self.own(f"{nav}.getBoundingClientRect().width") > 60) == wide)

    def from_the_list(self, title, thread):
        """A press on the conversation's row of Companion's stone."""
        self.place_on_map("Companion")
        self.twice(self.map_row(title))
        self.state("ready", threadId=thread, within=40)
        self.on_the_stone(f"from its row {title}")
        # F6 before that would be a way in, not out.
        wait("the keyboard is in T3", self.in_view, 15)

    def on_the_stone(self, how):
        wait(f"it stands on the stone, {how}", lambda: self.own(STANDS), 15)
        same(self.views() in ("River", "Atlas"), True, f"the map is keeper's view, {how}")
        wait(f"T3 is on the stone, {how}", self.on_screen, 15)

    def exactly(self, name, width, height):
        """T3 lies over its slot to the pixel, and nothing of keeper's on it; the
        house's light is whole, in sight and what a press there meets."""
        at = self.at_rest(self.slot)
        same([abs(at[2] - width) <= 1, abs(at[3] - height) <= 1], [True, True], f"{name}: {at}")
        wait(
            f"T3 has the slot's size ({name})",
            lambda: self.view("[innerWidth, innerHeight]") == [round(at[2]), round(at[3])]
            or [abs(a - b) <= 1 for a, b in zip(self.view("[innerWidth, innerHeight]"), at[2:])] == [True, True],
            10,
        )
        clear = self.own(
            f"(() => {{ const [x, y, w, h] = {json.dumps(at)};"
            " const slot = document.querySelector('[data-slot=companion-inside]');"
            " return [[0.02, 0.02], [0.98, 0.02], [0.5, 0.5], [0.02, 0.98], [0.98, 0.98]].every(([a, b]) =>"
            " slot.contains(document.elementFromPoint(x + w * a, y + h * b))); })()"
        )
        same(clear, True, f"nothing of keeper's lies on it ({name})")
        light = self.own(
            "(() => { const e = document.querySelector('.writing-light'), r = e.getBoundingClientRect();"
            " return [[1, 1], [r.width - 1, 1], [r.width / 2, r.height / 2], [1, r.height - 1], [r.width - 1, r.height - 1]]"
            ".filter(([x, y]) => e.contains(document.elementFromPoint(r.x + x, r.y + y))).length; })()"
        )
        # Its corners are round: the middle and at least what lies between them.
        assert light >= 1, f"the light at the house is in reach ({name}): {light}"
        return at


def stone(world):
    """A row on the map puts T3 on the stone at its full size; a draft, a scroll
    and one page go to the whole window and back, by the key inside T3 and by the
    buttons, and are put away and brought back by the flag. Back leads to the list."""
    [first] = world.begin(("Plan the picnic", LONG))
    world.flag_up()
    world.menu(False)
    world.from_the_list("Plan the picnic", first)
    world.shows("Line 89")
    world.exactly("wide", 685, 503)
    world.still("stone")
    world.keep()
    world.write("Bring the blanket")
    left, top = world.corner()
    x, y = world.middle_in(SCROLLER)
    world.run("xdotool", "mousemove", "--sync", left + round(x), top + round(y))
    world.run("xdotool", "click", "--repeat", 10, "--delay", 60, 4)
    scrolled = world.at_rest(lambda: world.view(f"Math.round(({SCROLLER}).scrollTop)"))
    # What is in sight at the top, by its line: T3 wraps its lines anew in another width.
    line = (
        "(() => { const all = [...document.querySelectorAll('p')].filter((e) => /^Line \\d+/.test(e.textContent)"
        " && e.getBoundingClientRect().top > 60); return all[0]?.textContent.match(/^Line \\d+/)[0] ?? null; })()"
    )
    seen = world.view(line)

    def as_it_was(how, stone=True):
        if stone:
            world.on_the_stone(how)
        else:
            wait(f"the whole window, {how}", lambda: world.views() == "Companion")
            world.shown_now(how)
        same(world.state()["threadId"], first, f"the same conversation, {how}")
        world.kept(f"loaded once, {how}")
        same(world.view("performance.getEntriesByType('navigation').length"), 1, f"one load, {how}")
        same(world.draft(), "Bring the blanket", f"the draft, {how}")
        if stone:
            now = world.at_rest(lambda: world.view(f"Math.round(({SCROLLER}).scrollTop)"))
            print(f"  {how}: scrolled to {now} of {scrolled}, {world.view(line)} of {seen}")
            return now
        return None

    # The key inside T3: there and back, and the keyboard stays in it.
    world.press_in(world.COMPOSER)
    world.key("shift+F11")
    as_it_was("by the key to the whole window", stone=False)
    same(world.text(SHRINK).split("\n")[0], "Shrink to stone", "the button says where to")
    wait("the keyboard stayed in T3", world.in_view, 8)
    world.key("shift+F11")
    as_it_was("by the key, back")
    wait("the keyboard stayed in T3 on the stone", world.in_view, 8)
    world.exactly("after the key", 685, 503)

    # The buttons.
    world.tap(world.one(FILL))
    as_it_was("by the button to the whole window", stone=False)
    world.tap(world.one(SHRINK))
    as_it_was("by the button, back")
    world.still("back-on-the-stone")

    # Away and back by the flag; one step back leads to the list it was opened from.
    world.tap(world.one(AWAY))
    world.hidden_now("it is put away")
    wait("the map under it stands", lambda: not world.own(STANDS))
    world.still("put-away")
    world.tap(world.one(f"{world.FLAG} .place-go"))
    as_it_was("by the flag")
    # F6 is the way out, Escape the way to the map.
    world.press_in(world.COMPOSER)
    world.key("F6")
    wait("F6: the stone's bar", lambda: world.own(f"document.hasFocus() && document.activeElement?.closest('{BAR}') !== null"))
    world.still("bar-with-the-keyboard")
    world.key("Escape")
    world.hidden_now("Escape on the bar")
    wait("the map stands", lambda: not world.own(STANDS))
    world.kept("all of it on one page")

    # From the list: one Back leads there.
    world.from_the_list("Plan the picnic", first)
    world.key("F6")
    wait("the bar", lambda: world.own("document.hasFocus()"))
    world.key("alt+Left")
    wait("Back: Companion's list", lambda: world.text(".place-stone-title") == "Companion", 15)
    world.hidden_now("Back")


def stone_menu(world):
    """The same size of window with keeper's menu open beside the map."""
    [first] = world.begin(PICNIC)
    world.go("River")
    world.menu(True)
    world.from_the_list("Plan the picnic", first)
    world.exactly("menu", 648, 503)
    world.still("menu")


def stone_covered(world):
    """What keeper lays over the stone hides T3 for as long as it is there: the
    search, its answer and a dialog; what opens beside it leaves it there."""
    [first] = world.begin(PICNIC)
    world.from_the_list("Plan the picnic", first)
    world.keep()
    world.write("Bring the blanket")
    world.key("F6")
    wait("the bar", lambda: world.own("document.hasFocus()"))

    def back(name):
        world.on_the_stone(f"after {name}")
        world.kept(name)
        assert "Bring the blanket" in world.draft(), f"the draft, after {name}"

    def over(name, opens, stands, closes):
        opens()
        wait(f"{name} is there", lambda: world.own(f"Boolean({stands})"), 10)
        # What stands beside T3 leaves it where it is.
        lies = world.at_rest(lambda: world.own(
            f"(() => {{ const t = {stands}.getBoundingClientRect(), s = document"
            ".querySelector('[data-slot=companion-inside]').getBoundingClientRect();"
            " return t.left < s.right && t.right > s.left && t.top < s.bottom && t.bottom > s.top; })()"
        ))
        print(f"  {name}: over T3 {lies}")
        if lies:
            world.hidden_now(name)
        else:
            same(world.on_screen(), True, f"T3 stays beside {name}")
        world.still(name)
        closes()
        wait(f"{name} is gone", lambda: not world.own(f"Boolean({stands})"), 10)
        back(name)

    over("search", lambda: world.tap(world.named("Search Atlas") + " ?? document.querySelector('.journey-search button, .journey-search input')"),
         "document.querySelector('.journey-plane[data-sunk]')", lambda: world.key("Escape"))
    over("options", lambda: world.tap(world.named("Options")), "document.querySelector('[role=menu]')", lambda: world.key("Escape"))
    over("palette", lambda: world.key("alt+n"), "document.querySelector('[role=dialog]')", lambda: world.key("Escape"))

    # An answer takes the stone; without it T3 is there again.
    world.tap("document.querySelector('.journey-search button, .journey-search input')")
    time.sleep(0.4)
    world.type("Boat 07")
    world.key("Return")
    answer = "document.querySelector('[data-search-answer]')"
    wait("the answer", lambda: world.own(f"Boolean({answer})"), 20)
    world.hidden_now("the answer")
    world.still("answer")
    # One step at a time, and none too many: the next one would lead off the stone.
    for _ in range(4):
        if world.own(f"{STANDS} && !document.querySelector('.journey-plane[data-sunk]')"):
            break
        world.key("Escape")
        time.sleep(0.6)
    back("the answer")


def stone_small(world):
    """The window shrinks and grows: T3 is never shown as a phone's page, and the
    stone says why with one button."""
    [first] = world.begin(PICNIC)
    world.go("River")
    world.menu(False)
    world.from_the_list("Plan the picnic", first)
    world.keep()
    world.view("(window.least = innerWidth, addEventListener('resize', () => { window.least = Math.min(least, innerWidth); }), 1)")
    world.resize(1100, 910)
    world.hidden_now("too little room")
    wait("the stone says so", lambda: "no room for the conversation" in (world.slot_says() or ""), 8)
    world.still("small")
    world.resize(1416, 910)
    world.on_the_stone("the window is wide again")
    world.exactly("again", 685, 503)
    same(world.view("window.least") >= 640, True, "it was never narrower than 640 px")
    world.resize(1100, 910)
    wait("the stone says so", lambda: "no room for the conversation" in (world.slot_says() or ""), 8)
    world.tap("[...document.querySelectorAll('[data-slot=companion-inside] button')].find((e) => e.textContent.trim() === 'Full screen')")
    wait("the whole window", lambda: world.views() == "Companion")
    world.shown_now("the whole window")
    world.kept()


def stone_back(world):
    """A step back brings the conversation that stood there."""
    first, second = world.begin(PICNIC, GARDEN)
    world.from_the_list("Plan the picnic", first)
    world.keep()
    world.shows("Pack the sandwiches.")
    world.key("F6")
    wait("the bar", lambda: world.own("document.hasFocus()"))
    world.from_the_list("Water the garden", second)
    world.shows("The tomatoes first.")
    world.key("F6")
    wait("the bar", lambda: world.own("document.hasFocus()"))
    world.key("alt+Left")
    wait("Back: the list", lambda: world.text(".place-stone-title") == "Companion", 15)
    world.key("alt+Left")
    wait("Back: the stone", lambda: world.own(STANDS), 15)
    world.state("ready", threadId=first, within=20)
    world.on_the_stone("a step back")
    world.shows("Pack the sandwiches.")
    world.kept("one page all the while")
    world.still("back")


def stone_away(world):
    """Put away it stays away: from Files, from the whole window and back, the map
    stands where the person left it, until the flag brings the conversation."""
    [first] = world.begin(PICNIC)
    world.flag_up()
    world.from_the_list("Plan the picnic", first)
    world.keep()
    world.tap(world.one(AWAY))
    world.hidden_now("put away")
    wait("the map under it", lambda: not world.own(STANDS))
    under = world.at_rest(lambda: world.own(MAP))

    def stays(how):
        wait(f"the map is there, {how}", lambda: world.own(MAP) == under, 15)
        time.sleep(3)
        same([world.own(MAP), world.own(STANDS), world.on_screen()], [under, False, False], how)

    world.go("Files")
    wait("Files", lambda: world.views() == "Files")
    world.go("River")
    stays("from Files")
    world.key("shift+F11")
    wait("the whole window", lambda: world.views() == "Companion")
    world.shown_now("the whole window")
    same(world.text(SHRINK).split("\n")[0], "Shrink to map", "the button")
    world.tap(world.one(SHRINK))
    stays("from the whole window")
    world.still("away")
    world.tap(world.one(f"{world.FLAG} .place-go"))
    world.shown_now("by the flag")
    world.kept()


def stone_hears(world):
    """T3's own dictation on the stone: keeper asks for the microphone once, and T3
    hears on the stone and in the whole window, and nothing while put away."""
    [first] = world.begin(PICNIC)
    world.from_the_list("Plan the picnic", first)
    speak = "document.querySelector('button[aria-label=\"Start voice input\"]')"
    question = "Let T3 Code use the microphone\\?"
    # Every stream T3 asks for is noted, with what becomes of its sound: on the prototype, for WebKit
    # makes `navigator.mediaDevices` anew when nobody holds it.
    world.view(
        "(() => { const all = window.sounds = [], proto = MediaDevices.prototype, was = proto.getUserMedia;"
        " proto.getUserMedia = async function (...a) { const s = await was.apply(this, a), track = s.getAudioTracks()[0];"
        " const one = { track, was: [] }; for (const n of ['mute', 'unmute', 'ended']) track.addEventListener(n, () => one.was.push(n));"
        " all.push(one); return s; }; return 1; })()"
    )
    wait("T3 offers its microphone", lambda: world.view(f"Boolean({speak})"), 20)
    world.press_in(speak)
    labels = (
        "[...document.querySelectorAll('button[aria-label], [role=dialog] h2, [role=status]')]"
        ".map((e) => e.getAttribute('aria-label') ?? e.textContent.trim()).filter((t) => /voice|record|model|transcri/i.test(t))"
    )
    asked = wait("keeper asks, or T3 says what it lacks",
                 lambda: world.windows(question) and "keeper" or world.view(f"{labels}.length > 1") and "T3", 20)
    print(f"  T3's own button: {asked}; T3 says {world.view(labels)}")
    world.still("dictation")
    if asked == "T3":
        # Without a model on its server T3 records nothing yet: its page asks as T3's button would.
        world.key("Escape")
        time.sleep(1.5)
        world.view("(navigator.mediaDevices.getUserMedia({ audio: true }).then(() => 1, (e) => window.refused = String(e)), 1)")
        wait("keeper asks", lambda: world.windows(question))
    world.run("xdotool", "windowactivate", "--sync", world.windows(question)[-1])
    time.sleep(0.5)
    world.shot("asks")
    world.key("Tab", "Return")
    hears = lambda: world.view("[sounds.at(-1)?.track.readyState, sounds.at(-1)?.track.muted]") == ["live", False]
    wait("the person's answer", lambda: world.view("window.refused ?? (sounds.length > 0 && 'given')"), 10)
    same(world.view("window.refused ?? 'given'"), "given", "what the person answered")
    wait("it hears on the stone", hears, 10)
    world.press_in(world.COMPOSER)
    world.key("shift+F11")
    world.shown_now("the whole window")
    wait("it hears in the whole window", hears, 6)
    world.key("shift+F11")
    world.on_the_stone("back")
    wait("it hears on the stone again", hears, 6)
    world.tap(world.one(AWAY))
    world.hidden_now("put away")
    wait("it hears nothing", lambda: world.view("sounds.at(-1).track.muted") is True, 6)
    same("ended" in world.view("sounds.at(-1).was"), False, "and never ended")
    same(world.windows(question), [], "it was asked once")


TIDE_NODE = node_id(21)
TIDE_TITLE = "Tide tables for the winter"
TIDE_LINK = f"keeper://d/{DRIVE}/node/{TIDE_NODE}"
TIDE_CANARY = "CANARY_TIDE_CONTENT_NEVER_IN_DRAFT_9471"
FILES_ROOT = node_id(5001)
ALT_ROOT = node_id(5002)
SESSIONS_DIR = node_id(5003)
TIDE_ENTRY = node_id(5004)
ALT_TIDE_ENTRY = node_id(5005)
ALT_TIDE_NODE = node_id(22)
ALT_TIDE_TITLE = "Alt harbor tide notes"
ALT_ROOT_NODE = node_id(23)
MOORINGS_ENTRY = node_id(5006)
SESSION = node_id(7001)
LINKED_OTHERS_SWITCH = "Show conversations of my other machines"
ABOUT_POLL_INTERVAL_S = 0.30
ABOUT_COOLDOWN_WINDOW_MS = 250


class _Discovers:
    """The drives' server as far as keeper needs one to bind a folder to a drive and to
    save into it: it says that this device's token opens `harbor`, and nothing else. All
    other routes answer 503, so no row and no file ever comes from it or goes to it: what
    is on the map is what `seed_drive` wrote. `Discovers` of keeper-daemon's tests is
    the same."""

    def __init__(self):
        entry = {"name": DRIVE, "mount": f"/{DRIVE}", "kind": "personal", "display_name": DRIVE}
        found = {"actorId": ACTOR, "clientId": "c1", "databases": [entry | {"files_writes": "open"}]}

        class Answers(BaseHTTPRequestHandler):
            def answer(self):
                self.rfile.read(int(self.headers.get("content-length") or 0))
                opens = (self.command, self.path) == ("GET", "/databases")
                known = self.headers.get("authorization") == "Bearer keeper-test"
                code = (200 if known else 401) if opens else 503
                said = json.dumps(found if code == 200 else {"code": "unavailable", "message": "a test"}).encode()
                self.send_response(code)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(said)))
                self.end_headers()
                self.wfile.write(said)

            do_GET = do_POST = do_PUT = do_DELETE = answer

            def log_message(self, *_):
                """Nothing: it is asked again and again."""

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Answers)
        self._server.daemon_threads = True
        self.origin = f"http://127.0.0.1:{self._server.server_port}"
        threading.Thread(target=self._server.serve_forever, daemon=True).start()

    def stop(self):
        self._server.shutdown()
        self._server.server_close()


class _LoopbackSpy:
    """Loopback TCP forwarder in front of a linked synthetic T3 server that buffers
    HTTP/1.x request headers across TCP chunk boundaries until `\\r\\n\\r\\n` before
    matching request lines, counting any remote `/transcript` HTTP requests while
    forwarding HTTP and WebSocket frames."""

    _REQ_LINE = re.compile(rb"^(?:GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS)\s+(\S+)\s+HTTP/1\.[01]$")

    def __init__(self, target_port):
        self.target_port = target_port
        self.port = free_port()
        self.origin = f"http://127.0.0.1:{self.port}"
        self.transcript_calls = 0
        self.requests = []
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._server.bind(("127.0.0.1", self.port))
        self._server.listen(32)
        self._server.settimeout(0.25)
        self._thread = threading.Thread(target=self._accept_loop, daemon=True)
        self._thread.start()

    def reset(self):
        with self._lock:
            self.transcript_calls = 0
            self.requests.clear()

    def self_check(self):
        """Synthetic split-request control: prove a `/transcript` request line split
        across multiple TCP chunks is deterministically detected, then reset baseline."""
        with self._lock:
            before = self.transcript_calls
        probe = socket.create_connection(("127.0.0.1", self.port), timeout=5)
        try:
            parts = [
                b"GET /api/orchestration/",
                b"threads/synthetic-split-probe/",
                b"transcript",
                b" HTTP/1.1\r\n",
                b"Host: 127.0.0.1\r\n",
                b"Connection: close\r\n",
                b"\r\n",
            ]
            for part in parts:
                probe.sendall(part)
                time.sleep(0.01)
            probe.settimeout(2)
            try:
                probe.recv(4096)
            except OSError:
                pass
        finally:
            probe.close()

        def observed():
            with self._lock:
                return self.transcript_calls == before + 1 and any(
                    "/threads/synthetic-split-probe/transcript" in path for path in self.requests
                )

        wait("loopback spy detects split /transcript HTTP control request", observed, 5, 0.05)
        self.reset()
        same(self.transcript_calls, 0, "loopback spy baseline reset after self-check")

    def _accept_loop(self):
        while not self._stop.is_set():
            try:
                client, _ = self._server.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            threading.Thread(target=self._bridge, args=(client,), daemon=True).start()

    def _bridge(self, client):
        upstream = None
        buf = bytearray()
        upgraded = False
        skip_body = 0
        try:
            upstream = socket.create_connection(("127.0.0.1", self.target_port), timeout=5)
            sockets = [client, upstream]
            while not self._stop.is_set():
                readable, _, _ = select.select(sockets, [], [], 0.25)
                if not readable:
                    continue
                for sock in readable:
                    chunk = sock.recv(65536)
                    if not chunk:
                        return
                    if sock is client:
                        if not upgraded:
                            buf.extend(chunk)
                            while True:
                                if skip_body > 0:
                                    if len(buf) < skip_body:
                                        skip_body -= len(buf)
                                        buf.clear()
                                        break
                                    del buf[:skip_body]
                                    skip_body = 0
                                end = buf.find(b"\r\n\r\n")
                                if end < 0:
                                    break
                                head = bytes(buf[:end])
                                del buf[: end + 4]
                                lines = head.split(b"\r\n")
                                if not lines:
                                    continue
                                match = self._REQ_LINE.match(lines[0])
                                if match is not None:
                                    path = match.group(1).decode("latin1", errors="replace")
                                    with self._lock:
                                        self.requests.append(path)
                                        if "/transcript" in path:
                                            self.transcript_calls += 1
                                content_len = 0
                                for hdr in lines[1:]:
                                    low = hdr.lower()
                                    if low.startswith(b"upgrade:") and b"websocket" in low:
                                        upgraded = True
                                    elif low.startswith(b"content-length:"):
                                        try:
                                            content_len = max(0, int(hdr.split(b":", 1)[1].strip()))
                                        except ValueError:
                                            content_len = 0
                                if upgraded:
                                    buf.clear()
                                    break
                                skip_body = content_len
                        upstream.sendall(chunk)
                    else:
                        client.sendall(chunk)
        except OSError:
            pass
        finally:
            for sock in (client, upstream):
                if sock is not None:
                    try:
                        sock.close()
                    except OSError:
                        pass

    def stop(self):
        self._stop.set()
        try:
            self._server.close()
        except OSError:
            pass


def _file_entry_row(entry_id, drive_name, parent_id, name, kind, content_bytes=None, media_type=None):
    content_id = None
    size = None
    if content_bytes is not None:
        content_id = f"sha256:{hashlib.sha256(content_bytes).hexdigest()}"
        size = len(content_bytes)
    return [
        "files_entries",
        {
            "id": entry_id,
            "domain": DRIVE,
            "drive_key": f"{DRIVE}/{drive_name}",
            "parent_id": parent_id,
            "name": name,
            "name_fold": name.lower(),
            "kind": kind,
            "content_id": content_id,
            "size": size,
            "media_type": media_type,
            "mtime_ms": 1,
            "mode": "normal",
            "revision": "1",
            "lifecycle": "live",
            "created_event_id": "e",
            "updated_event_id": "e",
            "updated_seq": "1",
            "author_actor": "server",
            "author_client": "server",
        },
    ]


def _is_busy_error(error):
    return (
        isinstance(error, dict)
        and error.get("code") == "REFUSED"
        and error.get("reason") == "neighbours_busy"
    )


def _assert_forced_cooldown_busy(said, context=""):
    """Require an immediate follow-up `companion.about_node` call inside the 250 ms
    cooldown window to fail specifically with `REFUSED / neighbours_busy`."""
    suffix = f" ({context})" if context else ""
    assert isinstance(said, dict) and "error" in said, (
        f"forced cooldown follow-up must return REFUSED/neighbours_busy, got{suffix}: {said!r}"
    )
    assert _is_busy_error(said["error"]), (
        f"forced cooldown follow-up returned unexpected error{suffix}: {said['error']!r}"
    )


def _classify_forced_cooldown_sample(res, window_ms=ABOUT_COOLDOWN_WINDOW_MS):
    """Classify one back-to-back `companion.about_node` pair sample using the
    whole-pair elapsed duration (`pairMs`, from before call 1 through completion
    of call 2) against `window_ms` (250 ms).

    Returns `"busy"` only when call 1 succeeded and call 2 returned
    `REFUSED / neighbours_busy` strictly inside `window_ms` (`pairMs < window_ms`).
    Returns `"inconclusive"` (retryable within the caller's deadline) when call 1
    hit pre-existing `REFUSED / neighbours_busy`, or when `pairMs >= window_ms`
    and call 2 did not fail with an unexpected error.
    Raises `AssertionError` immediately on any unexpected error (regardless of
    timing), any malformed payload/timing, or any in-window success (`pairMs < window_ms`).
    """
    assert isinstance(res, dict) and isinstance(res.get("first"), dict), (
        f"forced cooldown probe did not answer: {res!r}"
    )
    first = res["first"]
    if "error" in first:
        if _is_busy_error(first["error"]):
            return "inconclusive"
        raise AssertionError(
            f"forced cooldown first call failed unexpectedly: {first['error']!r}"
        )
    assert "value" in first, f"forced cooldown first call missing value/error: {res!r}"

    second = res.get("second")
    assert isinstance(second, dict) and ("error" in second or "value" in second), (
        f"forced cooldown follow-up missing value/error: {res!r}"
    )
    first_ms = res.get("firstMs")
    second_ms = res.get("secondMs")
    pair_ms = res.get("pairMs")
    for label, val in (("firstMs", first_ms), ("secondMs", second_ms), ("pairMs", pair_ms)):
        assert (
            isinstance(val, (int, float))
            and not isinstance(val, bool)
            and math.isfinite(val)
            and val >= 0
        ), f"forced cooldown invalid timing {label}={val!r}: {res!r}"
    assert pair_ms + 1e-6 >= first_ms and pair_ms + 1e-6 >= second_ms, (
        f"forced cooldown inconsistent timings "
        f"(firstMs={first_ms}, secondMs={second_ms}, pairMs={pair_ms}): {res!r}"
    )

    if "error" in second:
        if not _is_busy_error(second["error"]):
            raise AssertionError(
                f"forced cooldown follow-up returned unexpected error "
                f"(firstMs={first_ms:.1f}, secondMs={second_ms:.1f}, pairMs={pair_ms:.1f}): "
                f"{second['error']!r}"
            )
        if pair_ms < window_ms:
            return "busy"
        return "inconclusive"

    if pair_ms < window_ms:
        raise AssertionError(
            f"forced cooldown follow-up succeeded inside {window_ms} ms window "
            f"(firstMs={first_ms:.1f}, secondMs={second_ms:.1f}, pairMs={pair_ms:.1f}): "
            f"{second!r}"
        )
    return "inconclusive"


def _require_visible_composer_text(state, how):
    """Require a present, visible, editable composer returning a concrete string
    (never None). Fails immediately on disappearance instead of coercing to ''."""
    assert isinstance(state, dict), f"composer state unavailable ({how}): {state!r}"
    assert state.get("present") is True, f"composer element missing ({how}): {state!r}"
    assert state.get("visible") is True, f"composer element hidden ({how}): {state!r}"
    assert state.get("editable") is True, f"composer element not editable ({how}): {state!r}"
    text = state.get("text")
    assert isinstance(text, str), f"composer text missing/None ({how}): {state!r}"
    return text.replace("\r\n", "\n")


def _assert_composer_cleared(state, how):
    """Require the visible editable composer to be present and empty (non-None '')."""
    text = _require_visible_composer_text(state, how)
    normalized = text.strip()
    assert normalized == "", f"composer not empty after clear ({how}): {text!r}"
    return normalized


def _assert_composer_caret_at_end(caret_state, expected_line, how):
    """Verify the visible editable composer is focused with a collapsed caret placed
    at the very end of its content (nothing after the caret, and the intact subject
    line strictly before the caret)."""
    assert isinstance(caret_state, dict), f"composer caret state unavailable ({how}): {caret_state!r}"
    assert caret_state.get("present") is True, f"composer missing for caret ({how}): {caret_state!r}"
    assert caret_state.get("visible") is True, f"composer hidden for caret ({how}): {caret_state!r}"
    assert caret_state.get("editable") is True, f"composer not editable for caret ({how}): {caret_state!r}"
    assert caret_state.get("focused") is True, f"composer not focused for caret ({how}): {caret_state!r}"
    assert caret_state.get("collapsed") is True, f"composer selection not collapsed ({how}): {caret_state!r}"
    assert caret_state.get("atEnd") is True, f"composer caret not at end ({how}): {caret_state!r}"
    after_text = caret_state.get("afterText")
    assert after_text == "", f"composer has text after caret ({how}): {after_text!r}"
    before_text = caret_state.get("beforeText")
    assert isinstance(before_text, str), f"composer beforeText missing ({how}): {caret_state!r}"
    assert expected_line in before_text.replace("\r\n", "\n"), (
        f"composer caret is not after intact subject line {expected_line!r} ({how}): {before_text!r}"
    )


def _assert_composer_prefix_and_body(state, expected_line, expected_body, how, canary=None, behind=False):
    """Before Send, verify the visible editable composer still starts with the exact
    intact canonical subject line followed by a blank line separator, and carries
    the appended body text cleanly after it; with `behind`, that the body stands right
    behind the line's colon, and that there is nothing else."""
    assert isinstance(expected_line, str) and expected_line != "" and "\n" not in expected_line, (
        f"invalid expected_line ({how}): {expected_line!r}"
    )
    assert isinstance(expected_body, str) and expected_body.strip() != "", (
        f"invalid expected_body ({how}): {expected_body!r}"
    )
    text = _require_visible_composer_text(state, how)
    if canary is not None:
        assert canary not in text, f"content canary leaked into composer ({how}): {text!r}"
    if behind:
        same(text.rstrip("\n"), f"{expected_line}{expected_body}", f"the line with the text right behind it ({how})")
        return text
    lines = text.split("\n")
    assert len(lines) >= 3 and lines[0] == expected_line, (
        f"composer first line corrupted or split ({how}): expected {expected_line!r}, got {lines[0] if lines else None!r} in {text!r}"
    )
    assert lines[1] == "", (
        f"composer missing blank separator line after subject ({how}): {text!r}"
    )
    remainder = text[len(expected_line) + 2 :]
    assert expected_body in remainder and remainder.strip() == expected_body.strip(), (
        f"composer body missing or mismatched after subject ({how}): expected {expected_body!r}, got {remainder!r} in {text!r}"
    )
    return text


def _assert_held_enter_still_closed(state, how):
    """While Return is held down (before keyup), assert that no conversation stone
    or stone bar has opened, keeper stayed on the map, T3 is not shown or focused,
    and no new draft has been populated in the composer."""
    assert isinstance(state, dict), f"held-Enter observation unavailable ({how}): {state!r}"
    assert state.get("stands") is False, (
        f"conversation stone opened while Return was still held ({how}): {state!r}"
    )
    assert state.get("bar_visible") is False, (
        f"stone bar became visible while Return was still held ({how}): {state!r}"
    )
    assert state.get("views") in ("River", "Atlas"), (
        f"keeper left map view while Return was still held ({how}): {state!r}"
    )
    assert state.get("on_screen") is False, (
        f"T3 view became visible while Return was still held ({how}): {state!r}"
    )
    assert state.get("in_view") is False, (
        f"focus entered T3 while Return was still held ({how}): {state!r}"
    )
    composer_text = state.get("composer_text")
    assert isinstance(composer_text, str) and composer_text.strip() == "", (
        f"new draft populated in composer while Return was still held ({how}): {state!r}"
    )


def _assert_reopened_local_thread(
    state,
    body_text,
    *,
    expected_thread,
    expected_env,
    expected_text,
    forbidden_texts=(),
    expected_place="inside",
    how="reopen",
):
    """Verify the native view navigated to the exact local conversation (`state='ready'`,
    matching `threadId`, `environmentId`, and `place`), shows the local thread body,
    and shows none of the prior/decoy thread texts."""
    assert isinstance(state, dict), f"reopen state unavailable ({how}): {state!r}"
    assert state.get("state") == "ready", f"reopened view not ready ({how}): {state!r}"
    assert state.get("threadId") == expected_thread, (
        f"reopened wrong threadId ({how}): got {state.get('threadId')!r}, expected {expected_thread!r}"
    )
    assert state.get("environmentId") == expected_env, (
        f"reopened wrong environmentId ({how}): got {state.get('environmentId')!r}, expected {expected_env!r}"
    )
    assert state.get("place") == expected_place, (
        f"reopened wrong place ({how}): got {state.get('place')!r}, expected {expected_place!r}"
    )
    assert isinstance(body_text, str), f"reopened body text missing ({how}): {body_text!r}"
    assert expected_text in body_text, (
        f"reopened view missing local text {expected_text!r} ({how})"
    )
    for forbidden in forbidden_texts:
        assert forbidden not in body_text, (
            f"reopened view unexpectedly shows forbidden text {forbidden!r} ({how})"
        )


def _extract_view_extra(view):
    """Extract the `okf:extra` object from a `graph.view_node` payload."""
    props = view.get("properties") if isinstance(view, dict) else None
    if not isinstance(props, list):
        return None
    for prop in props:
        if isinstance(prop, dict) and prop.get("key") == "okf:extra":
            val = prop.get("value")
            if isinstance(val, dict):
                return val
    return None


def _assert_ingested_chat_log_metadata(
    view,
    *,
    label,
    expected_env,
    expected_thread,
    expected_about,
    expected_entry_id,
    expected_rel_path,
    expected_project=None,
    expected_drive_key=None,
    replica_binding=None,
):
    """Non-vacuously verify an ingested saved Chat Log Resource returned by
    `graph.view_node` carries a complete valid saved triple (`t3_environment`,
    non-empty `t3_project`, `t3_thread`), exact canonical `t3_about`, and an
    active internal physical file binding on the expected drive."""
    assert isinstance(view, dict), f"{label}: graph.view_node returned non-dict: {view!r}"
    assert view.get("ok") is True, f"{label}: graph.view_node not ok: {view!r}"
    assert view.get("lifecycle") == "active", f"{label}: expected active lifecycle: {view!r}"
    node = view.get("node")
    assert isinstance(node, dict) and node.get("kind") == "Resource", (
        f"{label}: expected active Resource node: {view!r}"
    )

    extra = _extract_view_extra(view)
    assert isinstance(extra, dict), f"{label}: missing okf:extra properties: {view!r}"

    t3_env = extra.get("t3_environment")
    assert isinstance(t3_env, str) and t3_env == expected_env, (
        f"{label}: expected t3_environment={expected_env!r}, got {t3_env!r}"
    )
    t3_project = extra.get("t3_project")
    assert isinstance(t3_project, str) and t3_project.strip() != "", (
        f"{label}: missing or empty t3_project: {t3_project!r}"
    )
    if expected_project is not None:
        assert t3_project == expected_project, (
            f"{label}: expected t3_project={expected_project!r}, got {t3_project!r}"
        )
    t3_thread = extra.get("t3_thread")
    assert isinstance(t3_thread, str) and t3_thread == expected_thread, (
        f"{label}: expected t3_thread={expected_thread!r}, got {t3_thread!r}"
    )
    t3_about = extra.get("t3_about")
    assert isinstance(t3_about, list) and expected_about in t3_about, (
        f"{label}: missing exact canonical t3_about {expected_about!r} in {t3_about!r}"
    )

    locator = view.get("locator")
    assert isinstance(locator, dict), f"{label}: missing internal file locator: {view!r}"
    assert locator.get("kind") == "internal", f"{label}: expected internal locator: {locator!r}"
    assert locator.get("entry_id") == expected_entry_id, (
        f"{label}: expected locator.entry_id={expected_entry_id!r}, got {locator.get('entry_id')!r}"
    )
    expected_loc = f"files:{DRIVE}/{expected_entry_id}"
    assert locator.get("locator") == expected_loc, (
        f"{label}: expected locator={expected_loc!r}, got {locator.get('locator')!r}"
    )
    assert locator.get("path") == expected_rel_path, (
        f"{label}: expected locator.path={expected_rel_path!r}, got {locator.get('path')!r}"
    )

    if expected_drive_key is not None or replica_binding is not None:
        assert isinstance(replica_binding, dict), (
            f"{label}: missing replica physical drive binding proof: {replica_binding!r}"
        )
        assert replica_binding.get("drive_key") == expected_drive_key, (
            f"{label}: expected drive_key={expected_drive_key!r}, got {replica_binding.get('drive_key')!r}"
        )
        assert replica_binding.get("lifecycle") == "live", (
            f"{label}: expected live files_entries binding: {replica_binding!r}"
        )
        assert (
            replica_binding.get("ref_node_id") == node.get("id")
            and replica_binding.get("ref_node_kind") == "Resource"
        ), f"{label}: expected active kg_file_refs Resource binding: {replica_binding!r}"

    return t3_project


def self_check_about_helpers():
    """Fast negative self-check verifying that missing/hidden/non-empty composer
    states, stripped wrong-drive decoy metadata, and non-busy cooldown answers
    all fail deterministically instead of passing vacuously."""

    def must_fail(name, fn):
        try:
            fn()
        except AssertionError:
            return
        raise AssertionError(f"self_check_about_helpers: {name} unexpectedly passed")

    # 1. Composer checks must fail when composer is missing, None, hidden, non-editable, or non-empty.
    must_fail("composer missing", lambda: _assert_composer_cleared({"present": False, "visible": False, "editable": False, "text": None}, "neg"))
    must_fail("composer state None", lambda: _assert_composer_cleared(None, "neg"))
    must_fail("composer text None", lambda: _assert_composer_cleared({"present": True, "visible": True, "editable": True, "text": None}, "neg"))
    must_fail("composer hidden", lambda: _assert_composer_cleared({"present": True, "visible": False, "editable": True, "text": ""}, "neg"))
    must_fail("composer non-editable", lambda: _assert_composer_cleared({"present": True, "visible": True, "editable": False, "text": ""}, "neg"))
    must_fail("composer still populated", lambda: _assert_composer_cleared({"present": True, "visible": True, "editable": True, "text": 'About "Tide":\n'}, "neg"))
    same(_assert_composer_cleared({"present": True, "visible": True, "editable": True, "text": ""}, "pos"), "", "present empty composer passes")
    same(_assert_composer_cleared({"present": True, "visible": True, "editable": True, "text": "\n"}, "pos"), "", "present empty contenteditable newline passes")

    # 2. Wrong-drive decoy metadata validator must pass for complete metadata and fail if any field is stripped.
    entry_id = node_id(6010)
    rel_path = "60-sessions/active/wrong-drive/conversations/wrong-drive-chat.md"
    node_val = node_id(7010)

    def valid_view():
        return {
            "ok": True,
            "lifecycle": "active",
            "node": {"id": node_val, "kind": "Resource", "title": "Wrong drive chat"},
            "properties": [
                {
                    "key": "okf:extra",
                    "value": {
                        "t3_environment": "env-local",
                        "t3_project": "proj-harbor",
                        "t3_thread": "thr-1-wrong-drive",
                        "t3_about": [TIDE_LINK],
                    },
                }
            ],
            "locator": {
                "kind": "internal",
                "entry_id": entry_id,
                "locator": f"files:{DRIVE}/{entry_id}",
                "path": rel_path,
            },
        }

    def valid_binding():
        return {
            "drive_key": f"{DRIVE}/alt",
            "lifecycle": "live",
            "ref_node_id": node_val,
            "ref_node_kind": "Resource",
        }

    def check_meta(view, binding):
        return _assert_ingested_chat_log_metadata(
            view,
            label="self-check",
            expected_env="env-local",
            expected_project="proj-harbor",
            expected_thread="thr-1-wrong-drive",
            expected_about=TIDE_LINK,
            expected_entry_id=entry_id,
            expected_rel_path=rel_path,
            expected_drive_key=f"{DRIVE}/alt",
            replica_binding=binding,
        )

    same(check_meta(valid_view(), valid_binding()), "proj-harbor", "complete wrong-drive metadata passes")

    for stripped_key in ("t3_environment", "t3_project", "t3_thread", "t3_about"):
        broken = valid_view()
        del broken["properties"][0]["value"][stripped_key]
        must_fail(f"stripped {stripped_key}", lambda b=broken: check_meta(b, valid_binding()))

    wrong_uri = valid_view()
    wrong_uri["properties"][0]["value"]["t3_about"] = [f"keeper://d/{DRIVE}/node/{ALT_TIDE_NODE}"]
    must_fail("wrong t3_about URI", lambda: check_meta(wrong_uri, valid_binding()))

    no_locator = valid_view()
    no_locator["locator"] = None
    must_fail("missing locator", lambda: check_meta(no_locator, valid_binding()))

    wrong_drive = valid_binding()
    wrong_drive["drive_key"] = f"{DRIVE}/files"
    must_fail("wrong drive_key", lambda: check_meta(valid_view(), wrong_drive))

    dead_binding = valid_binding()
    dead_binding["lifecycle"] = "deleted"
    must_fail("non-live file binding", lambda: check_meta(valid_view(), dead_binding))

    # 3. Composer caret-at-end and prefix+body validators must reject mid-line splits,
    # missing blank separators, missing/corrupted bodies, and canary leaks.
    expected_line = f'About "{TIDE_TITLE}" ({TIDE_LINK}):'
    body = "SAY: Checked winter tides."
    valid_caret = {
        "present": True,
        "visible": True,
        "editable": True,
        "focused": True,
        "collapsed": True,
        "atEnd": True,
        "beforeText": expected_line,
        "afterText": "",
        "text": f"{expected_line}\n\n",
    }
    _assert_composer_caret_at_end(valid_caret, expected_line, "pos caret")
    must_fail("caret mid-subject", lambda: _assert_composer_caret_at_end(valid_caret | {"atEnd": False, "beforeText": 'About "Tide', "afterText": ' tables"'}, expected_line, "neg"))
    must_fail("caret unfocused", lambda: _assert_composer_caret_at_end(valid_caret | {"focused": False}, expected_line, "neg"))
    must_fail("caret non-collapsed", lambda: _assert_composer_caret_at_end(valid_caret | {"collapsed": False}, expected_line, "neg"))
    must_fail("caret before subject", lambda: _assert_composer_caret_at_end(valid_caret | {"beforeText": ""}, expected_line, "neg"))

    def composer_of(text):
        return {"present": True, "visible": True, "editable": True, "text": text}

    same(
        _assert_composer_prefix_and_body(composer_of(f"{expected_line}\n\n{body}"), expected_line, body, "pos lf", canary=TIDE_CANARY),
        f"{expected_line}\n\n{body}",
        "valid intact subject + blank line + body passes",
    )
    same(
        _assert_composer_prefix_and_body(composer_of(f"{expected_line}\r\n\r\n{body}\r\n"), expected_line, body, "pos crlf", canary=TIDE_CANARY),
        f"{expected_line}\n\n{body}\n",
        "valid CRLF subject + blank line + body passes",
    )
    same(
        _assert_composer_prefix_and_body(composer_of(f"{expected_line}\n\n\n{body}\n"), expected_line, body, "pos extra blank", canary=TIDE_CANARY),
        f"{expected_line}\n\n\n{body}\n",
        "valid subject + extra blank line + body passes",
    )
    behind = f"{expected_line}{body}"
    same(
        _assert_composer_prefix_and_body(composer_of(f"{behind}\n"), expected_line, body, "pos behind", TIDE_CANARY, True),
        f"{behind}\n",
        "text right behind the colon passes where it is meant",
    )
    for what, wrong in (
        ("text split off", f"{expected_line}\n\n{body}"),
        ("text in the middle of the line", f'About "Tide {body}tables for the winter" ({TIDE_LINK}):'),
        ("half of the text", f"{expected_line}SAY: Checked"),
        ("no text", expected_line),
        ("more than the text", f"{behind} and more"),
        ("the file's text", f"{behind} {TIDE_CANARY}"),
    ):
        must_fail(
            f"behind the colon: {what}",
            lambda wrong=wrong: _assert_composer_prefix_and_body(
                composer_of(wrong), expected_line, body, "neg behind", TIDE_CANARY, True
            ),
        )
    must_fail(
        "corrupted split first line",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f'About "Tide {body}tables for the winter" ({TIDE_LINK}):\n\n'),
            expected_line,
            body,
            "neg split",
        ),
    )
    must_fail(
        "body glued onto first line",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}{body}\n\n"),
            expected_line,
            body,
            "neg glued",
        ),
    )
    must_fail(
        "missing blank separator line",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}\n{body}"),
            expected_line,
            body,
            "neg no blank line",
        ),
    )
    must_fail(
        "missing body after subject",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}\n\n"),
            expected_line,
            body,
            "neg missing body",
        ),
    )
    must_fail(
        "whitespace-only body after subject",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}\n\n   \n"),
            expected_line,
            body,
            "neg blank body",
        ),
    )
    must_fail(
        "truncated body",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}\n\nSAY: Checked"),
            expected_line,
            body,
            "neg partial body",
        ),
    )
    must_fail(
        "corrupted trailing subject fragment on body line",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}\n\n{body}):"),
            expected_line,
            body,
            "neg trailing fragment",
        ),
    )
    must_fail(
        "canary leaked into composer",
        lambda: _assert_composer_prefix_and_body(
            composer_of(f"{expected_line}\n\n{body} {TIDE_CANARY}"),
            expected_line,
            body,
            "neg canary",
            canary=TIDE_CANARY,
        ),
    )
    must_fail(
        "hidden composer fails prefix+body check",
        lambda: _assert_composer_prefix_and_body(
            {"present": True, "visible": False, "editable": True, "text": f"{expected_line}\n\n{body}"},
            expected_line,
            body,
            "neg hidden",
        ),
    )

    # 4. Held-Enter pre-release guard must reject any opened stone, visible bar, view change,
    # visible/focused T3 view, or populated draft while Return is still held down.
    closed_held = {
        "stands": False,
        "bar_visible": False,
        "views": "River",
        "on_screen": False,
        "in_view": False,
        "composer_text": "",
    }
    _assert_held_enter_still_closed(closed_held, "pos held")
    must_fail("held Enter opened stone", lambda: _assert_held_enter_still_closed(closed_held | {"stands": True}, "neg"))
    must_fail("held Enter showed bar", lambda: _assert_held_enter_still_closed(closed_held | {"bar_visible": True}, "neg"))
    must_fail("held Enter switched view", lambda: _assert_held_enter_still_closed(closed_held | {"views": "Companion"}, "neg"))
    must_fail("held Enter showed T3", lambda: _assert_held_enter_still_closed(closed_held | {"on_screen": True}, "neg"))
    must_fail("held Enter focused T3", lambda: _assert_held_enter_still_closed(closed_held | {"in_view": True}, "neg"))
    must_fail("held Enter populated draft", lambda: _assert_held_enter_still_closed(closed_held | {"composer_text": f"{expected_line}\n\n"}, "neg"))

    # 5. Reopen verifier must reject reveal-only (wrong threadId / prior text) AND same-ID
    # remote decoy (wrong environmentId / decoy text) AND wrong placement.
    reopen_ok_state = {
        "state": "ready",
        "threadId": "thr-sent-local",
        "environmentId": "env-local",
        "place": "inside",
    }
    _assert_reopened_local_thread(
        reopen_ok_state,
        "Checked winter tides.",
        expected_thread="thr-sent-local",
        expected_env="env-local",
        expected_text="Checked winter tides.",
        forbidden_texts=("Pack the sandwiches.", "Remote decoy should never be fetched."),
        expected_place="inside",
        how="pos reopen",
    )
    must_fail(
        "reveal-only opener stuck on prior threadId",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state | {"threadId": "thr-prior-picnic"},
            "Pack the sandwiches.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            forbidden_texts=("Pack the sandwiches.", "Remote decoy should never be fetched."),
            expected_place="inside",
            how="neg reveal-only",
        ),
    )
    must_fail(
        "reveal-only wrong threadId even with matching text",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state | {"threadId": "thr-prior-picnic"},
            "Checked winter tides.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            forbidden_texts=("Pack the sandwiches.",),
            expected_place="inside",
            how="neg wrong threadId",
        ),
    )
    must_fail(
        "same-ID remote opener wrong environmentId",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state | {"environmentId": "env-remote-birch"},
            "Checked winter tides.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            forbidden_texts=("Pack the sandwiches.", "Remote decoy should never be fetched."),
            expected_place="inside",
            how="neg same-id remote env",
        ),
    )
    must_fail(
        "same-ID remote opener wrong environmentId and decoy text",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state | {"environmentId": "env-remote-birch"},
            "Remote decoy should never be fetched.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            forbidden_texts=("Pack the sandwiches.", "Remote decoy should never be fetched."),
            expected_place="inside",
            how="neg same-id remote decoy",
        ),
    )
    must_fail(
        "reopen wrong place",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state | {"place": "window"},
            "Checked winter tides.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            forbidden_texts=("Pack the sandwiches.",),
            expected_place="inside",
            how="neg wrong place",
        ),
    )
    must_fail(
        "reopen not ready",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state | {"state": "starting"},
            "Checked winter tides.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            expected_place="inside",
            how="neg not ready",
        ),
    )
    must_fail(
        "reopen shows forbidden prior text",
        lambda: _assert_reopened_local_thread(
            reopen_ok_state,
            "Checked winter tides. Pack the sandwiches.",
            expected_thread="thr-sent-local",
            expected_env="env-local",
            expected_text="Checked winter tides.",
            forbidden_texts=("Pack the sandwiches.",),
            expected_place="inside",
            how="neg forbidden text",
        ),
    )

    # 6. Forced cooldown validator must fail immediately on an in-window success or any
    # unexpected error, classify out-of-window slow samples as inconclusive (retryable),
    # and accept an in-window REFUSED / neighbours_busy.
    must_fail("cooldown returned value instead of busy", lambda: _assert_forced_cooldown_busy({"value": {"rows": []}}))
    must_fail("cooldown returned non-busy error", lambda: _assert_forced_cooldown_busy({"error": {"code": "INTERNAL", "reason": "disk"}}))
    _assert_forced_cooldown_busy({"error": {"code": "REFUSED", "reason": "neighbours_busy"}})

    ok_first = {"value": {"rows": []}}
    busy_second = {"error": {"code": "REFUSED", "reason": "neighbours_busy"}}
    ok_second = {"value": {"rows": []}}
    unexpected_err = {"error": {"code": "INTERNAL", "reason": "disk"}}

    same(
        _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 25.0, "second": busy_second, "secondMs": 15.0, "pairMs": 40.0}
        ),
        "busy",
        "in-window REFUSED/neighbours_busy accepted",
    )
    same(
        _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 40.0, "second": ok_second, "secondMs": 220.0, "pairMs": 260.0}
        ),
        "inconclusive",
        "out-of-window success (fast first, slow second crossing 250 ms) is inconclusive",
    )
    same(
        _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 100.0, "second": ok_second, "secondMs": 150.0, "pairMs": 250.0}
        ),
        "inconclusive",
        "exact 250 ms boundary success is inconclusive",
    )
    same(
        _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 40.0, "second": busy_second, "secondMs": 220.0, "pairMs": 260.0}
        ),
        "inconclusive",
        "out-of-window busy sample is inconclusive",
    )
    same(
        _classify_forced_cooldown_sample({"first": busy_second, "firstMs": 12.0}),
        "inconclusive",
        "pre-existing busy on first call is inconclusive",
    )
    must_fail(
        "in-window success fails immediately",
        lambda: _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 25.0, "second": ok_second, "secondMs": 15.0, "pairMs": 40.0}
        ),
    )
    must_fail(
        "near-boundary in-window success (249.5 ms) fails immediately",
        lambda: _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 120.0, "second": ok_second, "secondMs": 129.5, "pairMs": 249.5}
        ),
    )
    must_fail(
        "in-window unexpected error fails immediately",
        lambda: _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 25.0, "second": unexpected_err, "secondMs": 15.0, "pairMs": 40.0}
        ),
    )
    must_fail(
        "out-of-window unexpected error fails immediately instead of retrying",
        lambda: _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 40.0, "second": unexpected_err, "secondMs": 260.0, "pairMs": 300.0}
        ),
    )
    must_fail(
        "unexpected error on first call fails immediately",
        lambda: _classify_forced_cooldown_sample({"first": unexpected_err, "firstMs": 20.0}),
    )
    must_fail(
        "inconsistent pairMs < firstMs fails immediately",
        lambda: _classify_forced_cooldown_sample(
            {"first": ok_first, "firstMs": 50.0, "second": busy_second, "secondMs": 10.0, "pairMs": 30.0}
        ),
    )


class AboutStone(Stone):
    """Isolated synthetic drive with a file-backed Markdown note (carrying a content
    canary), two drives (`files` and `alt`), a sessions folder, and independent
    synthetic T3 server counter queries for `asked_about` and `about_node`."""

    def __init__(self, options):
        super().__init__(options)
        self._read_tokens = {}
        self._http = build_opener(ProxyHandler({}))
        self.drives = _Discovers()
        self.harbor = self.drives.origin
        self.spy = None
        self.far = None
        self._last_about_at = 0.0
        self._next_entry_num = 6000
        self._manifest_entries = {}

    def end(self):
        if self.spy is not None:
            self.spy.stop()
            self.spy = None
        super().end()
        self.drives.stop()

    def _queue_path(self):
        """Where an edit of the map made in keeper's window waits (`keeper_graph::ui::queue_file`)."""
        return self.replica().parent.with_suffix(".graph-queue")

    def _seed_rows(self, rows):
        assert self.seed, "the whole keeper's scenarios need --seed"
        subprocess.run(
            [self.seed, self.replica(), DRIVE, "c1"],
            input=json.dumps(rows),
            text=True,
            check=True,
            env=self.env,
            timeout=60,
        )

    def settle_in(self):
        super().settle_in()
        self.drive_folder = self.home / "harbor-files"
        self.alt_folder = self.home / "harbor-alt"
        (self.drive_folder / "60-sessions").mkdir(parents=True, mode=0o700)
        self.alt_folder.mkdir(parents=True, mode=0o700)
        tide_bytes = f"# {TIDE_TITLE}\n\n{TIDE_CANARY}\n".encode()
        (self.drive_folder / "tide-tables.md").write_bytes(tide_bytes)
        alt_bytes = f"# {ALT_TIDE_TITLE}\n\nAlternate drive content.\n".encode()
        (self.alt_folder / "alt-tide.md").write_bytes(alt_bytes)
        moorings = b"# Moorings\n\nFour of them.\n"
        (self.drive_folder / "moorings.md").write_bytes(moorings)
        # What was read on this device before lies in keeper's cache by its digest: without
        # it the file's viewer has only "not on this device yet" to show.
        read = self.replica().with_suffix(".files") / "cache/sha256"
        read.mkdir(parents=True, mode=0o700)
        for one in (tide_bytes, alt_bytes):
            (read / hashlib.sha256(one).hexdigest()).write_bytes(one)

        who = {"author_actor": "server", "author_client": "server"}
        at = {"created_event_id": "e", "updated_event_id": "e", "lifecycle": "active", "revision": "1"}
        rows = []
        for table, values in drive_rows():
            if table == "kg_nodes" and values["id"] == node_id(1):
                props = json.loads(values["properties"])
                props["okf:directory"] = f"files:{DRIVE}/{FILES_ROOT}"
                values = values | {"properties": json.dumps(props)}
            if table == "kg_nodes" and values["id"] == TIDE_NODE:
                values = values | {
                    "description": TIDE_CANARY,
                    "properties": json.dumps(
                        {"$locator": {"kind": "internal", "locator": f"files:{DRIVE}/{TIDE_ENTRY}"}}
                    ),
                }
            rows.append([table, values])

        self._manifest_entries = {
            ("files", ""): FILES_ROOT,
            ("files", "60-sessions"): SESSIONS_DIR,
            ("alt", ""): ALT_ROOT,
        }

        rows.extend(
            [
                [
                    "actors",
                    {
                        "id": ACTOR,
                        "kind": "person",
                        "display_name": "Ada",
                        "family": None,
                        "dir": DRIVE,
                        "created_at_ms": 1,
                    }
                    | who,
                ],
                [
                    "files_head",
                    {
                        "id": DRIVE,
                        "domain": DRIVE,
                        "seq": "1",
                        "event_id": "e",
                        "digest": "d1",
                        "drives": json.dumps(
                            [
                                {"name": "files", "root_id": FILES_ROOT},
                                {"name": "alt", "root_id": ALT_ROOT},
                            ]
                        ),
                    }
                    | who,
                ],
                _file_entry_row(FILES_ROOT, "files", FILES_ROOT, "files", "dir"),
                _file_entry_row(ALT_ROOT, "alt", ALT_ROOT, "alt", "dir"),
                _file_entry_row(SESSIONS_DIR, "files", FILES_ROOT, "60-sessions", "dir"),
                _file_entry_row(TIDE_ENTRY, "files", FILES_ROOT, "tide-tables.md", "file", tide_bytes, "text/markdown"),
                _file_entry_row(ALT_TIDE_ENTRY, "alt", ALT_ROOT, "alt-tide.md", "file", alt_bytes, "text/markdown"),
                # What `edited_elsewhere` needs: another file of the drive, and a session of
                # the person's own.
                _file_entry_row(MOORINGS_ENTRY, "files", FILES_ROOT, "moorings.md", "file", moorings, "text/markdown"),
                [
                    "sessions",
                    {
                        "id": SESSION,
                        "title": "The quay",
                        "status": "open",
                        "agent_actor": ACTOR,
                        "created_by_actor": ACTOR,
                        "created_by_client": "c1",
                        "preferred_client": None,
                        "parent_session": None,
                        "invite": "[]",
                        "archived": False,
                        "heard_until": None,
                        "created_at_ms": 1,
                        "last_activity_ms": 1,
                    }
                    | who,
                ],
                [
                    "session_members",
                    {
                        "id": f"{SESSION}/{ACTOR}",
                        "session_id": SESSION,
                        "actor_id": ACTOR,
                        "role": "owner",
                        "reads_trace": True,
                        "added_by_actor": ACTOR,
                        "added_at_ms": 1,
                        "read_until": None,
                    }
                    | who,
                ],
                [
                    "kg_file_refs",
                    {"entry_id": FILES_ROOT, "graph": DRIVE, "node_id": node_id(1), "node_kind": "Collection"},
                ],
                [
                    "kg_file_refs",
                    {"entry_id": TIDE_ENTRY, "graph": DRIVE, "node_id": TIDE_NODE, "node_kind": "Resource"},
                ],
                [
                    "kg_nodes",
                    {
                        "graph": DRIVE,
                        "id": ALT_ROOT_NODE,
                        "kind": "Collection",
                        "title": "Alt Harbor",
                        "description": None,
                        "description_source_id": None,
                        "properties": json.dumps({"okf:directory": f"files:{DRIVE}/{ALT_ROOT}"}),
                        "merged_into_id": None,
                        "lifecycle_revision": "1",
                    }
                    | who
                    | at,
                ],
                [
                    "kg_file_refs",
                    {"entry_id": ALT_ROOT, "graph": DRIVE, "node_id": ALT_ROOT_NODE, "node_kind": "Collection"},
                ],
                [
                    "kg_nodes",
                    {
                        "graph": DRIVE,
                        "id": ALT_TIDE_NODE,
                        "kind": "Resource",
                        "title": ALT_TIDE_TITLE,
                        "description": None,
                        "description_source_id": None,
                        "properties": json.dumps(
                            {"$locator": {"kind": "internal", "locator": f"files:{DRIVE}/{ALT_TIDE_ENTRY}"}}
                        ),
                        "merged_into_id": None,
                        "lifecycle_revision": "1",
                    }
                    | who
                    | at,
                ],
                [
                    "kg_edges",
                    {
                        "graph": DRIVE,
                        "id": node_id(9901),
                        "from_id": ALT_ROOT_NODE,
                        "to_id": ALT_TIDE_NODE,
                        "type": "contains",
                        "properties": "{}",
                    }
                    | who
                    | at,
                ],
                [
                    "kg_file_refs",
                    {"entry_id": ALT_TIDE_ENTRY, "graph": DRIVE, "node_id": ALT_TIDE_NODE, "node_kind": "Resource"},
                ],
            ]
        )
        self._seed_rows(rows)

    def bind_drives(self):
        """The two folders of the drives. keeper takes a folder for a drive only once its
        server answered since keeper began."""

        def bound():
            said = self.call_raw("files_set_folder", domain=DRIVE, drive="files", folder=str(self.drive_folder))
            early = "holds no copy" in str((said.get("error") or {}).get("message"))
            assert "error" not in said or early, f"files_set_folder: {said['error']}"
            return not early

        wait("the drive `files` has its folder", bound, 20, 0.3)
        self.call("files_set_roles", domain=DRIVE, drive="files", roles={"sessions": "60-sessions"})
        self.call("files_pin", domain=DRIVE, drive="files", path="60-sessions")
        self.call("files_set_folder", domain=DRIVE, drive="alt", folder=str(self.alt_folder))

    def drives_taken_up(self):
        """keeper has made its first pass over both folders, about a minute after it began,
        and what that changed is told: from here on nothing of the drives changes by itself."""
        folders = [f"root={one} " for one in (self.drive_folder, self.alt_folder)]

        def armed():
            lines = [one for one in self.log.read_text(errors="replace").splitlines() if "folder watch armed" in one]
            return all(any(one in line for line in lines) for one in folders)

        wait("keeper took up both folders", armed, 120, 1)
        # It looks at its drives each 5 s: a change it still has to tell comes within that.
        last, since = None, time.monotonic()
        while time.monotonic() - since < 11:
            now = self.active_threads().get("drivesRevision")
            if now != last:
                last, since = now, time.monotonic()
            time.sleep(1)

    def edited_elsewhere(self):
        """Another device edited `moorings.md`, and the drives' server took it: how the drives'
        revision stands before and after keeper has seen that. The server here sends no rows,
        so the one keeper would get is written where keeper has it; and keeper looks at its
        rows when one of them is written, as the title of a session the person renames."""
        before = self.active_threads()["drivesRevision"]
        text = b"# Moorings\n\nFive of them now.\n"
        with sqlite3.connect(self.replica(), timeout=10) as rows:
            changed = rows.execute(
                "UPDATE files_entries SET revision = '2', updated_seq = '2', content_id = ?, size = ? WHERE id = ?",
                (f"sha256:{hashlib.sha256(text).hexdigest()}", len(text), MOORINGS_ENTRY),
            ).rowcount
        rows.close()
        same(changed, 1, "the row of the edited file")
        self.call("agent_session_rename", database=DRIVE, sessionId=SESSION, title="The north quay")
        after = wait(
            "keeper saw that the drive changed",
            lambda: (lambda now: now if now != before else None)(self.active_threads()["drivesRevision"]),
            15,
            0.5,
        )
        return before, after

    def call_raw(self, command, **arguments):
        said = self.own(
            f"window.__TAURI_INTERNALS__.invoke({json.dumps(command)}, {json.dumps(arguments)})"
            ".then((value) => ({ value: value ?? null }), (error) => ({ error }))"
        )
        assert said is not None, f"{command}: keeper's page did not answer"
        return said

    @staticmethod
    def _is_busy_error(error):
        return _is_busy_error(error)

    @staticmethod
    def menu_item(name, css="[role=menuitem]"):
        """Find a visible menu item / button by exact accessible label, excluding
        aria-hidden shortcut hints (e.g. Linux `Alt A`) and secondary descriptions."""
        return (
            "(() => {"
            f" const want = {json.dumps(name)};"
            " const clean = (root) => {"
            "   if (!root) return '';"
            "   const out = [];"
            "   const walk = (n) => {"
            "     if (n.nodeType === 3) { out.push(n.nodeValue || ''); return; }"
            "     if (n.nodeType !== 1) return;"
            "     if (n.getAttribute('aria-hidden') === 'true') return;"
            "     if (n.matches('.journey-context-shortcut, .journey-context-why')) return;"
            "     for (const child of n.childNodes) walk(child);"
            "   };"
            "   walk(root);"
            "   return out.join('').replace(/\\s+/g, ' ').trim();"
            " };"
            f" return [...document.querySelectorAll({json.dumps(css)})].find((e) => {{"
            "   if (e.getClientRects().length === 0) return false;"
            "   if (e.getAttribute('aria-label') === want) return true;"
            "   const label = e.querySelector('.journey-context-label, .journey-menu-label');"
            "   if (label && clean(label) === want) return true;"
            "   return clean(e) === want;"
            " }) ?? null;"
            "})()"
        )

    def active_threads(self, **more):
        """The active conversations of this device; with `machines=True` those of the linked
        machines among them, which keeper leaves out for whoever does not ask."""
        return self.call("core_call", operation="companion.threads", input={"shelf": "active"} | more) or {}

    def about_node_raw(self, target_id=TIDE_NODE, domain=DRIVE, server=None):
        return self.call_raw(
            "core_call",
            operation="companion.about_node",
            input={"server": server or self.harbor, "domain": domain, "nodeId": target_id},
        )

    def wait_about_node(
        self,
        what,
        predicate,
        target_id=TIDE_NODE,
        domain=DRIVE,
        server=None,
        within=30,
    ):
        """Poll `companion.about_node` spaced past the 250 ms cooldown, tolerating ONLY
        the documented `REFUSED / neighbours_busy` refusal while propagating all others."""
        def step():
            elapsed = time.monotonic() - self._last_about_at
            if elapsed < ABOUT_POLL_INTERVAL_S:
                time.sleep(ABOUT_POLL_INTERVAL_S - elapsed)
            self._last_about_at = time.monotonic()
            said = self.about_node_raw(target_id=target_id, domain=domain, server=server)
            if "error" in said:
                if self._is_busy_error(said["error"]):
                    return None
                raise AssertionError(
                    f"{what}: unexpected companion.about_node error: {said['error']!r}"
                )
            ans = said["value"]
            return ans if predicate(ans) else None

        return wait(what, step, within, ABOUT_POLL_INTERVAL_S)

    def about_node_query(self, target_id=TIDE_NODE, domain=DRIVE, server=None, within=10):
        """Bounded ordinary `companion.about_node` probe: retries ONLY documented
        `REFUSED / neighbours_busy` (e.g. if the Inspector just started the shared
        250 ms cooldown) while failing immediately on any other error."""
        return self.wait_about_node(
            f"companion.about_node({target_id})",
            lambda ans: isinstance(ans, dict),
            target_id=target_id,
            domain=domain,
            server=server,
            within=within,
        )

    def assert_forced_about_cooldown(
        self,
        first_target=TIDE_NODE,
        second_target=ALT_TIDE_NODE,
        domain=DRIVE,
        server=None,
    ):
        """Deterministically prove the shared 250 ms `companion.about_node` cooldown:
        issue two back-to-back calls within one JS turn, measure the whole-pair
        elapsed duration (`pairMs` from before call 1 through completion of call 2),
        ASSERT `REFUSED / neighbours_busy` inside the 250 ms window, fail immediately
        on any in-window success or unexpected error, and retry only inconclusive
        slow timing samples (`pairMs >= 250`) within the deadline."""
        js = (
            "(async () => {"
            " const invoke = window.__TAURI_INTERNALS__.invoke;"
            f" const server = {json.dumps(server or self.harbor)}, domain = {json.dumps(domain)};"
            " const t0 = performance.now();"
            " let first;"
            " try {"
            "   const value = await invoke('core_call', { operation: 'companion.about_node',"
            f"     input: {{ server, domain, nodeId: {json.dumps(first_target)} }} }});"
            "   first = { value };"
            " } catch (error) {"
            "   return { first: { error }, firstMs: performance.now() - t0 };"
            " }"
            " const t1 = performance.now();"
            " let second;"
            " try {"
            "   const value = await invoke('core_call', { operation: 'companion.about_node',"
            f"     input: {{ server, domain, nodeId: {json.dumps(second_target)} }} }});"
            "   second = { value };"
            " } catch (error) {"
            "   second = { error };"
            " }"
            " const t2 = performance.now();"
            " return { first, firstMs: t1 - t0, second, secondMs: t2 - t1, pairMs: t2 - t0 };"
            "})()"
        )

        def attempt():
            elapsed = time.monotonic() - self._last_about_at
            if elapsed < ABOUT_POLL_INTERVAL_S:
                time.sleep(ABOUT_POLL_INTERVAL_S - elapsed)
            self._last_about_at = time.monotonic()
            res = self.own(js)
            outcome = _classify_forced_cooldown_sample(res, ABOUT_COOLDOWN_WINDOW_MS)
            self._last_about_at = time.monotonic()
            return res if outcome == "busy" else None

        result = wait(
            "controlled forced-cooldown pair inside 250 ms",
            attempt,
            15,
            ABOUT_POLL_INTERVAL_S,
        )
        _assert_forced_cooldown_busy(
            result.get("second"),
            f"firstMs={result['firstMs']:.1f}, secondMs={result['secondMs']:.1f}, pairMs={result['pairMs']:.1f}",
        )
        self._last_about_at = time.monotonic()
        return result["first"]["value"]

    def replica_file_binding(self, entry_id, node_id_val):
        """Read the live physical `files_entries` + `kg_file_refs` binding directly from
        the offline replica so physical drive identity (`harbor/files` vs `harbor/alt`)
        is proven alongside `graph.view_node`."""
        with sqlite3.connect(self.replica()) as conn:
            row = conn.execute(
                "SELECT f.drive_key, f.lifecycle, r.node_id, r.node_kind "
                "FROM files_entries f "
                "JOIN kg_file_refs r ON r.entry_id = f.id AND r.graph = f.domain "
                "WHERE f.domain = ? AND f.id = ? AND r.node_id = ?",
                (DRIVE, entry_id, node_id_val),
            ).fetchone()
        if row is None:
            return None
        return {
            "drive_key": row[0],
            "lifecycle": row[1],
            "ref_node_id": row[2],
            "ref_node_kind": row[3],
        }

    def _t3_get_json(self, machine, path):
        token = self._read_tokens.get(machine.origin)
        if token is None:
            token = machine.cli("auth", "session", "issue", "--scope", "orchestration:read", "--json")["token"]
            self._read_tokens[machine.origin] = token
        req = Request(
            f"{machine.origin}{path}",
            headers={"authorization": f"Bearer {token}", "x-t3-orchestration-protocol": "2"},
        )
        with self._http.open(req, timeout=20) as resp:
            return json.loads(resp.read().decode())

    def server_counters(self, machine=None):
        """Independent synthetic T3 server counters: threads, messages, runs, and pending approvals."""
        target = machine or self
        shell = self._t3_get_json(target, "/api/orchestration/shell")
        threads = [t for t in (shell.get("threads") or []) if t.get("deletedAt") is None]
        thread_ids = sorted(t["id"] for t in threads)
        messages = 0
        run_ids = set()
        pending_approvals = 0
        for thread in threads:
            if thread.get("pendingRuntimeRequest") is not None or thread.get("status") == "waiting":
                pending_approvals += 1
            if thread.get("latestRunId"):
                run_ids.add(thread["latestRunId"])
            if thread.get("activeRunId"):
                run_ids.add(thread["activeRunId"])
            transcript = self._t3_get_json(target, f"/api/orchestration/threads/{thread['id']}/transcript")
            for entry in transcript.get("items") or []:
                item = entry.get("item") or {}
                if item.get("type") in ("user_message", "assistant_message"):
                    messages += 1
                if item.get("runId"):
                    run_ids.add(item["runId"])
                if item.get("type") in ("approval_request", "runtime_request") and item.get("status") == "pending":
                    pending_approvals += 1
        return {
            "threads": len(threads),
            "thread_ids": thread_ids,
            "messages": messages,
            "runs": len(run_ids),
            "pending_approvals": pending_approvals,
        }

    def composer_state(self):
        return self.view(
            "(() => {"
            f" const e = {self.COMPOSER};"
            " if (!e) return { present: false, visible: false, editable: false, text: null };"
            " const r = e.getBoundingClientRect();"
            " const style = getComputedStyle(e);"
            " const visible = r.width > 0 && r.height > 0 && style.visibility !== 'hidden' && style.display !== 'none';"
            " const editable = Boolean(e.isContentEditable || (e.tagName === 'TEXTAREA' && !e.disabled && !e.readOnly));"
            " const text = e.tagName === 'TEXTAREA' ? e.value : e.innerText;"
            " return { present: true, visible, editable, text: typeof text === 'string' ? text : null };"
            "})()"
        )

    def raw_draft(self, how="draft"):
        return _require_visible_composer_text(self.composer_state(), how)

    def check_exact_draft(self, how, title=TIDE_TITLE, target_id=TIDE_NODE, canary=TIDE_CANARY):
        self.state("ready", within=40)
        wait(f"T3 is visible for draft ({how})", self.on_screen, 15)
        expected_line = f'About "{title}" (keeper://d/{DRIVE}/node/{target_id}):'

        def populated():
            st = self.composer_state()
            if (
                not isinstance(st, dict)
                or st.get("present") is not True
                or st.get("visible") is not True
                or st.get("editable") is not True
                or not isinstance(st.get("text"), str)
            ):
                return False
            return st["text"].replace("\r\n", "\n").rstrip("\n") == expected_line

        wait(f"the exact editable draft is in the composer ({how})", populated, 25)
        draft = self.raw_draft(how)
        assert canary not in draft, f"content canary leaked into draft ({how}): {draft!r}"
        non_empty_lines = [part for part in draft.splitlines() if part.strip()]
        same(non_empty_lines, [expected_line], f"entire expected subject line ({how}): {draft!r}")
        # keeper sends the line with a blank one under it; T3 Code 0.1.17 cuts that off
        # a prompt that came by an address, so the line ends the draft.
        trailing = draft[len(expected_line) :]
        assert draft.startswith(expected_line) and trailing in ("", "\n", "\n\n"), (
            f"unexpected draft layout after subject line ({how}): {draft!r}"
        )
        same(self.state()["threadId"], None, f"no conversation was made of it ({how})")
        return draft

    def clear_composer(self, expected_draft, how="discard"):
        """Require a visible editable composer populated with `expected_draft`, clear it
        with Ctrl+A + BackSpace, and require a present non-None empty string before
        leaving. Fails immediately if the composer is missing or hidden."""
        assert isinstance(expected_draft, str) and expected_draft.strip() != "", (
            f"expected_draft must be non-empty ({how}): {expected_draft!r}"
        )
        same(self.on_screen(), True, f"T3 must be visible on screen before clearing composer ({how})")
        before = self.raw_draft(f"{how} before clear")
        same(
            before.rstrip("\n"),
            expected_draft.rstrip("\n"),
            f"composer populated with expected draft before clear ({how})",
        )
        self.press_in(self.COMPOSER)
        wait(f"composer focused for clear ({how})", self.in_view, 10)
        self.key("ctrl+a")
        # The editor takes the selection up a moment later: before that BackSpace takes
        # one character of the link.
        whole = "".join(before.split())
        wait(
            f"the whole draft is selected ({how})",
            lambda: "".join((self.view("getSelection().toString()") or "").split()) == whole,
            10,
        )
        self.key("BackSpace")

        def cleared():
            text = self.raw_draft(f"{how} after clear")
            return text.strip() == ""

        wait(f"composer genuinely empty ({how})", cleared, 10)
        same(_assert_composer_cleared(self.composer_state(), f"{how} final empty"), "", f"composer cleared ({how})")

    def discard_draft(self, expected_draft, how="discard"):
        """Unconditionally verify the visible editable composer holds `expected_draft`,
        clear it, verify it is present and empty, and close the draft surface."""
        if self.views() == "Companion":
            self.clear_composer(expected_draft, how)
            self.key("shift+F11")
            wait(
                "returned to River from full-screen draft",
                lambda: self.views() in ("River", "Atlas"),
                15,
            )
            if self.own(STANDS):
                self.tap(self.one(AWAY))
                self.hidden_now(f"put away discarded draft ({how})")
                wait(f"stone closed ({how})", lambda: not self.own(STANDS), 10)
            return
        wait(f"stone stands before discard ({how})", lambda: self.own(STANDS), 10)
        self.clear_composer(expected_draft, how)
        self.tap(self.one(AWAY))
        self.hidden_now(f"put away discarded draft ({how})")
        wait(f"stone closed ({how})", lambda: not self.own(STANDS), 10)

    def _held_enter_observation(self):
        bar_visible = bool(
            self.own(f"Boolean(document.querySelector('{BAR}')?.getClientRects().length)")
        )
        stands = bool(self.own(STANDS))
        views = self.views()
        on_screen = bool(self.on_screen())
        in_view = bool(self.in_view())
        comp = self.composer_state()
        composer_text = (
            comp.get("text").replace("\r\n", "\n")
            if isinstance(comp, dict) and isinstance(comp.get("text"), str)
            else ""
        )
        return {
            "stands": stands,
            "bar_visible": bar_visible,
            "views": views,
            "on_screen": on_screen,
            "in_view": in_view,
            "composer_text": composer_text,
        }

    def press_inspector_ask_held_enter(self, how, hold_s=0.5):
        """Focus the Inspector Ask button, hold Return down, assert BEFORE keyup that
        no stone, bar, visible T3 view, or new draft has opened, then release Return."""
        ask_btn = self.one('[data-testid="inspector-ask-about"]')
        wait(f"Inspector Ask button ({how})", lambda: self.own(f"Boolean({ask_btn})"), 15)
        self.own(f"({ask_btn}.focus(), 1)")
        self.run("xdotool", "keydown", "Return")
        try:
            time.sleep(hold_s)
            _assert_held_enter_still_closed(self._held_enter_observation(), how)
        finally:
            self.run("xdotool", "keyup", "Return")

    def focus_composer_at_end(self, expected_line, how="composer end"):
        """Give native keyboard focus to T3 without clicking mid-line, move the
        editable composer's caret explicitly to the end via DOM Selection/Range
        (or `setSelectionRange` for `<textarea>`), and verify the caret stays
        collapsed at the end after editor selection reconciliation."""
        if not self.in_view():
            self.call("companion_inside_focus")
        wait(f"native T3 view focused ({how})", self.in_view, 10)
        js = (
            "(async () => {"
            f" const e = {self.COMPOSER};"
            " if (!e) return { present: false, visible: false, editable: false, focused: false, collapsed: false, atEnd: false, beforeText: null, afterText: null, text: null };"
            " const r = e.getBoundingClientRect();"
            " const style = getComputedStyle(e);"
            " const visible = r.width > 0 && r.height > 0 && style.visibility !== 'hidden' && style.display !== 'none';"
            " const editable = Boolean(e.isContentEditable || (e.tagName === 'TEXTAREA' && !e.disabled && !e.readOnly));"
            " if (!visible || !editable) return { present: true, visible, editable, focused: false, collapsed: false, atEnd: false, beforeText: null, afterText: null, text: null };"
            " const moveToEnd = () => {"
            "   e.focus();"
            "   if (e.tagName === 'TEXTAREA') {"
            "     const len = e.value.length;"
            "     e.setSelectionRange(len, len);"
            "     return;"
            "   }"
            "   const range = document.createRange();"
            "   let target = e;"
            "   while (target.lastChild && target.lastChild.nodeType === 1 && target.lastChild.nodeName !== 'BR') {"
            "     target = target.lastChild;"
            "   }"
            "   if (target !== e && target.childNodes.length === 1 && target.firstChild.nodeType === 1 && target.firstChild.nodeName === 'BR') {"
            "     range.setStart(target, 0);"
            "     range.collapse(true);"
            "   } else if (target.lastChild && target.lastChild.nodeType === 3) {"
            "     range.setStart(target.lastChild, target.lastChild.nodeValue.length);"
            "     range.collapse(true);"
            "   } else {"
            "     range.selectNodeContents(target);"
            "     range.collapse(false);"
            "   }"
            "   const sel = window.getSelection();"
            "   if (sel) { sel.removeAllRanges(); sel.addRange(range); }"
            " };"
            " moveToEnd();"
            " await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));"
            " moveToEnd();"
            " await new Promise((resolve) => requestAnimationFrame(resolve));"
            " if (e.tagName === 'TEXTAREA') {"
            "   const len = e.value.length;"
            "   const focused = document.activeElement === e;"
            "   const collapsed = e.selectionStart === e.selectionEnd;"
            "   const beforeText = e.value.slice(0, e.selectionStart);"
            "   const afterText = e.value.slice(e.selectionEnd);"
            "   return { present: true, visible, editable, focused, collapsed, atEnd: focused && collapsed && e.selectionStart === len && afterText === '', beforeText, afterText, text: e.value };"
            " }"
            " const focused = document.activeElement === e || e.contains(document.activeElement);"
            " const sel = window.getSelection();"
            " const inComposer = Boolean(sel && sel.rangeCount > 0 && sel.focusNode && e.contains(sel.focusNode));"
            " const collapsed = Boolean(inComposer && sel.isCollapsed);"
            " let beforeText = null, afterText = null;"
            " if (inComposer) {"
            "   const before = document.createRange();"
            "   before.setStart(e, 0);"
            "   before.setEnd(sel.focusNode, sel.focusOffset);"
            "   beforeText = before.toString();"
            "   const after = document.createRange();"
            "   after.setStart(sel.focusNode, sel.focusOffset);"
            "   after.setEnd(e, e.childNodes.length);"
            "   afterText = after.toString();"
            " }"
            " const text = typeof e.innerText === 'string' ? e.innerText : null;"
            " return { present: true, visible, editable, focused, collapsed, atEnd: focused && collapsed && afterText === '', beforeText, afterText, text };"
            "})()"
        )
        caret = self.view(js)
        _assert_composer_caret_at_end(caret, expected_line, how)
        same(self.in_view(), True, f"native T3 view kept focus at composer end ({how})")
        return caret

    def open_tide_file(self, row):
        """Open the drive's file on the stone, once the map rests: a row on its way takes
        the first press alone."""
        self.at_rest(lambda: self.box(row))
        self.twice(row)
        return self.tide_text()

    def send_about(self, body, how, but, apart=False):
        """The draft about the tide tables stands: the person goes on right behind its
        colon, or with `apart` makes a blank line first (Shift+Enter twice), and sends it.
        The conversation it becomes; none of `but`."""
        line = f'About "{TIDE_TITLE}" ({TIDE_LINK}):'
        self.focus_composer_at_end(line, f"{how} before typing body")
        if apart:
            self.key("shift+Return", "shift+Return")
        self.type(body)
        wait(f"typed body present in composer before Send ({how})", lambda: body in self.raw_draft(how), 15)
        _assert_composer_prefix_and_body(
            self.composer_state(), line, body, f"{how} before Send", canary=TIDE_CANARY, behind=not apart
        )
        self.key("Return")

        def became():
            now = self.state()["threadId"]
            return None if now in (None, *but) else now

        return wait(f"new conversation thread id after Send ({how})", became, 40)

    def found_about(self, *threads):
        """keeper lists exactly these conversations as about the tide tables. It looks at one
        once in 30 s: when its first look comes before the message is there, the second is
        what finds it."""
        found = self.wait_about_node(
            f"local observation records {len(threads)} sent in companion.about_node",
            lambda ans: isinstance(ans, dict)
            and sorted(str(one.get("threadId")) for one in ans.get("rows") or []) == sorted(threads),
            within=45,
        )
        same({one["relation"] for one in found["rows"]}, {"about"}, "exact about relation")
        return found

    def tide_text(self):
        """The editor of the open file, once its text is in it."""
        text = self.one(".journey-viewer .cm-content")
        wait("the file's text", lambda: TIDE_CANARY in (self.own(f"{text}?.innerText") or ""), 20)
        return text

    def open_file_ask_button(self):
        """Press `Ask about this file` in the open file bar (or its More overflow menu),
        matching accessible labels while ignoring aria-hidden shortcut hints."""
        direct = self.menu_item("Ask about this file", "button")
        if self.own(f"Boolean({direct})"):
            self.tap(direct, within=15)
            return
        more = self.menu_item("More", "button")
        wait("file bar More button", lambda: self.own(f"Boolean({more})"), 15)
        self.tap(more, within=15)
        self.tap(self.menu_item("Ask about this file", "[role=menuitem]"), within=15)

    def _mint_entry_id(self):
        self._next_entry_num += 1
        return node_id(self._next_entry_num)

    def _manifest_rows_for_file(self, drive_name, rel_path, content_bytes):
        """Build ONLY `files_entries` manifest rows for `drive_name/rel_path` (zero frontmatter
        parsing and zero graph rows) so production `graph.edit` can ingest the file."""
        parts = pathlib.PurePosixPath(rel_path).parts
        assert len(parts) >= 1, f"invalid relative path: {rel_path!r}"
        rows = []
        prefix = ""
        parent_id = self._manifest_entries[(drive_name, "")]
        for folder in parts[:-1]:
            prefix = f"{prefix}/{folder}" if prefix else folder
            existing = self._manifest_entries.get((drive_name, prefix))
            if existing is None:
                existing = self._mint_entry_id()
                self._manifest_entries[(drive_name, prefix)] = existing
                rows.append(_file_entry_row(existing, drive_name, parent_id, folder, "dir"))
            parent_id = existing
        file_entry_id = self._mint_entry_id()
        self._manifest_entries[(drive_name, rel_path)] = file_entry_id
        rows.append(
            _file_entry_row(
                file_entry_id,
                drive_name,
                parent_id,
                parts[-1],
                "file",
                content_bytes,
                "text/markdown",
            )
        )
        return file_entry_id, rows

    def _replica_rows_from_queued_edit(self, request_id):
        """Read the exact `create_node`/`create_edge` ops emitted by keeper's production
        `graph.edit` (`document_facts::read`) from `<domain>.graph-queue`, commit them as
        replica rows, and clear that queued intent."""
        queue_path = self._queue_path()
        assert queue_path.is_file(), f"graph queue file missing at {queue_path}"
        with sqlite3.connect(queue_path) as conn:
            found = conn.execute(
                "SELECT request_jcs FROM graph_intents WHERE request_id = ?",
                (request_id,),
            ).fetchone()
            assert found is not None and found[0], f"queued graph intent {request_id!r} not found"
            envelope = json.loads(found[0])
            conn.execute("DELETE FROM graph_intents WHERE request_id = ?", (request_id,))
            conn.commit()
        ops = (envelope.get("payload") or {}).get("ops") or []
        assert ops, f"production graph.edit emitted empty ops for {request_id!r}"

        who = {"author_actor": "server", "author_client": "server"}
        at = {"created_event_id": "e", "updated_event_id": "e", "lifecycle": "active", "revision": "1"}
        rows = []
        prefix = f"files:{DRIVE}/"
        for op in ops:
            kind = op.get("op")
            if kind == "create_node":
                props = op.get("properties") or {}
                node_kind = op["kind"]
                rows.append(
                    [
                        "kg_nodes",
                        {
                            "graph": DRIVE,
                            "id": op["id"],
                            "kind": node_kind,
                            "title": op["title"],
                            "description": op.get("description"),
                            "description_source_id": None,
                            "properties": json.dumps(props),
                            "merged_into_id": None,
                            "lifecycle_revision": "1",
                        }
                        | who
                        | at,
                    ]
                )
                locator_text = None
                if node_kind == "Resource":
                    loc = props.get("$locator")
                    if isinstance(loc, dict) and loc.get("kind") == "internal":
                        locator_text = loc.get("locator")
                elif node_kind == "Collection":
                    locator_text = props.get("okf:directory")
                if isinstance(locator_text, str) and locator_text.startswith(prefix):
                    entry_id = locator_text[len(prefix) :]
                    rows.append(
                        [
                            "kg_file_refs",
                            {
                                "entry_id": entry_id,
                                "graph": DRIVE,
                                "node_id": op["id"],
                                "node_kind": node_kind,
                            },
                        ]
                    )
            elif kind == "create_edge":
                rows.append(
                    [
                        "kg_edges",
                        {
                            "graph": DRIVE,
                            "id": op["id"],
                            "from_id": op["from_id"],
                            "to_id": op["to_id"],
                            "type": op["type"],
                            "properties": json.dumps(op.get("properties") or {}),
                        }
                        | who
                        | at,
                    ]
                )
        return rows

    def ingest_saved_files_via_production(self, items):
        """Drive keeper's real production `graph.edit` (`add_entry` -> `document_facts::read`)
        for each `(drive_name, rel_path)` file on disk, then apply the exact Rust-emitted graph
        operations to the offline replica and restart keeper cold."""
        manifest_rows = []
        prepared = []
        for drive_name, rel_path in items:
            base = self.drive_folder if drive_name == "files" else self.alt_folder
            disk_path = (base / rel_path).resolve()
            assert disk_path.is_relative_to(base.resolve()) and disk_path.is_file(), (
                f"expected saved file on disk: {disk_path}"
            )
            content_bytes = disk_path.read_bytes()
            entry_id, entry_rows = self._manifest_rows_for_file(drive_name, rel_path, content_bytes)
            manifest_rows.extend(entry_rows)
            prepared.append((drive_name, rel_path, entry_id, content_bytes.decode("utf-8")))

        # Register ONLY the drive manifest file entries so production `graph.edit` can read them.
        self.close("keeper")
        self.app.wait(20)
        self.pages.clear()
        self._seed_rows(manifest_rows)
        self.keeper()
        self.bind_drives()

        created_nodes = []
        request_ids = []
        for drive_name, rel_path, entry_id, raw_text in prepared:
            edit_res = self.call(
                "core_call",
                operation="graph.edit",
                input={
                    "target": {"server": self.harbor, "domain": DRIVE},
                    "edit": {
                        "kind": "add_entry",
                        "entry_id": entry_id,
                        "text": raw_text,
                    },
                },
            )
            assert edit_res.get("ok") is True and edit_res.get("kept") is True, (
                f"production graph.edit add_entry failed for {drive_name}/{rel_path}: {edit_res!r}"
            )
            created_node = edit_res.get("created_node")
            request_id = edit_res.get("request_id")
            assert created_node and request_id, (
                f"production graph.edit missing created_node/request_id for {drive_name}/{rel_path}: {edit_res!r}"
            )
            created_nodes.append(created_node)
            request_ids.append(request_id)

        # Commit the exact Rust-produced graph operations to the offline replica and restart cold.
        self.close("keeper")
        self.app.wait(20)
        self.pages.clear()
        graph_rows = []
        for request_id in request_ids:
            graph_rows.extend(self._replica_rows_from_queued_edit(request_id))
        self._seed_rows(graph_rows)
        self.keeper()
        self.bind_drives()
        return created_nodes


def asked_about(world):
    """Menu, Inspector (with held Enter), Alt+A and open file (`Ask about this file`)
    each begin a draft conversation with the exact editable subject line and zero
    content canary: nothing is sent, independent synthetic server counters (threads,
    messages, runs, pending approvals) and active shelf counts stay unchanged across
    waiting, stone <-> full screen switches, shrinking, returning and discarding,
    and the previous conversation stays untouched."""
    [first] = world.begin(PICNIC)
    world.bind_drives()
    before_threads = world.active_threads()
    before_active = (before_threads.get("counts") or {}).get("active", 1)
    before_counters = world.server_counters()

    def assert_unchanged(stage):
        same(world.server_counters(), before_counters, f"synthetic server counters unchanged ({stage})")
        now_threads = world.active_threads()
        same((now_threads.get("counts") or {}).get("active", 0), before_active, f"active shelf count unchanged ({stage})")

    # 1. Menu path: right click -> Ask about this…
    world.to_folder("Tides")
    row = world.map_row(TIDE_TITLE)
    x, y, width, height = world.at_rest(lambda: world.box(row))
    world.press(x + 60, y + height / 2, 3)
    world.tap(world.menu_item("Ask about this…", "[role=menuitem]"), within=15)
    draft = world.check_exact_draft("menu")
    print(f"  the draft: {draft!r}")
    world.still("asked")
    time.sleep(3)
    same(world.state()["threadId"], None, "still null draft after waiting")
    assert_unchanged("after menu wait")

    # Switch form (stone -> full screen -> shrink back to River) and verify draft & counters stay untouched.
    world.key("shift+F11")
    wait("full screen draft", lambda: world.views() == "Companion", 15)
    world.check_exact_draft("full screen")
    assert_unchanged("in full screen")
    world.key("shift+F11")
    wait("returned from full screen", lambda: world.views() in ("River", "Atlas"), 15)
    world.on_the_stone("returned to stone after shrink")
    returned_draft = world.check_exact_draft("returned to stone")
    world.discard_draft(returned_draft, "menu")
    assert_unchanged("after menu discard")

    # 2. Inspector path with held Enter: stays closed while held, waits for keyup,
    # and never sends or repeats into T3.
    world.tap(row)
    world.press_inspector_ask_held_enter("inspector held Enter")
    world.on_the_stone("after inspector held Enter release")
    inspector_draft = world.check_exact_draft("inspector held Enter")
    assert_unchanged("after inspector held Enter")
    world.discard_draft(inspector_draft, "inspector held Enter")
    assert_unchanged("after inspector held Enter discard")

    # 3. Linux Alt+A on the selected row.
    world.tap(row)
    world.key("alt+a")
    alt_draft = world.check_exact_draft("Alt+A")
    assert_unchanged("after Alt+A")
    world.discard_draft(alt_draft, "Alt+A")
    assert_unchanged("after Alt+A discard")

    # 4. File path: open the file-backed node and activate `Ask about this file`.
    world.open_tide_file(row)
    world.open_file_ask_button()
    file_draft = world.check_exact_draft("Ask about this file")
    assert_unchanged("after Ask about this file")
    world.discard_draft(file_draft, "Ask about this file")
    assert_unchanged("after file discard")

    # 5. The same with unsaved text in the file, and `Save & continue`: the text is kept,
    # and the conversation still opens, with its one line. Put away, it left the file open.
    text = world.tide_text()
    world.tap(text)
    world.key("ctrl+End")
    world.type("Checked at the quay. ")
    wait("the text is in the file", lambda: "Checked at the quay." in world.own(f"{text}.innerText"), 10)
    world.open_file_ask_button()
    asks = '[role=alertdialog][aria-label="Unsaved changes"]'
    wait("keeper asks about the unsaved text", lambda: world.own(f"Boolean({world.one(asks)})"), 10)
    same(world.own(STANDS), False, "no conversation before the person answered")
    world.still("unsaved")
    world.tap(world.menu_item("Save & continue", f"{asks} button"))
    saved_draft = world.check_exact_draft("Save & continue")
    assert "Checked at the quay." not in saved_draft, f"the file's text is in the draft: {saved_draft!r}"
    world.still("saved-and-asked")
    assert_unchanged("after Save & continue")
    world.discard_draft(saved_draft, "Save & continue")
    assert_unchanged("after Save & continue discard")
    # The text waits in keeper's queue for the drives' server. The viewer shows the old one
    # until that answers, after `Save` as well: so it is looked for where it is kept.
    store = world.replica().with_suffix(".files")
    kept = [one.name for one in (store / "cache/sha256").iterdir() if one.is_file() and b"Checked at the quay." in one.read_bytes()]
    same(len(kept), 1, "the saved text is kept once")
    assert kept[0] in (store / "files-queue.json").read_text(), "the saved text does not wait to be sent"

    # Discarded drafts must create zero `about_node` rows and leave the previous conversation untouched.
    about = world.about_node_query(TIDE_NODE)
    same(about["rows"], [], "discarded drafts produce zero about_node rows")
    world.call("companion_inside_open", threadId=first)
    world.state("ready", threadId=first, within=20)
    world.shows("Pack the sandwiches.")
    same(world.view("document.body.innerText.includes('Tide tables')"), False, "nothing was sent")
    assert_unchanged("final")


def about_node(world):
    """Conversations about this in the Inspector: empty before Send (and after
    discarding menu/Inspector/Alt+A/file/held-Enter drafts), appears once a sent
    local conversation is deterministically observed, opens the exact thread with
    unchanged server counters and keyboard return, rejects a same-ID linked decoy
    with zero remote transcript calls, survives consented save + graph ingestion +
    cold restart + offline saved-only degradation, and stays drive-scoped on a
    changed drive."""
    from linked import Far

    self_check_about_helpers()
    [first] = world.begin(PICNIC)
    world.bind_drives()

    # Link a second isolated synthetic server (`birch`) behind `_LoopbackSpy` so any
    # remote `/transcript` call is deterministically detected across split TCP chunks.
    world.far = Far(world)
    world.far.server()
    world.spy = _LoopbackSpy(world.far.port)
    world.spy.self_check()
    code_far = world.far.cli("auth", "pairing", "create", "--json")["credential"]
    world.cli("environment", "link", world.spy.origin, "--pairing-code", code_far, "--access", "read-only")
    world.call("core_call", operation="companion.other_machines", input={"on": True})

    world.to_folder("Tides")
    row = world.map_row(TIDE_TITLE)
    world.tap(row)

    # Collapsed Inspector shows the fact without querying; pressing it expands and focuses heading.
    fact = world.one('[data-testid="inspector-conversations-fact"]')
    wait("collapsed Conversations about this fact", lambda: world.own(f"Boolean({fact})"), 15)
    world.tap(fact)
    wait(
        "empty state before any linked conversation",
        lambda: "No linked conversations found." in (world.text('[data-testid="node-conversations"]') or ""),
        20,
    )
    world.still("about-node-empty")

    # Initial empty control + deterministic forced-cooldown proof before Send.
    initial_about = world.about_node_query(TIDE_NODE)
    same(initial_about["rows"], [], "initial empty about_node before Send")
    forced_first = world.assert_forced_about_cooldown(TIDE_NODE, ALT_TIDE_NODE)
    same(forced_first["rows"], [], "forced cooldown first probe empty before Send")
    recovered_empty = world.wait_about_node(
        "about_node recovers cleanly after forced 250 ms cooldown",
        lambda ans: isinstance(ans, dict) and ans.get("rows") == [],
        within=10,
    )
    same(recovered_empty["rows"], [], "empty about_node after cooldown recovery")

    # Exercise Alt+A, open file, and held Enter with non-vacuous composer clears before Send.
    world.key("alt+a")
    alt_draft = world.check_exact_draft("about_node Alt+A before Send")
    world.discard_draft(alt_draft, "about_node Alt+A")

    world.open_tide_file(row)
    world.open_file_ask_button()
    file_draft = world.check_exact_draft("about_node file before Send")
    world.discard_draft(file_draft, "about_node file")
    back_btn = world.one(".journey-file-back")
    if world.own(f"Boolean({back_btn})"):
        world.tap(back_btn, within=15)

    # keeper's first pass over the folders changes the drives: not while it is tried below
    # that nothing changes.
    world.drives_taken_up()

    # Held Enter on Inspector Ask button (verified still closed while held), then
    # explicitly place caret at composer end, verify intact subject + body, and Send.
    world.tap(row)
    world.press_inspector_ask_held_enter("about_node inspector held Enter")
    world.on_the_stone("after about_node inspector held Enter release")
    world.check_exact_draft("about_node inspector held Enter")
    # Right behind the colon, as a person types who goes on where the draft ends: T3 Code
    # cut off the blank line keeper sent (`check_exact_draft`).
    sent_thread = world.send_about("SAY: Checked winter tides.", "about_node", (first,))
    world.shows("Checked winter tides.", 40)
    observed = world.found_about(sent_thread)
    same(len(observed["rows"]), 1, "exactly one observed result")

    # What keeper found it keeps while nothing changes. It forgets it with every step of
    # the drives' revision, which "rises only on drive/domain/file visibility changes".
    revision = world.active_threads()["drivesRevision"]
    time.sleep(12)
    same(world.active_threads()["drivesRevision"], revision, "the drives' revision while nobody touches a drive")

    # Seed a same-ID linked decoy on `birch` (referencing the same link) while linked machines are enabled,
    # and wait until it is actually observed on the active linked shelf before checking about_node.
    world.far.conversation_of(
        sent_thread,
        "Linked decoy same ID",
        # At work for a minute: one that ends between two looks keeper sees only with the
        # whole list, every five minutes.
        f'About "{TIDE_TITLE}" ({TIDE_LINK}):\n\nSTREAM: 60\nRemote decoy should never be fetched.',
    )
    local_env = world.environment()
    far_env = world.far.environment()
    assert far_env != local_env, "linked decoy must live on a distinct environmentId"
    wait(
        "linked decoy thread observed on active shelf before about_node check",
        lambda: any(
            one.get("id") == sent_thread
            and (one.get("machine") or {}).get("environmentId") == far_env
            and (one.get("machine") or {}).get("here") is False
            for one in (world.active_threads(machines=True).get("rows") or [])
        ),
        60,
        0.3,
    )
    after_decoy = world.about_node_query(TIDE_NODE)
    same(len(after_decoy["rows"]), 1, "same-ID linked decoy never adds a duplicate row")
    same(after_decoy["rows"][0]["environmentId"], local_env, "row belongs strictly to local environment")
    same(world.spy.transcript_calls, 0, "zero remote transcript calls after observed decoy")

    # Navigate native T3 away from `sent_thread` onto a different synthetic thread (`first`)
    # and prove native T3 genuinely displays `first` (not `sent_thread`) before putting the
    # stone away, so reopening from Tides's Inspector cannot pass via reveal-only.
    assert first != sent_thread, "pre-reopen synthetic thread must differ from sent_thread"
    world.on_the_stone("before switching away from sent_thread")
    same(
        world.call("companion_inside_open", threadId=first, environmentId=local_env),
        True,
        "switched native T3 to distinct synthetic thread before reopen proof",
    )
    away_state = world.state(
        "ready",
        threadId=first,
        environmentId=local_env,
        place="inside",
        within=30,
    )
    def shows_only(expected, forbidden):
        text = world.view("document.body.innerText") or ""
        return text if expected in text and all(bad not in text for bad in forbidden) else None

    away_body = wait(
        "native T3 shows distinct synthetic thread body without sent_thread text",
        lambda: shows_only(
            "Pack the sandwiches.",
            ("Checked winter tides.", "Remote decoy should never be fetched."),
        ),
        30,
    )
    _assert_reopened_local_thread(
        away_state,
        away_body,
        expected_thread=first,
        expected_env=local_env,
        expected_text="Pack the sandwiches.",
        forbidden_texts=("Checked winter tides.", "Remote decoy should never be fetched."),
        expected_place="inside",
        how="pre-reopen distinct synthetic thread",
    )

    if world.own(STANDS):
        world.tap(world.one(AWAY))
        world.hidden_now("put away observed conversation")
        wait("stone closed before Inspector reopen", lambda: not world.own(STANDS), 10)

    # Return to the node's expanded Inspector and verify the single "About this" result.
    world.tap(row)
    toggle = world.one('[data-testid="journey-inspector-toggle"]')
    if world.own("document.querySelector('.journey-water-inspector')?.dataset.expanded !== 'true'"):
        world.tap(toggle)
    row_btn = world.one('[data-testid="node-conversations"] [data-about-row]')
    wait("about_node UI shows the observed conversation", lambda: world.own(f"Boolean({row_btn})"), 25)
    same(
        world.own("document.querySelectorAll('[data-testid=\"node-conversations\"] [data-about-row]').length"),
        1,
        "Inspector renders exactly one row",
    )
    same(
        "About this" in (world.text('[data-testid="node-conversations"]') or ""),
        True,
        "row carries About this relation",
    )
    world.still("about-node-live")

    # Confirm native T3 is still parked on the distinct thread `first` before reopening.
    pre_reopen_state = world.state()
    same(
        (pre_reopen_state.get("threadId"), pre_reopen_state.get("environmentId")),
        (first, local_env),
        "native T3 remains parked on distinct thread before Inspector reopen",
    )

    # Reopen via keyboard (Enter) (`enters: false`): verify visible stone bar & native view
    # navigated to local `(sent_thread, local_env, inside)` (failing reveal-only and same-ID
    # remote decoy openers), local text visible without prior/decoy text, unchanged counters
    # and empty composer, focus on keeper's bar/home, F6 into native client, F6 back to bar,
    # Escape to map & Inspector.
    counters_before_reopen = world.server_counters()
    active_before_reopen = (world.active_threads().get("counts") or {}).get("active", 0)
    spy_calls_before_reopen = world.spy.transcript_calls
    in_bar = f"document.hasFocus() && document.activeElement?.closest('{BAR}') !== null"
    bar_visible = f"Boolean(document.querySelector('{BAR}')?.getClientRects().length)"
    world.own(f"({row_btn}.focus(), 1)")
    world.key("Return")
    world.on_the_stone("reopened from Inspector")
    reopened_state = world.state(
        "ready",
        threadId=sent_thread,
        environmentId=local_env,
        place="inside",
        within=30,
    )
    reopened_body = wait(
        "reopened local thread body visible without prior or decoy text",
        lambda: shows_only(
            "Checked winter tides.",
            ("Pack the sandwiches.", "Remote decoy should never be fetched."),
        ),
        30,
    )
    _assert_reopened_local_thread(
        reopened_state,
        reopened_body,
        expected_thread=sent_thread,
        expected_env=local_env,
        expected_text="Checked winter tides.",
        forbidden_texts=("Pack the sandwiches.", "Remote decoy should never be fetched."),
        expected_place="inside",
        how="reopened from Tides Inspector",
    )
    same(world.server_counters(), counters_before_reopen, "server message/run/approval counts unchanged on reopen")
    same(
        (world.active_threads().get("counts") or {}).get("active", 0),
        active_before_reopen,
        "active shelf count unchanged on reopen",
    )
    same(world.spy.transcript_calls, spy_calls_before_reopen, "zero remote transcript calls on reopen")
    wait(
        "reopened local thread composer ready",
        lambda: (world.composer_state() or {}).get("present") is True,
        10,
    )
    _assert_composer_cleared(world.composer_state(), "reopened existing thread has no spurious draft")
    wait(
        "reopened stone bar/home is visible and focused (enters: false)",
        lambda: world.own(f"{bar_visible} && {in_bar}"),
        15,
    )
    same(world.in_view(), False, "focus stays on keeper stone bar on Inspector reopen")

    # First F6 moves focus from keeper's stone bar INTO the native T3 client.
    world.key("F6")
    wait("first F6 enters native T3 client", world.in_view, 10)
    same(world.own(in_bar), False, "focus left stone bar after first F6")

    # Second F6 returns focus from the native T3 client back to keeper's stone bar.
    world.key("F6")
    wait("second F6 returns focus to stone bar", lambda: world.own(in_bar), 10)
    same(world.in_view(), False, "focus left native T3 client after second F6")

    # Escape returns to the original Tides folder visit with restored Inspector heading.
    about_heading = world.one('[data-testid="node-conversations-heading"]')
    world.key("Escape")
    world.hidden_now("keyboard return off stone")
    wait("stone closed after Escape", lambda: not world.own(STANDS), 10)
    wait("returned to Tides folder visit", lambda: "Tides" in (world.own(MAP) or ""), 15)
    wait(
        "Inspector restored for Tide tables on keyboard return",
        lambda: world.own(
            "document.querySelector('.journey-water-inspector')?.dataset.expanded === 'true'"
        )
        and (world.text(".journey-water-title") or "").strip() == TIDE_TITLE
        # As it is written: it is drawn in capitals, and `innerText` says it as drawn.
        and "Conversations about this" in (world.own(f"{about_heading}?.textContent") or ""),
        15,
    )
    wait(
        "the focus is back on the heading over the conversations, and that is in sight",
        lambda: world.own(
            f"(() => {{ const h = {about_heading}, r = h?.getBoundingClientRect();"
            " return document.activeElement === h && r.top >= 0 && r.bottom <= innerHeight; })()"
        ),
        5,
    )
    same((world.text(".journey-water-title") or "").strip(), TIDE_TITLE, "restored Inspector heading")

    # Verify sessions role (`sessionsKept`) and known readers before explicit consent and save.
    def ready_harbor_drive():
        settings = world.call("core_call", operation="companion.settings", input={}) or {}
        for one in settings.get("drives") or []:
            if one.get("domain") == DRIVE and one.get("name") == "files":
                if one.get("sessionsKept") is True and isinstance(one.get("readers"), list):
                    return one
        return None

    harbor_drive = wait("harbor/files reports sessionsKept and known readers", ready_harbor_drive, 20, 0.25)
    same(harbor_drive.get("sessionsKept"), True, "sessionsKept true before consent")
    assert isinstance(harbor_drive.get("readers"), list), f"known readers list required: {harbor_drive!r}"
    readers_seen = [r["id"] for r in harbor_drive["readers"]]
    world.call(
        "core_call",
        operation="companion.keep",
        input={"scope": "all", "drive": harbor_drive["id"], "readersSeen": readers_seen},
    )
    saved_res = world.call(
        "core_call",
        operation="companion.save",
        input={"threadId": sent_thread, "environmentId": world.environment()},
    )
    saved_link = saved_res["saved"]
    assert saved_link and saved_link.startswith(f"keeper://d/{DRIVE}/path/60-sessions/"), (
        f"unexpected saved link outside sessions role: {saved_link!r}"
    )
    saved_rel = saved_link.split(f"keeper://d/{DRIVE}/path/", 1)[1]
    saved_disk_path = (world.drive_folder / saved_rel).resolve()
    assert saved_disk_path.is_relative_to(world.drive_folder.resolve()), (
        f"saved path escaped drive folder: {saved_disk_path}"
    )
    wait("consented Chat Log written to disk", saved_disk_path.is_file, 20)

    # Place a matching saved Chat Log carrying the EXACT SAME canonical target URI (`TIDE_LINK`)
    # onto the wrong physical drive (`alt`) to prove physical-drive isolation alongside the
    # same-drive positive control on `files`.
    saved_text = saved_disk_path.read_text("utf-8")
    assert sent_thread in saved_text, "consented Chat Log must carry sent_thread"
    wrong_drive_thread = f"{sent_thread}-wrong-drive"
    wrong_drive_rel = "60-sessions/active/wrong-drive/conversations/wrong-drive-chat.md"
    wrong_drive_disk = world.alt_folder / wrong_drive_rel
    wrong_drive_disk.parent.mkdir(parents=True, exist_ok=True)
    wrong_drive_disk.write_text(saved_text.replace(sent_thread, wrong_drive_thread), "utf-8")

    # Drive keeper's real production `graph.edit` (`add_entry` -> `document_facts::read`) for both
    # the same-drive saved Chat Log (`files`) and the wrong-drive copy (`alt`), then cold-restart.
    same_drive_saved_node, wrong_drive_saved_node = world.ingest_saved_files_via_production(
        [("files", saved_rel), ("alt", wrong_drive_rel)]
    )

    # Non-vacuously verify BOTH the same-drive positive control (`files`) AND the wrong-drive
    # negative control (`alt`) carry full valid `t3_environment`/`t3_project`/`t3_thread`,
    # exact canonical `t3_about` (`TIDE_LINK`), and active physical file bindings on their
    # respective physical drives before asserting drive-scoped isolation.
    same_drive_entry_id = world._manifest_entries[("files", saved_rel)]
    wrong_drive_entry_id = world._manifest_entries[("alt", wrong_drive_rel)]
    same_view = world.call(
        "core_call",
        operation="graph.view_node",
        input={"target": {"server": world.harbor, "domain": DRIVE}, "node": same_drive_saved_node},
    )
    saved_project = _assert_ingested_chat_log_metadata(
        same_view,
        label="same-drive saved Chat Log (files)",
        expected_env=world.environment(),
        expected_thread=sent_thread,
        expected_about=TIDE_LINK,
        expected_entry_id=same_drive_entry_id,
        expected_rel_path=saved_rel,
        expected_drive_key=f"{DRIVE}/files",
        replica_binding=world.replica_file_binding(same_drive_entry_id, same_drive_saved_node),
    )
    wrong_view = world.call(
        "core_call",
        operation="graph.view_node",
        input={"target": {"server": world.harbor, "domain": DRIVE}, "node": wrong_drive_saved_node},
    )
    _assert_ingested_chat_log_metadata(
        wrong_view,
        label="wrong-drive saved Chat Log (alt)",
        expected_env=world.environment(),
        expected_project=saved_project,
        expected_thread=wrong_drive_thread,
        expected_about=TIDE_LINK,
        expected_entry_id=wrong_drive_entry_id,
        expected_rel_path=wrong_drive_rel,
        expected_drive_key=f"{DRIVE}/alt",
        replica_binding=world.replica_file_binding(wrong_drive_entry_id, wrong_drive_saved_node),
    )

    # After cold restart (unsaved in-memory index forgotten):
    # - same-drive positive control on `files` matches `TIDE_NODE`,
    # - wrong-drive copy on `alt` carrying the identical canonical URI (`TIDE_LINK`) is excluded.
    after_restart = world.wait_about_node(
        "about_node resolves same-drive saved Chat Log and excludes wrong-drive copy after cold restart",
        lambda ans: isinstance(ans, dict)
        and len(ans.get("rows") or []) == 1
        and ans["rows"][0].get("savedNodeId") == same_drive_saved_node,
        within=30,
    )
    same(after_restart["rows"][0]["relation"], "about", "saved row preserves About this relation")
    assert all(
        one.get("savedNodeId") != wrong_drive_saved_node for one in after_restart["rows"]
    ), f"wrong-drive saved Chat Log leaked into same-URI about_node: {after_restart!r}"

    # Disconnect Companion (and stop local T3) to verify offline/disconnected saved-only state
    # while still keeping same-drive positive matching and wrong-drive exclusion intact.
    world.call("core_call", operation="companion.disconnect", input={})
    os.killpg(world.t3_process.pid, signal.SIGKILL)
    world.t3_process.wait(10)
    world.to_folder("Tides")
    world.tap(world.map_row(TIDE_TITLE))
    # keeper began anew: its Inspector is folded.
    world.tap(world.one('[data-testid="inspector-conversations-fact"]'), within=15)
    wait(
        "offline disconnected saved-only notice and single same-drive row",
        lambda: "Showing saved links only." in (world.text('[data-testid="node-conversations"]') or "")
        and world.own("document.querySelectorAll('[data-testid=\"node-conversations\"] [data-about-row]').length") == 1,
        25,
    )
    same(
        "Saved" in (world.text('[data-testid="node-conversations"]') or ""),
        True,
        "offline row shows Saved badge",
    )
    world.still("about-node-offline-saved-only")

    offline_about = world.about_node_query(TIDE_NODE)
    same(len(offline_about["rows"]), 1, "offline same-URI query returns only same-drive saved row")
    same(offline_about["rows"][0]["savedNodeId"], same_drive_saved_node, "offline positive control matches")
    assert all(
        one.get("savedNodeId") != wrong_drive_saved_node for one in offline_about["rows"]
    ), f"wrong-drive copy leaked offline: {offline_about!r}"
    same(world.spy.transcript_calls, 0, "zero remote transcript calls across full about_node flow")


def two_about(world):
    """Two conversations about the tide tables, both found: one with a blank line the person
    made under the draft's line, one typed right behind its colon."""
    [first] = world.begin(PICNIC)
    world.bind_drives()
    # keeper's first pass over the folders changes the drives: what is tried here is
    # neither that nor what it does to what was found.
    world.drives_taken_up()
    world.to_folder("Tides")
    row = world.map_row(TIDE_TITLE)

    def ask():
        world.at_rest(lambda: world.box(row))
        world.tap(row)
        world.key("alt+a")
        world.check_exact_draft("asked about the tide tables")

    ask()
    apart = world.send_about("SAY: Asked under the line.", "a blank line first", (first,), apart=True)
    world.shows("Asked under the line.", 40)
    world.found_about(apart)
    world.tap(world.one(AWAY))
    wait("the stone is put away", lambda: not world.own(STANDS), 10)

    ask()
    behind = world.send_about("SAY: Asked behind it.", "right behind the colon", (first, apart))
    world.shows("Asked behind it.", 40)
    world.found_about(apart, behind)
    return apart, behind


def about_apart(world):
    """However the person goes on from the draft's line, under a blank line or right behind
    its colon: both conversations are found as about the node."""
    two_about(world)


def about_kept(world):
    """What was found stays found when the drive changes: another device edits another file
    of it, and both conversations are still about the node, with nobody opening them again."""
    both = two_about(world)
    # On the stone keeper would look at the last one again by itself.
    world.tap(world.one(AWAY))
    wait("the stone is put away", lambda: not world.own(STANDS), 10)
    world.found_about(*both)
    before, after = world.edited_elsewhere()
    print(f"  the drives' revision {before} -> {after}")
    world.found_about(*both)
    # keeper looks at its drives each 5 s: nor does it forget them at the next look.
    time.sleep(12)
    world.found_about(*both)


for one in (
    stone,
    stone_away,
    stone_menu,
    stone_covered,
    stone_small,
    stone_back,
    stone_hears,
):
    one.world = Stone
for one in (asked_about, about_node, about_apart, about_kept):
    one.world = AboutStone
# Two starts anew, a machine to link, and a minute until the folders are taken up.
about_node.limit = 600
about_kept.limit = about_apart.limit = 420
SCENARIOS = [
    stone,
    stone_away,
    stone_menu,
    stone_covered,
    stone_small,
    stone_back,
    stone_hears,
    asked_about,
    about_node,
    about_apart,
    about_kept,
]


def stone_after_window(world):
    """The separate window was the last choice; it is closed and keeper starts
    again. What is pressed on the Companion's stone first after that start is
    done: a row opens the window, and "Open on the stone" stands on the stone at
    the first press of a mouse that moves to it and does not wait. A press that
    comes with the buttons chooses the row under them, and the next one is the
    button's; where the pointer never moved the stone says so first."""
    [first] = world.begin(PICNIC)
    world.opened(first)
    row = world.map_row("Plan the picnic")
    act = "[...document.querySelectorAll('.place-stone-act')].find((e) => /^Open on the stone/.test(e.textContent.trim()))"

    def anew():
        world.tap(world.named("Separate window"))
        world.state("ready", place="window")
        wait("the window", lambda: world.windows("Companion"))
        time.sleep(1)
        world.close("Companion")
        world.close("keeper")
        world.app.wait(20)
        world.keeper()
        world.place_on_map("Companion")
        time.sleep(1)

    def places():
        """On the row's words, and on its button."""
        world.run("xdotool", "windowactivate", "--sync", world.windows("keeper")[-1])
        time.sleep(0.5)
        left, top = world.corner()
        x, y, width, height = world.box(row)
        words = left + round(x + 60), top + round(y + height / 2)
        x, y, width, height = world.box(act)
        return words, (left + round(x + width / 2), top + round(y + height / 2))

    def button():
        """As a hand does it: to the row, on to the button in some 0.3 s, and pressed."""
        (x, y), (to_x, to_y) = places()
        way = ["mousemove", x, y, "sleep", 0.2]
        for step in range(1, 13):
            way += ["mousemove", round(x + (to_x - x) * step / 12), round(y + (to_y - y) * step / 12), "sleep", 0.025]
        world.run("xdotool", *way, "click", 1)

    def the_rows():
        time.sleep(1)
        said = world.own(f"({row}).closest('.place-row').className")
        assert "journey-face-row-selected" in said, said
        same(world.state()["state"], "none", "nothing opened")

    def on_stone():
        world.state("ready", place="inside")
        wait("the conversation's stone", lambda: world.own(STANDS))

    for turn in ("the button", "the row, then the button", "too soon, and again", "never moved, told, and again"):
        print(" ", turn)
        anew()
        if turn == "the button":
            button()
        elif turn.startswith("the row"):
            world.twice(row)
            world.state("ready", place="window")
            wait("the window the row opened", lambda: world.windows("Companion"))
            time.sleep(1)
            button()
        else:
            words, there = places()
            # Two moves at once come to the page as one, which never left where it began.
            began = ["mousemove", *words, "sleep", 0.05] if turn.startswith("too soon") else []
            world.run("xdotool", *began, "mousemove", *there, "click", 1)
            the_rows()
            if turn.startswith("never"):
                world.run("xdotool", "click", 1)
                says = wait("why nothing opened", lambda: world.text(".place-stone-refusal"), 5)
                print("  the stone says:", says)
                assert "was not pressed yet" in says, says
                world.shot("told")
                the_rows()
            world.run("xdotool", "click", 1)
        on_stone()


SCENARIOS.append(stone_after_window)
stone_after_window.world = Stone


def links_left_open(world):
    """The list of links is left open on the stone: in the whole window T3 is seen, and on
    the stone again too. The link is of a drive that keeper can read whole."""
    from joint import IN_WINDOW, lies, one_load

    first, _ = world.begin(PICNIC, GARDEN)
    world.bind_drives()
    world.opened(first)
    world.keep()
    # What the person sent is a link of the conversation's; what an agent began it with is none.
    # It is sent before the stone stands: keeper reads the links there, and not again so soon.
    world.write(f"SAY: First {TIDE_LINK} and then the boats.")
    world.key("Return")
    world.shows("and then the boats.", 20)
    wait("it is sent", lambda: world.draft() == "", 10)
    world.write("Bring the blanket")
    world.from_the_list("Plan the picnic", first)
    links = (
        f"[...document.querySelectorAll('{BAR} button')]"
        ".find((e) => /^\\d+ links?$/.test(e.textContent.trim()))"
    )
    world.tap(links, within=40)
    world.hidden_now("the list of links stands there")
    world.still("links")
    world.tap(world.one(FILL))
    wait("the whole window", lambda: world.own(IN_WINDOW))
    world.shown_now("in the whole window")
    lies(world, "window")
    time.sleep(1)
    same(world.on_screen(), True, "it stays")
    world.tap(world.one(SHRINK))
    wait("the stone", lambda: not world.own(IN_WINDOW))
    world.shown_now("on the stone, and not the list of links")
    lies(world, "stone")
    one_load(world, "Bring the blanket", "after the links")


links_left_open.world = AboutStone
SCENARIOS.append(links_left_open)
