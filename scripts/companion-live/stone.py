"""T3 Code's client on the map's large stone (D-122), for `inside.py`: from a row
of the map to the stone, to the whole window and back by one key and by the
buttons, what covers it, too little room, a step back, dictation, and a node
asked about. The page and the person's hand are `joint.Whole`'s.
"""
import hashlib
import json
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


HARBOR_SERVER = "http://127.0.0.1:9"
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
LINKED_OTHERS_SWITCH = "Show conversations of my other machines"
ABOUT_POLL_INTERVAL_S = 0.30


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


class AboutStone(Stone):
    """Isolated synthetic drive with a file-backed Markdown note (carrying a content
    canary), two drives (`files` and `alt`), a sessions folder, and independent
    synthetic T3 server counter queries for `asked_about` and `about_node`."""

    def __init__(self, options):
        super().__init__(options)
        self._read_tokens = {}
        self._http = build_opener(ProxyHandler({}))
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

    def _replica_path(self):
        data = self.home / "data/dev.tgorka.keeper"
        name = f"127.0.0.1_9-{hashlib.sha256(HARBOR_SERVER.encode()).hexdigest()[:32]}"
        return data / "hq/servers" / name / DRIVE / f"{ACTOR}.sqlite"

    def _queue_path(self):
        return self._replica_path().with_name(f"{ACTOR}.graph-queue")

    def _seed_rows(self, rows):
        assert self.seed, "the whole keeper's scenarios need --seed"
        subprocess.run(
            [self.seed, self._replica_path(), DRIVE, "c1"],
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
        self.call("files_set_folder", domain=DRIVE, drive="files", folder=str(self.drive_folder))
        self.call("files_set_roles", domain=DRIVE, drive="files", roles={"sessions": "60-sessions"})
        self.call("files_pin", domain=DRIVE, drive="files", path="60-sessions")
        self.call("files_set_folder", domain=DRIVE, drive="alt", folder=str(self.alt_folder))

    def call_raw(self, command, **arguments):
        said = self.own(
            f"window.__TAURI_INTERNALS__.invoke({json.dumps(command)}, {json.dumps(arguments)})"
            ".then((value) => ({ value: value ?? null }), (error) => ({ error }))"
        )
        assert said is not None, f"{command}: keeper's page did not answer"
        return said

    @staticmethod
    def _is_busy_error(error):
        if isinstance(error, dict):
            return error.get("code") == "REFUSED" and error.get("reason") == "neighbours_busy"
        return False

    def active_threads(self):
        return self.call("core_call", operation="companion.threads", input={"shelf": "active"}) or {}

    def about_node_raw(self, target_id=TIDE_NODE, domain=DRIVE, server=HARBOR_SERVER):
        return self.call_raw(
            "core_call",
            operation="companion.about_node",
            input={"server": server, "domain": domain, "nodeId": target_id},
        )

    def about_node_query(self, target_id=TIDE_NODE, domain=DRIVE, server=HARBOR_SERVER):
        elapsed = time.monotonic() - self._last_about_at
        if elapsed < ABOUT_POLL_INTERVAL_S:
            time.sleep(ABOUT_POLL_INTERVAL_S - elapsed)
        self._last_about_at = time.monotonic()
        said = self.about_node_raw(target_id=target_id, domain=domain, server=server)
        assert "error" not in said, f"companion.about_node: {said['error']!r}"
        return said["value"]

    def wait_about_node(self, what, predicate, target_id=TIDE_NODE, within=30):
        """Poll `companion.about_node` spaced past the 250 ms cooldown, tolerating ONLY
        the documented `REFUSED / neighbours_busy` refusal while propagating all others."""
        def step():
            elapsed = time.monotonic() - self._last_about_at
            if elapsed < ABOUT_POLL_INTERVAL_S:
                time.sleep(ABOUT_POLL_INTERVAL_S - elapsed)
            self._last_about_at = time.monotonic()
            said = self.about_node_raw(target_id=target_id)
            if "error" in said:
                if self._is_busy_error(said["error"]):
                    return None
                raise AssertionError(
                    f"{what}: unexpected companion.about_node error: {said['error']!r}"
                )
            ans = said["value"]
            return ans if predicate(ans) else None

        return wait(what, step, within, ABOUT_POLL_INTERVAL_S)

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

    def raw_draft(self):
        raw = self.view(f"{self.COMPOSER}?.innerText ?? null")
        return None if raw is None else raw.replace("\r\n", "\n")

    def check_exact_draft(self, how, title=TIDE_TITLE, target_id=TIDE_NODE, canary=TIDE_CANARY):
        self.state("ready", within=40)
        wait(f"T3 is visible for draft ({how})", self.on_screen, 15)
        expected_line = f'About "{title}" (keeper://d/{DRIVE}/node/{target_id}):'
        wait(
            f"the exact editable draft is in the composer ({how})",
            lambda: (self.raw_draft() or "").rstrip("\n") == expected_line,
            25,
        )
        editable = self.view(
            f"Boolean({self.COMPOSER} && ({self.COMPOSER}.isContentEditable || {self.COMPOSER}.tagName === 'TEXTAREA'))"
        )
        same(editable, True, f"composer is editable ({how})")
        draft = self.raw_draft() or ""
        assert canary not in draft, f"content canary leaked into draft ({how}): {draft!r}"
        non_empty_lines = [part for part in draft.splitlines() if part.strip()]
        same(non_empty_lines, [expected_line], f"entire expected subject line ({how}): {draft!r}")
        trailing = draft[len(expected_line) :]
        assert draft.startswith(expected_line) and trailing in ("\n", "\n\n"), (
            f"unexpected draft layout after subject line ({how}): {draft!r}"
        )
        same(self.state()["threadId"], None, f"no conversation was made of it ({how})")
        return draft

    def clear_composer(self, how="discard"):
        """Actually empty T3's composer with Ctrl+A + BackSpace and prove it is blank
        so an earlier draft can never satisfy a subsequent source check."""
        self.press_in(self.COMPOSER)
        wait(f"composer focused for clear ({how})", self.in_view, 10)
        self.key("ctrl+a", "BackSpace")
        wait(
            f"composer genuinely empty ({how})",
            lambda: (self.raw_draft() or "").strip() == "",
            10,
        )
        same((self.raw_draft() or "").strip(), "", f"composer cleared ({how})")

    def discard_draft(self, how="discard"):
        if self.on_screen():
            self.clear_composer(how)
        if self.views() == "Companion":
            self.key("shift+F11")
            wait("returned to River from full-screen draft", lambda: self.views() in ("River", "Atlas"), 15)
        if self.own(STANDS):
            if self.on_screen() and (self.raw_draft() or "").strip() != "":
                self.clear_composer(how)
            self.tap(self.one(AWAY))
            self.hidden_now(f"put away discarded draft ({how})")
            wait(f"stone closed ({how})", lambda: not self.own(STANDS), 10)

    def open_file_ask_button(self):
        """Press `Ask about this file` in the open file bar (or its More overflow menu)."""
        direct = self.named("Ask about this file", "button")
        if self.own(f"Boolean({direct})"):
            self.tap(direct, within=15)
            return
        more = self.named("More", "button")
        wait("file bar More button", lambda: self.own(f"Boolean({more})"), 15)
        self.tap(more, within=15)
        self.tap(self.named("Ask about this file", "[role=menuitem]"), within=15)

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
        `graph.edit` (`document_facts::read`) from `<actor>.graph-queue`, commit them as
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
                    "target": {"server": HARBOR_SERVER, "domain": DRIVE},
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
    world.tap(world.named("Ask about this…", "[role=menuitem]"), within=15)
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
    if world.own(STANDS):
        world.check_exact_draft("returned to stone")
    world.discard_draft("menu")
    assert_unchanged("after menu discard")

    # 2. Inspector path with held Enter: waits for keyup and never sends or repeats into T3.
    world.tap(row)
    ask_btn = world.one('[data-testid="inspector-ask-about"]')
    wait("Inspector Ask button", lambda: world.own(f"Boolean({ask_btn})"), 15)
    world.own(f"({ask_btn}.focus(), 1)")
    world.run("xdotool", "keydown", "Return")
    time.sleep(0.5)
    world.run("xdotool", "keyup", "Return")
    world.check_exact_draft("inspector held Enter")
    assert_unchanged("after inspector held Enter")
    world.discard_draft("inspector held Enter")
    assert_unchanged("after inspector held Enter discard")

    # 3. Linux Alt+A on the selected row.
    world.tap(row)
    world.key("alt+a")
    world.check_exact_draft("Alt+A")
    assert_unchanged("after Alt+A")
    world.discard_draft("Alt+A")
    assert_unchanged("after Alt+A discard")

    # 4. File path: open the file-backed node and activate `Ask about this file`.
    world.twice(row)
    wait(
        "file viewer opened for Tide tables",
        lambda: world.own(f"Boolean({world.named('Ask about this file', 'button')}) || Boolean({world.named('More', 'button')})"),
        20,
    )
    world.open_file_ask_button()
    world.check_exact_draft("Ask about this file")
    assert_unchanged("after Ask about this file")
    world.discard_draft("Ask about this file")
    assert_unchanged("after file discard")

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

    # Initial empty control + documented `neighbours_busy` cooldown check before Send.
    initial_about = world.about_node_query(TIDE_NODE)
    same(initial_about["rows"], [], "initial empty about_node before Send")
    immediate_followup = world.about_node_raw(TIDE_NODE)
    if "error" in immediate_followup:
        same(
            world._is_busy_error(immediate_followup["error"]),
            True,
            f"immediate follow-up within cooldown returns only documented neighbours_busy: {immediate_followup['error']!r}",
        )
    recovered_empty = world.wait_about_node(
        "about_node recovers cleanly after cooldown",
        lambda ans: isinstance(ans, dict) and ans.get("rows") == [],
        within=10,
    )
    same(recovered_empty["rows"], [], "empty about_node after cooldown recovery")

    # Exercise Alt+A, open file, and held Enter with real composer clears before Send.
    world.key("alt+a")
    world.check_exact_draft("about_node Alt+A before Send")
    world.discard_draft("about_node Alt+A")

    world.twice(row)
    wait(
        "file viewer opened",
        lambda: world.own(f"Boolean({world.named('Ask about this file', 'button')}) || Boolean({world.named('More', 'button')})"),
        20,
    )
    world.open_file_ask_button()
    world.check_exact_draft("about_node file before Send")
    world.discard_draft("about_node file")
    back_btn = world.one(".journey-file-back")
    if world.own(f"Boolean({back_btn})"):
        world.tap(back_btn, within=15)

    # Held Enter on Inspector Ask button, then deliberately send in T3's composer.
    world.tap(row)
    ask_btn = world.one('[data-testid="inspector-ask-about"]')
    wait("Inspector Ask button", lambda: world.own(f"Boolean({ask_btn})"), 15)
    world.own(f"({ask_btn}.focus(), 1)")
    world.run("xdotool", "keydown", "Return")
    time.sleep(0.5)
    world.run("xdotool", "keyup", "Return")
    world.check_exact_draft("about_node inspector held Enter")
    world.press_in(world.COMPOSER)
    world.type("SAY: Checked winter tides.")
    world.key("Return")
    sent_thread = wait(
        "new conversation thread id after Send",
        lambda: world.state()["threadId"] if world.state()["threadId"] not in (None, first) else None,
        40,
    )
    world.shows("Checked winter tides.", 40)

    # Deterministic wait for the local observation spaced past the 250 ms cooldown.
    observed = world.wait_about_node(
        "local observation records sent_thread in companion.about_node",
        lambda ans: isinstance(ans, dict)
        and len(ans.get("rows") or []) == 1
        and ans["rows"][0].get("threadId") == sent_thread,
        within=30,
    )
    same(len(observed["rows"]), 1, "exactly one observed result")
    same(observed["rows"][0]["relation"], "about", "exact about relation")

    # Seed a same-ID linked decoy on `birch` (referencing the same link) while linked machines are enabled,
    # and wait until it is actually observed on the active linked shelf before checking about_node.
    world.far.conversation_of(
        sent_thread,
        "Linked decoy same ID",
        f'About "{TIDE_TITLE}" ({TIDE_LINK}):\n\nSAY: Remote decoy should never be fetched.',
    )
    far_env = world.far.environment()
    wait(
        "linked decoy thread observed on active shelf before about_node check",
        lambda: any(
            one.get("id") == sent_thread
            and (one.get("machine") or {}).get("environmentId") == far_env
            and (one.get("machine") or {}).get("here") is False
            for one in (world.active_threads().get("rows") or [])
        ),
        30,
        0.3,
    )
    after_decoy = world.about_node_query(TIDE_NODE)
    same(len(after_decoy["rows"]), 1, "same-ID linked decoy never adds a duplicate row")
    same(after_decoy["rows"][0]["environmentId"], world.environment(), "row belongs strictly to local environment")
    same(world.spy.transcript_calls, 0, "zero remote transcript calls after observed decoy")

    if world.own(STANDS):
        world.tap(world.one(AWAY))
        world.hidden_now("put away observed conversation")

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

    # Reopen via keyboard (Enter) and assert unchanged server counters, same visit, and keyboard return.
    counters_before_reopen = world.server_counters()
    world.own(f"({row_btn}.focus(), 1)")
    world.key("Return")
    world.state("ready", threadId=sent_thread, within=30)
    world.shows("Checked winter tides.")
    same(world.state()["threadId"], sent_thread, "opened exact thread")
    same(world.server_counters(), counters_before_reopen, "server message/run/approval counts unchanged on reopen")
    # Keyboard return: F6 to stone bar -> Escape returns to the same node visit with Inspector restored.
    world.key("F6")
    wait("stone bar focused", lambda: world.own(f"document.hasFocus() && document.activeElement?.closest('{BAR}') !== null"), 10)
    world.key("Escape")
    world.hidden_now("keyboard return off stone")
    wait("returned to Tides folder visit", lambda: "Tides" in (world.own(MAP) or ""), 15)
    wait(
        "Inspector restored on keyboard return",
        lambda: world.own("document.querySelector('[data-testid=\"node-conversations\"]') !== null"),
        15,
    )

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
    wrong_drive_rel = "60-sessions/active/wrong-drive/conversations/wrong-drive-chat.md"
    wrong_drive_disk = world.alt_folder / wrong_drive_rel
    wrong_drive_disk.parent.mkdir(parents=True, exist_ok=True)
    wrong_drive_disk.write_text(saved_text.replace(sent_thread, f"{sent_thread}-wrong-drive"), "utf-8")

    # Drive keeper's real production `graph.edit` (`add_entry` -> `document_facts::read`) for both
    # the same-drive saved Chat Log (`files`) and the wrong-drive copy (`alt`), then cold-restart.
    same_drive_saved_node, wrong_drive_saved_node = world.ingest_saved_files_via_production(
        [("files", saved_rel), ("alt", wrong_drive_rel)]
    )

    # Confirm the wrong-drive node actually exists in the domain graph before checking isolation.
    wrong_view = world.call(
        "core_call",
        operation="graph.view_node",
        input={"target": {"server": HARBOR_SERVER, "domain": DRIVE}, "node": wrong_drive_saved_node},
    )
    same(wrong_view.get("ok"), True, "wrong-drive saved Chat Log ingested into domain graph")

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
    fact = world.one('[data-testid="inspector-conversations-fact"]')
    if world.own(f"Boolean({fact})"):
        world.tap(fact)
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
for one in (asked_about, about_node):
    one.world = AboutStone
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
