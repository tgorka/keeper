"""keeper's whole page and T3 Code's client over it, for `inside.py`: the real
window, menu, map, list and slot, pressed as a person presses them. Nothing of
the page's is called here: where a thing is, is asked of the page, and what is
done is done by the pointer and the keys.
"""
import concurrent.futures
import hashlib
import json
import os
import re
import signal
import sqlite3
import subprocess
import sys
import time

from page import Page
from inside import HERE, World, copied, draggable, picture, pictures, same, wait, went_along

# A drive of the test's own on this device; its server answers nobody.
DRIVE = "harbor"
ACTOR = "a1"


def node_id(n):
    return f"01JH{n:022}"


def drive_rows():
    """Harbor › Boats › Sailing boats, whose list is long, with a few beside it."""
    who = {"author_actor": "server", "author_client": "server"}
    at = {"created_event_id": "e", "updated_event_id": "e", "lifecycle": "active", "revision": "1"}
    rows, edges = [], []

    def put(n, kind, title, holder=None):
        properties = {"okf:profile_version": 2} if holder is None else {}
        rows.append(
            [
                "kg_nodes",
                {
                    "graph": DRIVE,
                    "id": node_id(n),
                    "kind": kind,
                    "title": title,
                    "description": None,
                    "description_source_id": None,
                    "properties": json.dumps(properties),
                    "merged_into_id": None,
                    "lifecycle_revision": "1",
                }
                | who
                | at,
            ]
        )
        if holder is not None:
            edges.append(
                [
                    "kg_edges",
                    {
                        "graph": DRIVE,
                        "id": node_id(9000 + len(edges)),
                        "from_id": node_id(holder),
                        "to_id": node_id(n),
                        "type": "contains",
                        "properties": "{}",
                    }
                    | who
                    | at,
                ]
            )

    put(1, "Collection", "Harbor")
    for n, title in ((10, "Boats"), (20, "Tides"), (30, "Crew")):
        put(n, "Collection", title, 1)
    for n, title in ((11, "Rowing boats"), (12, "Sailing boats")):
        put(n, "Collection", title, 10)
    for n in range(60):
        put(100 + n, "Resource", f"Boat {n + 1:02}, on the north quay", 12)
    put(21, "Resource", "Tide tables for the winter", 20)
    return rows + edges


class Whole(World):
    """A keeper past its first run, with a drive on it, and its own page in sight."""

    size = 1416, 910
    # The drive's server. Here nobody answers.
    harbor = "http://127.0.0.1:9"

    def __init__(self, options):
        super().__init__(options)
        scenario = globals().get(options.child)
        self.size = getattr(scenario, "size", self.size)
        self.scale = getattr(scenario, "scale", self.scale)
        self.pages = {}
        self.screen = tuple(one * self.scale for one in self.size)

    def display(self):
        super().display()
        if self.scale != 1 and not self.wayland:
            self.env["GDK_SCALE"] = str(self.scale)
        # Still water, so that two pictures are the same.
        gtk = self.home / "config/gtk-3.0"
        gtk.mkdir()
        (gtk / "settings.ini").write_text("[Settings]\ngtk-enable-animations=false\n")

    def dress(self):
        """Nothing is laid over keeper's page here; its window has the scenario's size."""
        self.resize(*self.size)

    def resize(self, width, height):
        self.size = width, height

        def sized():
            # It opens as large as the screen, and keeps to that while it is so.
            window = self.windows("keeper")[-1]
            self.run("xdotool", "windowactivate", "--sync", window)
            self.run("xdotool", "key", "super+u")
            self.run("xdotool", "windowsize", window, width * self.scale, height * self.scale)
            self.run("xdotool", "windowmove", window, 0, 0)
            time.sleep(0.4)
            now = self.own("[innerWidth, innerHeight]")
            self.seen = [now, self.run("xdotool", "getwindowgeometry", window)]
            return now == [width, height]

        # Its page is slow to begin on a machine with much to do.
        wait("the window's size", sized, 40)

    def replica(self):
        """Where keeper has the drive's rows on this device."""
        of = self.harbor.removeprefix("http://").replace(":", "_")
        name = f"{of}-{hashlib.sha256(self.harbor.encode()).hexdigest()[:32]}"
        return self.home / "data/dev.tgorka.keeper/hq/servers" / name / DRIVE / f"{ACTOR}.sqlite"

    def settle_in(self):
        """keeper's data as a device has it that is set up and holds one drive."""
        data = self.home / "data/dev.tgorka.keeper"
        data.mkdir(parents=True, mode=0o700)
        server = self.harbor
        with sqlite3.connect(data / "keeper.db") as settings:
            settings.execute("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            settings.executemany(
                "INSERT INTO settings(key, value) VALUES (?, ?)",
                [
                    ("sdk_encryption", "off"),
                    ("ui.first_run_setup_skipped", "1"),
                    ("agents.server_url", server),
                ],
            )
        settings.close()
        device = {"token": "keeper-test", "actorId": ACTOR, "clientId": "c1", "name": "x"}
        secrets = self.home / "secrets.json"
        secrets.write_text(json.dumps({f"agents-server/{server}": json.dumps(device)}))
        secrets.chmod(0o600)
        self.replica().parent.mkdir(parents=True, mode=0o700)
        assert self.seed, "the whole keeper's scenarios need --seed"
        subprocess.run(
            [self.seed, self.replica(), DRIVE, "c1"],
            input=json.dumps(drive_rows()),
            text=True,
            check=True,
            env=self.env,
            timeout=60,
        )

    def asked(self, origin, expression):
        """As a `World` asks, over one socket for each page: a page is asked often here."""
        try:
            if origin not in self.pages:
                self.pages[origin] = Page(self.inspector, origin)
            return json.loads(self.pages[origin].value(expression))
        except (SystemExit, OSError, ValueError, TypeError, KeyError):
            # It threw, went, or its process is another one now: found anew next time.
            gone = self.pages.pop(origin, None)
            if gone is not None:
                gone.close()
            return None

    # ------------------------------------------------------- the person's hand

    def box(self, element, within=12):
        """Where `element` (an expression) is on keeper's page: x, y, width, height. Not at
        the window's very edge, where a press takes hold of the window."""
        return wait(
            f"{element} is in sight",
            lambda: self.own(
                f"(() => {{ const e = {element}; if (!e) return null;"
                " e.scrollIntoView({ block: 'nearest' });"
                " let r = e.getBoundingClientRect();"
                " if (r.bottom > innerHeight - 20) { e.scrollIntoView({ block: 'center' }); r = e.getBoundingClientRect(); }"
                " return r.width > 0 && r.height > 0 ? [r.x, r.y, r.width, r.height] : null; })()"
            ),
            within,
        )

    def press(self, x, y, button=1, title="keeper"):
        super().press(x * self.scale, y * self.scale, button, title)

    def tap(self, element, button=1, within=12):
        """Press an element of keeper's own page, once it rests and is what lies there."""
        last = [None]

        def there():
            box = self.box(element, within)
            x, y = box[0] + box[2] / 2, box[1] + box[3] / 2
            clear = self.own(
                f"(() => {{ const e = {element}, at = document.elementFromPoint({x}, {y});"
                " return Boolean(e) && (e.contains(at) || at?.contains(e) === true); })()"
            )
            rests, last[0] = box == last[0], box
            return (x, y) if rests and clear else None

        self.press(*wait(f"{element} can be pressed", there, within), button)

    @staticmethod
    def one(css):
        return f"document.querySelector({json.dumps(css)})"

    @staticmethod
    def named(name, css="button, a, [role=menuitem], [role=switch], [role=treeitem], [role=option]"):
        """The first in sight of that name, by its label or its words."""
        return (
            f"[...document.querySelectorAll({json.dumps(css)})].find((e) =>"
            f" e.getClientRects().length > 0 && [e.getAttribute('aria-label'), e.textContent.trim()]"
            f".includes({json.dumps(name)}))"
        )

    def text(self, css):
        return self.own(f"{self.one(css)}?.innerText ?? null")

    def twice(self, element, dx=60):
        """Double-click near an element's left end, as a row of the map is opened."""
        x, y, _, height = self.box(element)
        left, top = self.corner()
        at = left + round((x + dx) * self.scale), top + round((y + height / 2) * self.scale)
        self.run("xdotool", "mousemove", "--sync", *at)
        time.sleep(0.15)
        self.run("xdotool", "click", "--repeat", 2, "--delay", 90, 1)

    def still(self, name):
        """A picture once two in a row are the same, or after some seconds of a page that moves."""
        last = None
        for _ in range(8):
            file = self.shot(name)
            now = hashlib.sha256(self.run("convert", file, "-depth", "8", "txt:-").encode()).digest()
            if now == last:
                break
            last = now
            time.sleep(0.4)
        return file

    @staticmethod
    def at_rest(ask, within=12):
        """What `ask` answers once it has answered the same for a second."""
        until, last, since = time.monotonic() + within, object(), time.monotonic()
        while time.monotonic() < until:
            now = ask()
            if now != last:
                last, since = now, time.monotonic()
            elif time.monotonic() - since > 1:
                return now
            time.sleep(0.2)
        raise AssertionError(f"it never came to rest (last: {last!r})")

    # ------------------------------------------------------- how it is begun

    def begin(self, *conversations):
        """The server with its conversations and a keeper that never heard of it,
        at once; then the person switches the companion on and connects it."""
        self.display()
        self.base = self.home / "t3"

        def serve():
            self.server()
            return [self.conversation(*one) for one in conversations]

        with concurrent.futures.ThreadPoolExecutor(1) as beside:
            served = beside.submit(serve)
            self.settle_in()
            self.keeper()
            ids = served.result()
        self.join()
        return ids

    SWITCH = (
        "[...document.querySelectorAll('[role=switch]')].find((e) =>"
        " e.closest('section')?.querySelector('h3')?.textContent === 'Companion')"
    )

    def says(self, text, within=20):
        wait(
            f"keeper says {text!r}",
            lambda: self.own(f"document.body.innerText.includes({json.dumps(text)})"),
            within,
        )

    def side_menu(self):
        """These scenarios go by keeper's side menu, which is hidden until somebody asks for it."""
        kept = "(localStorage.getItem('keeper.cookies') ?? '').includes('keeper_side_menu=shown%3A1')"
        wait("the map", lambda: self.own("document.querySelector('.journey-map') !== null"), 30)
        if not self.own(kept):
            self.key("alt+shift+b")
        wait("the side menu", lambda: self.own(f"{kept} && document.querySelector('nav[aria-label=Views]') !== null"))

    def join(self):
        self.side_menu()
        self.tap(self.named("Settings"))
        self.tap(self.named("Agents & voice"))
        self.tap(self.SWITCH)
        self.tap(self.named("Connect"), within=20)
        self.says("Connected to T3 Code", 30)

    def go(self, view):
        self.tap(self.named(view, "nav[aria-label=Views] button"))

    def views(self):
        """The view the menu says keeper shows."""
        return self.own(
            "(() => { const e = document.querySelector('nav[aria-label=Views] [aria-current=page]');"
            " return e?.getAttribute('aria-label') ?? e?.innerText.trim() ?? null; })()"
        )

    def place_on_map(self, title):
        """Go to a feature's stone from the map's own list of places."""
        self.go("River")
        self.tap("document.getElementById('journey-places')", within=20)
        self.tap(
            "[...document.querySelectorAll('.places-go')].find((e) =>"
            f" e.querySelector('.places-name')?.textContent === {json.dumps(title)})",
            within=20,
        )
        wait(f"the stone {title}", lambda: self.text(".place-stone-title") == title)

    def map_row(self, title):
        return (
            "[...document.querySelectorAll('[data-place-row], .journey-face-row [data-row], [data-vrow]')]"
            f".find((e) => e.innerText.includes({json.dumps(title)}))"
        )

    def flag_up(self):
        """The Companion place gets its flag."""
        self.place_on_map("Companion")
        self.tap("[...document.querySelectorAll('.journey-view button')].find((e) => e.textContent.trim() === 'Pin')")
        wait("the flag", lambda: self.own(self.one(self.FLAG)[:-1] + ") !== null"))

    FLAG = '[data-place-pin="companion"]'

    # --------------------------------------------------- T3's client in its slot

    SLOT_BOX = (
        "(() => { const r = document.querySelector('[data-slot=companion-inside]')"
        "?.getBoundingClientRect(); return r ? [r.x, r.y, r.width, r.height] : null; })()"
    )

    def slot(self):
        return self.own(self.SLOT_BOX)

    def slot_says(self):
        return self.text("[data-slot=companion-inside]")

    def list_row(self, title):
        return (
            "[...document.querySelectorAll('[data-slot=agents-sidebar] [data-thread]')]"
            f".find((e) => e.innerText.includes({json.dumps(title)}))"
        )

    def in_view(self):
        return self.view("document.hasFocus()") is True

    def middle_in(self, element):
        x, y = self.middle(element)
        left, top, *_ = self.slot()
        return left + x, top + y

    def press_in(self, element, button=1):
        self.press(*self.middle_in(element), button)

    def on_screen(self):
        """T3's page is drawn at the middle of the slot: asked of the screen itself."""
        return self.view("document.visibilityState") == "visible"

    def colours(self, file, spots):
        """The colours at these places of the page in a picture."""
        ask = "\\n".join(
            f"%[hex:p{{{round(x * self.scale)},{round(y * self.scale)}}}]" for x, y in spots
        )
        return [one[:6].lower() for one in self.run("convert", file, "-depth", "8", "-format", ask, "info:").split()]

    def stands(self, name):
        """T3's client is exactly over the slot: its size by its own page, its four
        corners and what lies one point beside them by the screen; keeper's page
        is drawn around it. The picture has the marks in it."""
        ink = "d0208a"
        self.view(
            "(() => { document.getElementById('corners')?.remove();"
            " const all = document.body.appendChild(document.createElement('div')); all.id = 'corners';"
            " for (const at of ['left:0;top:0', 'right:0;top:0', 'left:0;bottom:0', 'right:0;bottom:0'])"
            " Object.assign(all.appendChild(document.createElement('i')), { style:"
            f" 'position:fixed;width:6px;height:6px;z-index:2147483647;background:#{ink};' + at }});"
            " return 1; })()"
        )
        wide, high = self.size

        def exact():
            # On its way from the stone to the window there is none for a moment.
            x, y, width, height = self.slot() or (0, 0, 0, 0)
            if not width:
                return None
            inner = self.view("[innerWidth, innerHeight]")
            right, bottom, d = x + width, y + height, 1.5
            corners = [(x + d, y + d), (right - d, y + d), (x + d, bottom - d), (right - d, bottom - d)]
            beside = [(x - d, y + d), (right - d, y - d), (x - d, bottom - d), (x + d, y - d)]
            file = self.shot(name)
            seen = self.colours(file, corners + beside)
            self.seen = [(x, y, width, height), inner, seen]
            well = (
                inner == [width, height]
                and seen[:4] == [ink] * 4
                and ink not in seen[4:]
                and (right, bottom) == (wide, high)
            )
            return (x, y, width, height) if well else None

        at = wait(f"T3 stands exactly in the slot ({name})", exact, 15, 0.3)
        # Nothing of keeper's reaches into it.
        same(
            self.own(
                f"(() => {{ const [x, y, w, h] = {json.dumps(at)};"
                " const slot = document.querySelector('[data-slot=companion-inside]');"
                " return [[0.02, 0.02], [0.98, 0.02], [0.5, 0.5], [0.02, 0.98], [0.98, 0.98]].every(([a, b]) =>"
                " slot.contains(document.elementFromPoint(x + w * a, y + h * b))); })()"
            ),
            True,
            "nothing of keeper's lies on the slot",
        )
        # keeper's own page is drawn: its rail, bar and list hold many colours.
        x, y, *_ = at
        parts = {"rail": (0, 40, 48, 400), "bar": (48, 0, wide - 48, 40)}
        if x > 48:
            parts["list"] = (48, 120, x - 48, 400)
        for part, (a, b, w, h) in parts.items():
            crop = "x".join(str(round(one * self.scale)) for one in (w, h))
            crop += f"+{round(a * self.scale)}+{round(b * self.scale)}"
            many = int(self.run("convert", self.shots / f"inside-{self.name}-{name}.png", "-crop", crop,
                                "+repage", "-format", "%k", "info:"))
            assert many > 20, f"keeper's {part} is not drawn ({many} colours)"
        self.view("(document.getElementById('corners').remove(), 1)")
        return at

    def opened(self, thread, says="Pack the sandwiches."):
        """The companion from the menu, and once it is signed in a conversation
        from its list (`hasty` does not wait for that)."""
        self.go("Companion")
        self.state("ready", within=40)
        wait("T3 is signed in", lambda: self.view("location.pathname") not in (None, "/pair", "/"), 20)
        self.tap(f"document.querySelector('[data-slot=agents-sidebar] [data-thread=\"{thread}\"]')")
        self.state("ready", threadId=thread, within=20)
        self.shows(says)

    def keep(self):
        """A mark in T3's page that a load takes away."""
        self.view("(window.kept = 1)")

    def kept(self, what="the same page"):
        same(self.view("window.kept"), 1, what)

    def hidden_now(self, what):
        wait(f"T3 is hidden: {what}", lambda: not self.on_screen(), 6)

    def shown_now(self, what):
        wait(f"T3 is back: {what}", self.on_screen, 6)


PICNIC = ("Plan the picnic", "SAY: Pack the sandwiches.")
GARDEN = ("Water the garden", "SAY: The tomatoes first.")


def ways(world):
    """Connected by the person's hand; a conversation opened from the map's place,
    from the menu and from the list. T3 stands exactly in the slot, with the list
    and without it, in a wide window and in a narrow one."""
    first, second = world.begin(PICNIC, GARDEN)
    world.place_on_map("Companion")
    world.still("map")
    began = time.monotonic()
    world.twice(world.map_row("Plan the picnic"))
    world.state("ready", threadId=first, within=40)
    print(f"  ready {time.monotonic() - began:.1f} s after the press")
    world.shows("Pack the sandwiches.")
    wait("the keyboard is in T3", world.in_view)
    world.keep()
    # From the map it stands on the stone (`stone.py`); the bar's button gives it the window.
    same(world.own("document.querySelector('[data-place-stone=conversation]') !== null"), True, "on the stone")
    world.tap(world.one("[data-slot=companion-fill]"))
    same(world.stands("wide"), (336, 40, 1080, 870), "beside the list")

    # The list away and back, by its button.
    world.tap(world.one("[data-slot=companion-conversations]"))
    same(world.stands("wide-folded"), (48, 40, 1368, 870), "without the list")
    world.tap(world.one("[data-slot=companion-entry]"))
    wait("the menu's entry brings the list", lambda: world.slot()[0] == 336)

    # From the list; then away, and back from the menu.
    world.tap(world.list_row("Water the garden"))
    world.state("ready", threadId=second)
    world.shows("The tomatoes first.")
    world.go("Files")
    world.hidden_now("Files is shown")
    world.go("Companion")
    world.shown_now("from the menu")
    same(world.state()["threadId"], second, "the same conversation")

    # A narrow window: the list is away by itself, and stands in T3's place while
    # it is picked from.
    world.resize(960, 640)
    same(world.stands("narrow"), (48, 40, 912, 600), "narrow")
    world.tap(world.one("[data-slot=companion-conversations]"))
    world.hidden_now("the list stands there")
    world.still("narrow-list")
    world.tap(world.list_row("Plan the picnic"))
    world.state("ready", threadId=first)
    world.shown_now("one was picked")
    same(world.stands("narrow-picked"), (48, 40, 912, 600), "narrow")
    world.resize(1416, 910)
    same(world.stands("wide-again"), (336, 40, 1080, 870), "wide again")
    world.kept("all of it on one page")


def ways_twice(world):
    """The same places on a screen of scale 2."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    same(world.view("devicePixelRatio"), 2, "T3's scale")
    same(world.own("devicePixelRatio"), 2, "keeper's scale")
    same(world.stands("wide"), (336, 40, 1080, 870), "beside the list")
    world.tap(world.one("[data-slot=companion-conversations]"))
    same(world.stands("folded"), (48, 40, 1368, 870), "without the list")
    world.resize(960, 640)
    same(world.stands("narrow"), (48, 40, 912, 600), "narrow")


ways_twice.scale = 2


def hasty(world):
    """A conversation chosen while T3 is still being signed in for the first time:
    it opens, and nobody is asked to sign in again."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.go("Companion")
    world.tap(world.list_row("Plan the picnic"), within=30)
    world.state("ready", threadId=first, within=40)
    world.shows("Pack the sandwiches.", 20)
    same(world.windows("Sign the companion in again\\?"), [], "nobody is asked")


def hasty_later(world):
    """The same, chosen the moment T3 is signed in and on its way to a page of its own."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.go("Companion")
    x, y, width, height = world.box(world.list_row("Plan the picnic"), 30)
    left, top = world.corner()
    world.run("xdotool", "mousemove", "--sync", left + round(x + 60), top + round(y + height / 2))
    wait("T3 is signed in", lambda: world.state()["state"] == "ready", 40, 0.02)
    world.run("xdotool", "click", 1)
    world.state("ready", threadId=first, within=20)
    time.sleep(3)
    same(world.state()["threadId"], first, "and it stays there")
    world.shows("Pack the sandwiches.")


LONG = "SAY: " + " ".join(f"Line {n}: the boats lie at the north quay until spring.\n\n" for n in range(1, 90))


def shrunk(world):
    """From deep in the map, from Files and from Notes: T3 shrinks and comes back
    by its button, the flag, the menu and Shift+F11, with the same place on both
    sides and one load, while a turn goes on that the flag counts."""
    first, _ = world.begin(("Plan the picnic", LONG), GARDEN)
    world.flag_up()
    # Down the river to a long list, and some way down it.
    world.go("River")
    world.tap(f"document.querySelector('.journey-view nav [aria-label*=Harbor], .journey-view header button') ?? {world.named('Harbor')}")
    for title in ("Boats", "Sailing boats"):
        world.twice(world.map_row(title))
        wait(f"at {title}", lambda: world.text(".journey-map h3, .journey-map h2") or True)
        wait(f"{title} is open", lambda: title in (world.own("document.querySelector('.journey-map')?.getAttribute('aria-label')") or ""))
    x, y, width, height = world.box(world.map_row("Boat 03"))
    left, top = world.corner()
    world.run("xdotool", "mousemove", "--sync", left + round(x + 40), top + round(y))
    world.run("xdotool", "click", "--repeat", 12, "--delay", 60, 5)
    # The map draws its list anew after a wheel: until then no row is in sight.
    in_sight = (
        "(() => { const all = [...document.querySelectorAll('.journey-map [data-row]')].filter((e) => {"
        " const r = e.getBoundingClientRect(), at = document.elementFromPoint(r.x + 80, r.y + r.height / 2);"
        " return at && (e.contains(at) || at.contains(e)); }); return all[2]?.dataset.row ?? null; })()"
    )
    chosen = wait("a row in sight after the wheel", lambda: world.own(in_sight))
    chosen = world.at_rest(lambda: world.own(in_sight) or chosen)
    world.tap(world.one(f'[data-row="{chosen}"]'))
    time.sleep(0.8)
    # An open Inspector closes when the map is left (docs/companion.md) and takes
    # room from the list: without it the scroll is the same to the pixel.
    shut = "document.querySelector('.journey-view [aria-label=\"Close inspector\"], .journey-view [aria-label*=\"lose\"][aria-label*=\"nspector\"]')"
    if world.own(f"Boolean({shut})"):
        world.tap(shut)
        time.sleep(0.8)
    where = (
        "(() => { const row = document.querySelector('[data-row][aria-current=true]') ??"
        f" document.querySelector('[data-row=\"{chosen}\"]');"
        " let up = row; while (up && !(up.scrollTop > 0)) up = up.parentElement;"
        " return [document.querySelector('.journey-map').getAttribute('aria-label'),"
        " row?.dataset.row ?? null, Math.round(up?.scrollTop ?? 0)]; })()"
    )
    place = world.own(where)
    assert place[2] > 0, f"the list is scrolled: {place}"
    world.still("deep")

    def back_there(how):
        world.hidden_now(how)
        # Its list is read anew; the row is there once it was.
        wait(f"the map has its list, {how}", lambda: (world.own(where) or [None, None])[1], 20)
        now = world.at_rest(lambda: world.own(where))
        same(now[:2], place[:2], f"the stone and the row, {how}")
        # A chosen row that was cut at the edge comes back whole: less than a row.
        assert abs(now[2] - place[2]) < 30, f"the list's scroll, {how}: {now[2]}, not {place[2]}"

    # In: a conversation half way up, a draft, a turn that goes on.
    world.opened(first, "Line 89")
    world.keep()
    world.write("Bring the blanket")
    scroller = (
        "[...document.querySelectorAll('*')].filter((e) => e.scrollHeight > e.clientHeight + 400"
        " && /auto|scroll/.test(getComputedStyle(e).overflowY)).sort((a, b) => b.scrollHeight - a.scrollHeight)[0]"
    )
    sx, sy = world.middle_in(scroller)
    world.run("xdotool", "mousemove", "--sync", left + round(sx), top + round(sy))
    world.run("xdotool", "click", "--repeat", 10, "--delay", 60, 4)
    # A wheel's steps go on after the last one was given.
    scrolled = world.at_rest(lambda: world.view(f"Math.round(({scroller}).scrollTop)"))
    going = world.conversation("Count the boats", "STREAM: 45", until_done=False)

    def as_it_was(how):
        world.shown_now(how)
        same(world.state()["threadId"], first, f"the same conversation, {how}")
        world.kept(f"loaded once, {how}")
        same(world.view("performance.getEntriesByType('navigation').length"), 1, "one load")
        same(world.draft(), "Bring the blanket", f"the draft, {how}")
        assert abs(world.view(f"Math.round(({scroller}).scrollTop)") - scrolled) <= 2, f"the scroll, {how}"

    world.tap(world.one("[data-slot=companion-shrink]"))
    back_there("by its button")
    flag = lambda: world.text(world.FLAG) or ""
    wait("the flag counts it", lambda: "1 working" in flag(), 15)
    print(f"  the flag says {flag()!r}")
    world.still("flag")
    # The words of the flag, then its cloth.
    world.tap(world.one(f"{world.FLAG} .place-text"))
    as_it_was("by the flag's words")
    world.press_in(world.COMPOSER)
    world.key("shift+F11")
    back_there("by Shift+F11 in T3")
    world.tap(world.one(f"{world.FLAG} .place-go"))
    as_it_was("by the flag's cloth")
    world.key("shift+F11")
    back_there("by Shift+F11 in keeper")
    world.key("shift+F11")
    as_it_was("by Shift+F11 on the map")
    world.still("back")

    for view in ("Files", "Notes"):
        world.go(view)
        wait(f"{view} is shown", lambda: world.views() == view)
        world.hidden_now(view)
        world.go("Companion")
        as_it_was(f"from {view}")
        same(world.text("[data-slot=companion-shrink]").split("\n")[0], f"Shrink to {view}", "the button")
        world.press_in(world.COMPOSER)
        world.key("shift+F11")
        wait(f"{view} again", lambda: world.views() == view)
        world.hidden_now(view)
        world.key("shift+F11")
        as_it_was(f"to {view} and back")
    world.go("River")
    back_there("by the menu")
    wait("the turn ended", lambda: "working" not in flag(), 60)
    print(f"  the flag says {flag()!r}")
    assert going


def covered(world):
    """What keeper lays over the slot hides T3 for as long as it stands there, and
    the keyboard goes back where it was."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.write("Bring the blanket")

    def over(name, opens, stands, closes=lambda: world.key("Escape")):
        opens()
        wait(f"{name} is there", lambda: world.own(f"Boolean({stands})"), 8)
        world.hidden_now(name)
        file = world.still(name)
        closes()
        wait(f"{name} is gone", lambda: not world.own(f"Boolean({stands})"), 8)
        world.shown_now(name)
        focus = "document.hasFocus() ? (document.activeElement?.dataset.slot ?? document.activeElement?.tagName) : 'T3'"
        print(f"  {name}: T3 hidden, and back; the focus is on {world.own(focus)}")
        world.kept(name)
        assert "Bring the blanket" in world.draft(), "the draft is there"
        return file

    dialog = "document.querySelector('[role=dialog], [role=alertdialog]')"
    world.key("F6")
    wait("the focus is keeper's", lambda: world.own("document.hasFocus()"))
    was = world.own("document.activeElement?.dataset.slot")
    # Alt+K is the map's search wherever keeper has the focus; the map lies under the conversation.
    search = "(document.activeElement?.closest('.journey-search') ?? null)"
    for name, keys, there in (("search", "alt+k", search), ("sheet", "alt+shift+slash", dialog), ("new-chat", "alt+n", dialog)):
        over(name, lambda: world.key(keys), there)
        same(world.own("document.activeElement?.dataset.slot"), was, f"the keyboard went back after {name}")

    # A menu that stays in the list leaves T3 where it is; without the list it does not.
    menu = "document.querySelector('[role=menu]')"
    world.tap(world.named("Add account"))
    wait("the menu", lambda: world.own(f"Boolean({menu})"))
    time.sleep(0.6)
    same(world.on_screen(), True, "a menu over the list hides nothing")
    world.key("Escape")
    wait("the menu went", lambda: not world.own(f"Boolean({menu})"))
    world.tap(world.one("[data-slot=companion-conversations]"))
    over("menu", lambda: world.tap(world.named("Add account")), menu)

    def account():
        world.tap(world.named("Add account"))
        world.tap(world.named("Matrix account…", "[role=menuitem]"))

    # The form over the whole window has a button of its own to go.
    form = "document.querySelector('[data-over-view]')"
    close = world.named("Cancel")
    over("account", account, form, lambda: world.tap(close) if world.own(f"Boolean({close})") else world.key("Escape"))
    same(world.own("document.activeElement?.getAttribute('aria-label')"), "Add account", "the keyboard is where it was opened")
    # Closed by an Enter that stays down: it goes on in nothing.
    account()
    wait("the form", lambda: world.own(f"Boolean({form}) && Boolean({close})"))
    world.own(f"({close}.focus(), 1)")
    world.run("xdotool", "keydown", "Return")
    wait("the form went", lambda: not world.own(f"Boolean({form})"))
    time.sleep(1.5)
    same(world.own(f"[Boolean({form}), Boolean({menu}), document.activeElement === document.body]"), [False, False, True], "the held key opens nothing")
    world.run("xdotool", "keyup", "Return")
    wait("then the keyboard is back", lambda: world.own("document.activeElement?.getAttribute('aria-label')") == "Add account", 5)
    world.shown_now("the form went")

    # A hint of the menu's, over the slot's edge while the list is away.
    x, y, width, height = world.box(world.named("Files", "nav[aria-label=Views] button"))
    left, top = world.corner()
    world.press_in(world.COMPOSER)
    world.run("xdotool", "mousemove", "--sync", left + round(x + width / 2), top + round(y + height / 2))
    time.sleep(1.5)
    world.shot("hint")
    print(f"  the pointer rests on Files: a hint {world.own(chr(34).join(['Boolean(document.querySelector(', '[role=tooltip]', '))']))},"
          f" T3 on screen {world.on_screen()}, with the keyboard {world.in_view()}")
    world.run("xdotool", "mousemove", "--sync", left + 700, top + 400)
    time.sleep(1)
    print(f"  the pointer went on: T3 on screen {world.on_screen()}, with the keyboard {world.in_view()}")


def toasts(world):
    """A toast of keeper's comes while T3 is on screen, with the list and without it."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.tap(world.one("[data-slot=companion-conversations]"))
    world.at_rest(world.slot)
    # A toast of keeper's: without the list T3 gives up a band for it and stays in
    # sight; with the list it stands there.
    toast = "document.querySelector('[data-sonner-toast]')"
    whole = world.slot()
    for folded in (True, False):
        world.place_on_map("Companion")
        row = world.map_row("Plan the picnic")
        x, y, width, height = world.box(row)
        world.press(x + 60, y + height / 2)
        label = "Pin for quick open" if folded else "Remove quick open"
        act = (
            f"[...document.querySelectorAll('.place-stone-act')].find((e) => e.textContent.includes('{label}')"
            " && e.closest('.place-row')?.innerText.includes('Plan the picnic'))"
        )
        # The row's buttons come under the pointer: it rests there before it presses.
        x, y, width, height = world.box(act)
        left, top = world.corner()
        world.run("xdotool", "mousemove", "--sync", left + round(x + width / 2), top + round(y + height / 2))
        time.sleep(1)
        world.tap(act)
        wait("the toast", lambda: world.own(f"Boolean({toast})"), 6, 0.05)
        world.key("shift+F11")
        world.shown_now("beside a toast")
        name = "toast-folded" if folded else "toast-list"
        time.sleep(0.5)
        world.shot(name)
        now = [world.own(f"Boolean({toast})"), world.on_screen(), world.slot()]
        print(f"  {name}: [a toast, T3 on screen, the slot] {now}, whole {whole}")
        same(now[:2], [True, True], "both are in sight")
        if folded:
            assert now[2][3] < whole[3], "T3 gave up a band"
        # It lies on nothing of T3's.
        over = world.own(
            f"(() => {{ const t = {toast}.getBoundingClientRect(), s = document"
            ".querySelector('[data-slot=companion-inside]').getBoundingClientRect();"
            " return t.left < s.right && t.right > s.left && t.top < s.bottom && t.bottom > s.top; })()"
        )
        same(over, False, "the toast lies beside T3")
        wait("the toast went", lambda: not world.own(f"Boolean({toast})"), 12)
        wait("T3 has all its room", lambda: world.slot() == whole, 6)
        same(world.on_screen(), True, "and never went")
        if folded:
            world.tap(world.one("[data-slot=companion-conversations]"))
            whole = world.at_rest(world.slot)
    world.kept("the toasts")


def keys(world):
    """The keyboard round keeper and T3: what is keeper's, what is T3's, what
    AltGr writes, and a key held down on the way in."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.run("setxkbmap", "pl")
    world.opened(first)
    wait("the keyboard is in T3", world.in_view, 20)
    world.keep()
    has = lambda css: world.own(f"document.activeElement?.closest({json.dumps(css)}) != null && document.hasFocus()")

    # Round: T3, rail, list, T3; and back.
    world.key("F6")
    wait("F6: the menu", lambda: has("[data-companion-menu]"))
    world.key("F6")
    wait("F6: the list", lambda: has("[data-slot=agents-sidebar]"))
    world.key("F6")
    wait("F6: T3", world.in_view)
    world.key("shift+F6")
    wait("Shift+F6: the list", lambda: has("[data-slot=agents-sidebar]"))
    world.key("shift+F6")
    wait("Shift+F6: the menu", lambda: has("[data-companion-menu]"))
    world.key("shift+F6")
    wait("Shift+F6: T3", world.in_view)

    # AltGr writes letters, in T3 and in the search, and is no key of keeper's.
    letters = [("a", "ą"), ("e", "ę"), ("o", "ó"), ("l", "ł"), ("s", "ś"), ("z", "ż"), ("x", "ź"), ("c", "ć"), ("n", "ń")]

    def polish():
        for key, _ in letters:
            world.run("xdotool", "keydown", "ISO_Level3_Shift", "key", key, "keyup", "ISO_Level3_Shift")
            time.sleep(0.06)

    word = "".join(letter for _, letter in letters)
    world.press_in(world.COMPOSER)
    polish()
    wait("the letters are in T3", lambda: world.draft() == word, 6)
    world.key("F6")
    wait("the menu", lambda: has("[data-companion-menu]"))
    world.key("alt+slash")
    wait("Alt+/ is the search", lambda: has("input[type=search]"))
    polish()
    wait("the letters are in the search", lambda: world.own("document.activeElement.value") == word, 6)
    world.still("letters")
    same(world.state()["threadId"], first, "no letter opened another one")
    world.key("Escape")
    wait("Escape clears it", lambda: world.own("document.querySelector('[data-slot=agents-sidebar] input').value") == "")
    world.shown_now("Escape in the list")
    # In a field Alt with a letter is the field's.
    world.key("shift+F6")
    wait("the menu", lambda: has("[data-companion-menu]"))
    world.key("alt+j")
    wait("Alt+J: who needs you", lambda: world.own("document.querySelector('[data-panel-head]')?.innerText.includes('Needs you') ?? false"))
    world.key("Escape")

    # Escape in T3 is T3's: keeper hears nothing and stays.
    world.press_in(world.COMPOSER)
    world.own("(window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true), 1)")
    world.view("(window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true), 1)")
    world.key("Escape")
    wait("T3 hears Escape", lambda: "Escape" in world.view("window.keys"))
    same(world.own("window.keys"), [], "keeper does not")
    same([world.on_screen(), world.in_view()], [True, True], "T3 stays, with the keyboard")

    # Enter held from the map into a conversation with a draft: nothing is sent.
    messages = lambda: world.view("document.body.innerText.split('Pack the sandwiches.').length")
    before = messages()
    world.key("shift+F11")
    world.hidden_now("the map")
    world.place_on_map("Companion")
    x, y, width, height = world.box(world.map_row("Plan the picnic"))
    world.press(x + 60, y + height / 2)
    world.run("xdotool", "keydown", "Return")
    time.sleep(1.8)
    held_in = world.in_view()
    world.run("xdotool", "keyup", "Return")
    same(held_in, False, "the keyboard waits until the key is up")
    world.shown_now("the conversation")
    wait("then it goes in", world.in_view, 8)
    same([world.draft(), messages()], [word, before], "the held key sent nothing")
    # It went in on the stone; the key in T3 gives it the window, and the keyboard stays.
    world.key("shift+F11")
    wait("the whole window", lambda: world.views() == "Companion")
    wait("the keyboard stayed in T3", world.in_view, 8)

    # Alt+T: a new conversation, in T3's own page.
    world.key("F6")
    wait("the menu", lambda: has("[data-companion-menu]"))
    world.key("alt+t")
    wait("a new conversation", lambda: world.state()["threadId"] != first)
    wait("in T3's page", lambda: world.view("Boolean(document.querySelector('[contenteditable=true]'))"))
    world.kept()
    world.still("new")


def asks(world):
    """An agent asks for leave while the person writes elsewhere: the counts change
    and nothing else, and only a press in T3 answers it."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    needs = lambda: world.own(
        "[document.querySelector('[data-item=needs]')?.innerText.replace(/\\D/g, ''),"
        " document.querySelector('[data-slot=companion-count]')?.textContent ?? null]")
    same(needs(), ["0", None], "nobody needs anything")
    asking = world.conversation("Tidy the shed", "ASK: 3", until_done=False)

    # In T3's composer first.
    text = "The person writes on and on while an agent wants something of them "
    world.press_in(world.COMPOSER)
    began = time.monotonic()
    while needs() != ["1", "1"]:
        world.type("on and ")
        assert time.monotonic() - began < 25, f"the counts did not change: {needs()}"
    world.type("done")
    same(world.in_view(), True, "the keyboard stayed in T3")
    wait("the last letter", lambda: world.draft().endswith("done"), 10)
    assert re.fullmatch(r"(on and )+done", world.draft()), world.draft()
    same(world.state()["threadId"], first, "the conversation stayed")
    world.still("asks")

    # Then a second one, while they write in the list's search.
    another = world.conversation("Paint the fence", "ASK: 3", until_done=False)
    world.tap(world.one("[data-slot=agents-sidebar] input"))
    began = time.monotonic()
    while needs() != ["2", "2"]:
        world.type("boats ")
        assert time.monotonic() - began < 25, f"the counts did not change: {needs()}"
    same(world.own("document.activeElement.type"), "search", "the keyboard stayed in the search")
    # The last ones may still be on their way.
    wait("every letter arrived", lambda: re.fullmatch(r"(boats )+", world.own("document.activeElement.value")), 5)
    world.key("Escape")

    # Who needs the person, and no way to answer there.
    world.tap(world.one("[data-item=needs]"))
    wait("both are listed", lambda: world.own("document.querySelectorAll('[data-lines] [data-thread]').length") == 2)
    world.still("needs")
    words = world.own("[...document.querySelectorAll('button')].map((e) => e.innerText).join(' ')")
    assert not re.search(r"\b(Approve|Allow|Reject|Deny)\b", words), "keeper offers no answer"
    world.tap(world.list_row("Tidy the shed"))
    world.state("ready", threadId=asking)
    # Keys on the way in answered nothing.
    allow = "[...document.querySelectorAll('button')].find((e) => /^(Allow once|Approve once|Approve|Allow)$/.test(e.innerText.trim()))"
    wait("T3 asks", lambda: world.view(f"Boolean({allow})"), 15)
    world.still("approval")
    assert not world.view("document.body.innerText.includes('The person said')"), "nobody answered it yet"
    world.press_in(allow)
    world.shows("The person said: allow.", 15)
    wait("one is left", lambda: needs() == ["1", "1"], 15)
    assert another


class Desktop:
    """The scenario's own bus with a stand-in for the desktop's notices on it."""

    def __init__(self, world):
        self.world = world
        bus = f"unix:path={world.home}/run/bus"
        # Of rules of its own: a system's are not where the program looks on every one.
        rules = world.home / "bus.conf"
        rules.write_text(
            f"<busconfig><type>session</type><listen>{bus}</listen><policy context='default'>"
            "<allow send_destination='*' eavesdrop='true'/><allow eavesdrop='true'/><allow own='*'/>"
            "</policy></busconfig>"
        )
        world.start(["dbus-daemon", f"--config-file={rules}", "--nofork", "--nopidfile"])
        wait("the bus", lambda: os.path.exists(f"{world.home}/run/bus"))
        world.env["DBUS_SESSION_BUS_ADDRESS"] = bus
        self.log = world.home / "notices.jsonl"
        service = subprocess.Popen(
            [sys.executable, HERE / "notices.py"], env=world.env, text=True,
            stdin=subprocess.PIPE, stdout=self.log.open("w"), start_new_session=True)
        world.running.append(service)
        self.presses = service.stdin
        wait("the notices' service", lambda: self.said("ready"))

    def said(self, what):
        lines = [json.loads(line) for line in self.log.read_text().splitlines()]
        return [line for line in lines if what in line]

    def shown(self, many, what, within=20):
        wait(what, lambda: len(self.said("id")) >= many, within)
        same(len(self.said("id")), many, what)
        return self.said("id")[-1]

    def closed(self, one, what):
        wait(what, lambda: {"closed": one["id"]} in self.said("closed"), 15)

    def press(self, one, by=None):
        """Press a notice. `by` is the program of the desktop's that has the focus: under
        Wayland it gets the leave to bring keeper up, for a press of the pointer's."""
        token = ""
        if by is not None and self.world.wayland:
            left, top = self.world.corner("elsewhere")
            self.world.run("xdotool", "mousemove", "--sync", left + 150, top + 70, "click", 1)
            token = by.stdout.readline().decode().strip()
            assert token, "the compositor gave no token"
        self.presses.write(f"press {one['id']} {token}\n")
        self.presses.flush()


def with_notices(world, *conversations):
    """`begin`, on a desktop that shows notices from the start."""
    display = world.display

    def shows():
        display()
        world.desktop = Desktop(world)

    world.display = shows
    return world.begin(*conversations), world.desktop


def told(world):
    """An agent asks for approval and another a question while keeper shows the
    map: one notice each, which takes no focus. A press opens the conversation and
    answers nothing; what is answered or opened takes its notice back; what is
    before the person, or asked while they want quiet, is not told."""
    (first, _), desktop = with_notices(world, PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.place_on_map("Companion")
    world.hidden_now("the map is shown")
    # Somebody writes in another program.
    other = world.start(["python3", "-c", OTHER], stdout=subprocess.PIPE)
    wait("another program's window", lambda: world.windows("elsewhere"))
    world.run("xdotool", "windowactivate", "--sync", world.windows("elsewhere")[-1])
    front = lambda: world.run("xdotool", "getactivewindow", "getwindowname")
    same(front(), "elsewhere", "the other program has the focus")

    shed = world.conversation("Tidy the shed", "ASK: 1", until_done=False)
    one = desktop.shown(1, "a notice of the approval")
    same((one["title"], one["body"]), ("An agent needs you", "“Tidy the shed” asks for approval"), "its words")
    same(one["actions"], ["default", "Open"], "no button")
    fence = world.conversation("Paint the fence", "QUESTION: 1", until_done=False)
    two = desktop.shown(2, "a notice of the question")
    same(two["body"], "“Paint the fence” asks a question", "its words")
    same(front(), "elsewhere", "no notice took the focus")
    same(world.views(), "River", "keeper stayed on the map")
    # Not `still`: a cursor blinks, and the picture never comes to rest.
    world.shot("map")

    # The press on the first: keeper comes, at that conversation, and nothing is answered.
    desktop.press(one, other)
    world.state("ready", threadId=shed, within=20)
    wait("keeper came forward", lambda: front() == "keeper")
    world.shown_now("the notice was pressed")
    allow = "[...document.querySelectorAll('button')].find((e) => /^(Allow once|Approve once|Approve|Allow)$/.test(e.innerText.trim()))"
    wait("T3 asks", lambda: world.view(f"Boolean({allow})"), 15)
    time.sleep(1)
    assert not world.view("document.body.innerText.includes('The person said')"), "the press answered nothing"
    world.kept("the page was not loaded again")
    assert world.views().startswith("Companion"), f"in the whole window: {world.views()}"
    same(world.in_view(), False, "and the keyboard is keeper's")
    world.shot("pressed")

    # Shrunk, the map is where it was.
    assert "Shrink to map" in world.text("[data-slot=companion-shrink]")
    world.tap(world.one("[data-slot=companion-shrink]"))
    wait("the same place on the map", lambda: world.text(".place-stone-title") == "Companion")
    same(world.views(), "River", "and nowhere else")
    # Its name in the menu says how many wait.
    world.tap(world.one("[data-slot=companion-entry]"))
    world.state("ready", threadId=shed)
    world.shown_now("back again")

    # The other one's notice goes once its conversation is opened from the list.
    assert {"closed": two["id"]} not in desktop.said("closed"), "it waits still"
    world.tap(world.list_row("Paint the fence"))
    world.state("ready", threadId=fence)
    desktop.closed(two, "opened, its notice is taken back")

    # Asked in the conversation before them: nothing. Answered in it: nothing is left over.
    world.tap(world.list_row("Tidy the shed"))
    world.state("ready", threadId=shed)
    world.press_in(allow)
    world.shows("The person said: allow.", 15)
    world.press_in(world.COMPOSER)
    world.type("ASK: 1")
    world.key("Return")
    wait("T3 asks again", lambda: world.view(f"Boolean({allow})"), 20)
    time.sleep(3)
    same(len(desktop.said("id")), 2, "nothing of what is before them")
    world.place_on_map("Companion")
    time.sleep(3)
    same(len(desktop.said("id")), 2, "nor after they left it")

    # Switched off nothing is told; answered from elsewhere, a notice goes.
    world.call("companion_tell_set", on=False)
    world.conversation("Sort the tools", "ASK: 1", until_done=False)
    time.sleep(6)
    same(len(desktop.said("id")), 2, "it is switched off")
    world.call("companion_tell_set", on=True)
    three = desktop.shown(3, "what still waits is told once that is on again", 40)
    same(three["body"], "“Sort the tools” asks for approval", "its words")
    world.call("wire_settings_set", change={"companion": False})
    desktop.closed(three, "the companion is off: its notice goes")
    assert other.poll() is None


def told_apart(world):
    """Where conversations open in the separate window, a press brings that one
    forward and leaves keeper's be; what is asked in it is not told while it has
    the focus, and is once another window has."""
    (first, _), desktop = with_notices(world, PICNIC, GARDEN)
    world.opened(first)
    world.tap(world.named("Separate window"))
    world.state("ready", place="window")
    wait("the window", lambda: world.windows("Companion"))
    front = lambda: world.run("xdotool", "getactivewindow", "getwindowname")
    world.run("xdotool", "windowactivate", "--sync", world.windows("keeper")[-1])
    world.place_on_map("Companion")
    shed = world.conversation("Tidy the shed", "ASK: 1", until_done=False)
    one = desktop.shown(1, "a notice")
    desktop.press(one)
    world.state("ready", threadId=shed, place="window", within=20)
    wait("its window came forward", lambda: front() == "Companion")
    same(world.views(), "River", "keeper stayed on the map")
    world.shot("pressed")

    # Another request in the conversation before them, by the server's own hand.
    allow = "[...document.querySelectorAll('button')].find((e) => /^(Allow once|Approve once|Approve|Allow)$/.test(e.innerText.trim()))"
    wait("T3 asks", lambda: world.view(f"Boolean({allow})"), 15)
    again = lambda: world.cli("thread", "send", shed, "ASK: 1", "--json")
    world.view(f"({allow}.click(), 1)")
    world.shows("The person said: allow.", 15)
    same(front(), "Companion", "it has the focus")
    again()
    wait("T3 asks again", lambda: world.view(f"Boolean({allow})"), 20)
    time.sleep(3)
    same(len(desktop.said("id")), 1, "nothing of what is before them")
    world.view(f"({allow}.click(), 1)")
    wait("answered", lambda: world.view(f"!({allow})"), 15)
    world.run("xdotool", "windowactivate", "--sync", world.windows("keeper")[-1])
    again()
    desktop.shown(2, "the third request, with the focus elsewhere")


def told_keys(world):
    """The keyboard was in one conversation's question and is in another program
    now, where a key is held and more are typed as a notice of a second one is
    pressed: none of it reaches T3, and nothing is answered."""
    (first, _), desktop = with_notices(world, PICNIC, GARDEN)
    world.opened(first)
    fence = world.conversation("Paint the fence", "QUESTION: 0", until_done=False)
    world.tap(world.list_row("Paint the fence"))
    world.state("ready", threadId=fence)
    choice = "[...document.querySelectorAll('button')].find((e) => e.innerText.includes('green'))"
    wait("T3 asks", lambda: world.view(f"Boolean({choice})"), 20)
    # A question that is chosen from has no box to write in: one digit answers it.
    world.press_in("[...document.querySelectorAll('*')].findLast((e) => e.innerText === 'Which colour for the north side?')")
    wait("the keyboard is in the question", world.in_view)
    world.view("(window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true), 1)")
    other = world.start(["python3", "-c", OTHER], stdout=subprocess.PIPE)
    wait("another program's window", lambda: world.windows("elsewhere"))
    world.run("xdotool", "windowactivate", "--sync", world.windows("elsewhere")[-1])
    front = lambda: world.run("xdotool", "getactivewindow", "getwindowname")
    same(front(), "elsewhere", "the other program has the focus")

    # The first may have asked before it was opened: that notice is gone by now.
    had = len(desktop.said("id"))
    shed = world.conversation("Tidy the shed", "ASK: 0", until_done=False)
    one = desktop.shown(had + 1, "a notice of the second")
    assert "Tidy the shed" in one["body"], one["body"]
    world.run("xdotool", "keydown", "1")
    desktop.press(one, other)
    wait("keeper came forward", lambda: front() == "keeper", 15)
    world.run("xdotool", "key", "Return")
    time.sleep(1.5)
    world.run("xdotool", "keyup", "1")
    # Whoever goes on typing types into keeper.
    world.type("1")
    world.key("Return")
    world.state("ready", threadId=shed, within=20)
    time.sleep(2)
    same(world.view("window.keys"), [], "T3 heard no key")
    same(world.in_view(), False, "the keyboard is keeper's")
    said = "document.body.innerText.includes('The person said')"
    allow = "[...document.querySelectorAll('button')].find((e) => /^(Allow once|Approve once|Approve|Allow)$/.test(e.innerText.trim()))"
    wait("the second waits still", lambda: world.view(f"Boolean({allow}) && !{said}"), 15)
    world.shot("second")
    world.call("companion_inside_open", threadId=fence)
    world.state("ready", threadId=fence)
    wait("the first waits still", lambda: world.view(f"Boolean({choice}) && !{said}"), 15)
    same(world.draft(), "", "and nothing is written in it")


def told_keys_apart(world):
    """The same where conversations open in the separate window, while the view
    stands inside keeper: that window comes up empty, and its page is loaded after
    it. What is held and typed until the page is there answers nothing, and the
    same key pressed anew does."""
    (first, _), desktop = with_notices(world, PICNIC, GARDEN)
    world.opened(first)
    world.tap(world.named("Separate window"))
    world.state("ready", place="window")
    wait("the window", lambda: world.windows("Companion"))
    world.close("Companion")
    world.state("ready", place="inside")
    wait("the window is gone", lambda: not world.windows("Companion"))
    world.place_on_map("Companion")
    other = world.start(["python3", "-c", OTHER], stdout=subprocess.PIPE)
    wait("another program's window", lambda: world.windows("elsewhere"))
    world.run("xdotool", "windowactivate", "--sync", world.windows("elsewhere")[-1])
    front = lambda: world.run("xdotool", "getactivewindow", "getwindowname")
    same(front(), "elsewhere", "the other program has the focus")

    fence = world.conversation("Paint the fence", "QUESTION: 0", until_done=False)
    one = desktop.shown(1, "a notice of the question")
    world.run("xdotool", "keydown", "1")
    desktop.press(one, other)
    wait("the separate window came forward", lambda: front() == "Companion", 15, 0.02)
    # Before its page is there.
    world.run("xdotool", "key", "2")
    world.run("xdotool", "key", "Return")
    world.state("ready", threadId=fence, place="window", within=20)
    choice = "[...document.querySelectorAll('button')].find((e) => e.innerText.includes('green'))"
    wait("T3 asks", lambda: world.view(f"Boolean({choice})"), 20)
    # Held on for longer than any guard: it is the same press.
    time.sleep(2)
    world.run("xdotool", "keyup", "1")
    time.sleep(1)
    said = "document.body.innerText.includes('The person said')"
    same(world.view(f"Boolean({choice}) && !{said}"), True, "the question waits still")
    world.shot("waits")
    same(front(), "Companion", "the window kept the focus")
    # So the keys would have been heard: one of them, meant for it, is.
    world.key("1")
    time.sleep(1)
    if not world.view(said):
        world.key("Return")
    world.shows("The person said: green.", 15)


def told_two(world):
    """An approval asked beside a question in one conversation: two notices, and
    the question's stays while it waits, the approval answered or not."""
    (first, _), desktop = with_notices(world, PICNIC, GARDEN)
    world.opened(first)
    fence = world.conversation("Paint the fence", "BOTH: 25", until_done=False)
    world.tap(world.list_row("Paint the fence"))
    world.state("ready", threadId=fence)
    # Hidden, the page stays there: its buttons can be reached from here.
    world.place_on_map("Companion")
    world.hidden_now("the map is shown")
    question = desktop.shown(1, "a notice of the question", 40)
    same(question["body"], "“Paint the fence” asks a question", "its words")
    approval = desktop.shown(2, "a notice of the approval", 40)
    same(approval["body"], "“Paint the fence” asks for approval", "its words")
    time.sleep(3)
    same(desktop.said("closed"), [], "both wait")
    allow = "[...document.querySelectorAll('button')].find((e) => /^(Allow once|Approve once|Approve|Allow)$/.test(e.innerText.trim()))"
    wait("T3 asks", lambda: world.view(f"Boolean({allow})"), 15)
    world.view(f"({allow}.click(), 1)")
    desktop.closed(approval, "answered, its notice is taken back")
    time.sleep(2)
    same(desktop.said("closed"), [{"closed": approval["id"]}], "the question waits still")
    same(len(desktop.said("id")), 2, "and is not told anew")


# A window of another program, for the focus to be in. Pressed at its lower edge under
# Wayland it says the token the compositor gives for that press, as the one that shows
# the notices does on a real desktop.
OTHER = """
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gio, Gtk
def pressed(*_):
    if "Wayland" in type(Gdk.Display.get_default()).__name__:
        flags = Gio.AppInfoCreateFlags.SUPPORTS_STARTUP_NOTIFICATION
        keeper = Gio.AppInfo.create_from_commandline("keeper", None, flags)
        print(Gdk.Display.get_default().get_app_launch_context().get_startup_notify_id(keeper, []), flush=True)
window = Gtk.Window(title="elsewhere")
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
edge = Gtk.EventBox()
edge.set_size_request(300, 30)
edge.connect("button-press-event", pressed)
box.pack_start(Gtk.Entry(), True, True, 0)
box.pack_start(edge, False, False, 0)
window.add(box)
window.set_default_size(300, 80)
window.show_all()
Gtk.main()
"""


def apart(world):
    """To a window of its own and back by the bar's button and the slot's: the
    draft, the picture and the conversation go along, and the slot says where it is."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.write("Bring the blanket")
    copied(world, picture=picture(world))
    world.key("ctrl+v")
    wait("the picture is attached", lambda: pictures(world), 15)
    world.tap(world.named("Separate window"))
    world.state("ready", place="window")
    window = wait("the window", lambda: world.windows("Companion"))[-1]
    assert "This conversation is in its own window" in world.slot_says(), world.slot_says()
    went_along(world, first, "Bring the blanket")
    world.still("window")
    world.keep()
    world.run("xdotool", "windowactivate", "--sync", world.windows("keeper")[-1])
    world.still("slot")
    world.tap(world.named("Bring it here"))
    world.state("ready", place="inside", threadId=first)
    world.shown_now("brought back")
    same(world.windows("Companion"), [], "the window is gone")
    world.stands("back")
    went_along(world, first, "Bring the blanket")
    # Closed by its own button it is keeper's again, and is one press away.
    world.tap(world.named("Separate window"))
    world.state("ready", place="window")
    wait("the window", lambda: world.windows("Companion"))
    world.close("Companion")
    world.state("ready", place="inside")
    time.sleep(1)
    world.still("closed")
    print(f"  the window closed: shown {world.on_screen()}, the slot says {world.slot_says()!r}")
    wait("the text is there", lambda: "Bring the blanket" in (world.draft() or ""), 15)
    assert window


def server_goes(world):
    """T3's server stops, starts, is not there when keeper starts; its page ends."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.write("Bring the blanket")
    time.sleep(0.8)

    # The page's process ends.
    pages = [pid for pid, name in world.serving().items() if name.startswith("WebKitWeb")]
    same(len(pages), 1, "one process runs T3's page")
    os.kill(pages[0], signal.SIGKILL)
    # What was asked of it last is answered by nobody.
    world.pages.clear()
    wait("the slot says it", lambda: "The conversation stopped" in (world.slot_says() or ""))
    world.still("stopped")
    world.tap(world.named("Bring it back"))
    world.state("ready", threadId=first, within=40)
    wait("the draft came back", lambda: "Bring the blanket" in world.draft(), 15)

    # The server stops under it: T3's page says it itself, and is there again with it.
    world.keep()
    os.killpg(world.t3_process.pid, signal.SIGKILL)
    world.t3_process.wait(10)
    time.sleep(4)
    world.still("server-gone")
    print(f"  T3 says: {world.view('document.body.innerText')[:200]!r}")
    print(f"  the list says: {world.text('[data-slot=agents-sidebar]')[-260:]!r}")
    same(world.state()["state"], "ready", "the page stays in sight")
    world.kept()
    world.close("keeper")
    world.app.wait(20)

    # keeper starts before the server.
    world.keeper()
    world.go("Companion")
    wait("the slot says it", lambda: "T3 Code isn’t running" in (world.slot_says() or ""), 20)
    world.still("not-running")
    world.tap(world.named("Try again"))
    time.sleep(1.5)
    assert "T3 Code isn’t running" in world.slot_says(), "it is still so"
    world.serve()
    world.tap(world.named("Try again"), within=5)
    world.state("ready", within=40)
    world.shown_now("the server is there")
    same(world.state()["threadId"], first, "the conversation that stood there last")
    world.still("again")


def access(world):
    """Signed out by the person, and access taken back in T3: the words, and the
    one thing to do about it."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)

    # Taken back in T3: keeper's own access, and the page's.
    for session in world.cli("auth", "session", "list", "--json"):
        world.cli("auth", "session", "revoke", session["sessionId"])
    wait("the list says it", lambda: "You took keeper's access back" in world.text("[data-slot=agents-sidebar]"), 40)
    assert "Plan the picnic" not in world.text("[data-slot=agents-sidebar]"), "no title is left"
    time.sleep(2)
    # keeper may ask whether to sign T3's page in again: a no.
    for asked in world.windows("Sign the companion in again\\?"):
        world.run("xdotool", "windowactivate", "--sync", asked)
        world.key("Escape")
    world.still("revoked")
    # T3's page stays in sight; what to do about it stands in the list.
    world.tap(world.named("Open Companion settings"))
    wait("Settings", lambda: world.views() == "Settings")
    world.tap(world.named("Connect again"), within=20)
    world.says("Connected to T3 Code", 30)
    world.go("Companion")
    world.state("ready", within=40)
    world.shown_now("connected again")
    world.still("connected-again")

    # Signed out in Settings.
    world.go("Settings")
    world.tap(world.named("Agents & voice"))
    world.tap(world.named("Disconnect"), within=20)
    world.says("is not connected", 20)
    same(world.serving(), {}, "nothing of T3's page is left")
    world.go("Companion")
    wait("the slot says it", lambda: "Companion isn’t connected" in (world.slot_says() or ""))
    world.still("signed-out")
    assert "Plan the picnic" not in world.text("[data-slot=agents-sidebar]"), "no title is left"
    world.tap(world.named("Open Companion settings"))
    wait("Settings", lambda: world.views() == "Settings")
    world.tap(world.named("Connect"), within=20)
    world.says("Connected to T3 Code", 30)
    world.go("Companion")
    world.state("ready", within=40)
    world.shown_now("signed in again")


def handed(world):
    """A picture pasted, a file dropped and a file saved, through the whole keeper."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.press_in(world.COMPOSER)
    copied(world, picture=picture(world))
    world.key("ctrl+v")
    wait("the pasted picture", lambda: len(pictures(world)) == 1, 15)
    drag = draggable(world, picture(world, "boat.png", 64))
    wait("the file's window", lambda: world.windows("Files"))
    x, y = world.middle_in(world.COMPOSER)
    left, top = world.corner()
    world.run("xdotool", "mousemove", "--sync", 30, 20, "mousedown", 1)
    for step in range(1, 13):
        at = (round(30 + (left + x - 30) * step / 12), round(20 + (top + y - 20) * step / 12))
        world.run("xdotool", "mousemove", "--sync", *at)
        time.sleep(0.05)
    time.sleep(0.4)
    world.run("xdotool", "mouseup", 1)
    wait("the dropped picture", lambda: len(pictures(world)) == 2, 15)
    os.killpg(drag.pid, signal.SIGTERM)
    same(world.slot() is not None and world.on_screen(), True, "keeper stayed where it was")
    world.still("attached")
    world.press_in(world.COMPOSER)
    world.type("SAY: Two pictures.")
    world.key("Return")
    world.shows("Two pictures.", 20)
    wait("both went with the message", lambda: world.view(
        "[...document.querySelectorAll('img')].filter((i) => i.naturalWidth === 48 || i.naturalWidth === 64).length") >= 2, 15)
    world.still("sent")

    # Saved from T3's page by a press: the person is asked where.
    world.view(
        "(() => { const a = document.createElement('a'); a.id = 'take'; a.download = 'boats.txt'; a.textContent = 'Take it';"
        " a.style = 'position:fixed;left:300px;top:200px;z-index:99999;background:#fff;color:#000;padding:8px';"
        " a.href = URL.createObjectURL(new Blob(['three boats'])); document.body.append(a); return 1; })()"
    )
    world.press_in("document.getElementById('take')")
    others = lambda: [
        one for one in world.run("xdotool", "search", "--onlyvisible", "--name", ".", check=False).split()
        if world.run("xdotool", "getwindowname", one, check=False) not in ("keeper", "", "Companion")
    ]
    asks_where = wait("it is asked where", others, 10)
    print("  the dialog:", [world.run("xdotool", "getwindowname", one, check=False) for one in asks_where])
    time.sleep(1)
    world.shot("save")
    world.run("xdotool", "windowactivate", "--sync", asks_where[-1])
    target = world.home / "kept.txt"
    world.key("ctrl+a")
    world.type(str(target))
    world.key("Return")
    wait("the file is there", lambda: target.exists() and target.read_text() == "three boats", 10)


def heard_away(world):
    """keeper's window is hidden by its own key while T3 hears the microphone:
    silence for as long, and sound again once T3 is seen."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.view(
        "(navigator.mediaDevices.getUserMedia({ audio: true }).then((s) => {"
        " window.track = s.getAudioTracks()[0]; window.was = [];"
        " for (const n of ['mute', 'unmute', 'ended']) track.addEventListener(n, () => was.push(n)); }), 1)"
    )
    dialog = wait("keeper asks", lambda: world.windows("Let T3 Code use the microphone\\?"))
    world.run("xdotool", "windowactivate", "--sync", dialog[-1])
    world.key("Tab", "Return")
    wait("it listens", lambda: world.view("window.track?.readyState") == "live")
    same(world.view("track.muted"), False, "it hears")
    # keeper hides on its key only while it takes its window for the one in use, and a
    # key held by the whole display may take that away for a moment: then it comes
    # forward with Chats instead, whatever was on screen.
    for _ in range(8):
        world.press_in(world.COMPOSER)
        world.key("ctrl+alt+space")
        time.sleep(0.8)
        if not world.windows("keeper"):
            break
        world.go("Companion")
        world.shown_now("the key showed Chats")
    same(world.windows("keeper"), [], "keeper's window is hidden")
    world.view("(window.was.length = 0, 1)")
    wait("silence", lambda: world.view("track.muted") is True, 5)
    time.sleep(2)
    same(world.view("[track.muted, track.readyState]"), [True, "live"], "and it stays silent")
    world.key("ctrl+alt+space")
    wait("keeper's window is back", lambda: world.windows("keeper"))
    time.sleep(1)
    world.still("back")
    print(f"  back: keeper shows {world.views()!r}, T3 on screen {world.on_screen()}, muted {world.view('track.muted')}")
    if world.views() != "Companion":
        same(world.view("track.muted"), True, "T3 is not seen, and hears nothing")
        world.go("Companion")
    world.shown_now("the conversation")
    wait("it hears again", lambda: world.view("track.muted") is False, 5)
    # keeper's key leads to Chats, so T3 may be seen for a moment on the way there.
    was = world.view("window.was")
    assert was[-1:] == ["unmute"] and "ended" not in was, f"back and never ended: {was}"


heard_away.x11_only = "where a program can take no key of the whole desktop's"

SCENARIOS = [
    *[ways, ways_twice, hasty, hasty_later, shrunk, covered, toasts, keys, asks, told, told_apart, told_keys, told_keys_apart, told_two],
    *[apart, server_goes, access, handed, heard_away],
]


# ------------------------------------------------ without the side menu (4.3)

# T3's client by its upper left corner; what keeper has it in by the edge of its bar, and the
# list of conversations by its own edge. No page here has these colours of itself.
MARKS = {"t3": "d0208a", "window": "1fc8a0", "stone": "e0a010", "list": "4060f0"}
PLACES = (
    "[...document.querySelectorAll('[data-slot=companion-bar] button')]"
    ".find((e) => /^Places/.test(e.getAttribute('aria-label') ?? e.textContent.trim()))"
)
LISTED = "document.querySelector('.places-list .places-go') !== null"
MENU = "document.querySelector('nav[aria-label=Views]')"
FILL, SHRINK = "[data-slot=companion-fill]", "[data-slot=companion-shrink]"

# Looks at the screen until its standard input ends: a row for each change of what is drawn at
# these spots, which stand one above the other in one look.
WATCH = """
import gi, json, select, sys, time
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk
root, spots, columns = Gdk.get_default_root_window(), json.loads(sys.argv[1]), {}
for at, (x, y, colour) in enumerate(spots):
    columns.setdefault(x, []).append((y, bytes.fromhex(colour), at))

def look():
    seen = [False] * len(spots)
    for x, column in columns.items():
        top, last = min(one[0] for one in column), max(one[0] for one in column)
        part = Gdk.pixbuf_get_from_window(root, x, top, 1, last - top + 1)
        data, line = part.get_pixels(), part.get_rowstride()
        for y, colour, at in column:
            seen[at] = data[(y - top) * line :][:3] == colour
    return seen

look()
print("ready", flush=True)
rows, looks, longest, last = [], 0, 0, time.time()
while not select.select([sys.stdin], [], [], 0.0005)[0]:
    seen, now = look(), time.time()
    looks, longest, last = looks + 1, max(longest, now - last), now
    if not rows or rows[-1][1] != seen:
        rows.append([now * 1000, seen])
print(json.dumps({"rows": rows, "until": last * 1000, "looks": looks, "longest": longest * 1000}))
"""

# keeper's page at every frame of its own: whether the list of places is in it, or the words
# that stand for it until it came, and whether the conversation in the whole window is.
EVERY_FRAME = """(() => {
  const rows = (window.everyFrame = []);
  const seen = (css) => [...document.querySelectorAll(css)].some((e) =>
    e.getClientRects().length > 0 && getComputedStyle(e).visibility === "visible");
  const look = () => {
    if (window.everyFrame !== rows) return;
    rows.push([Date.now(), seen(".places-list, .places-waits"), seen("[data-whole]")]);
    requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
  return 1;
})()"""


class Frames:
    """The screen while something is done (`with`), some hundred times a second, and keeper's
    page at each of its frames. `spots`: a name, and where on the page which mark is drawn then."""

    def __init__(self, world, **spots):
        self.world, self.names = world, list(spots)
        self.spots = [
            [round(x * world.scale), round(y * world.scale), MARKS[mark]] for x, y, mark in spots.values()
        ]

    def now(self, what):
        """A name for what is done from here on, which a span is told with."""
        self.moments.append((time.time() * 1000, what))

    def __enter__(self):
        self.moments = [(0, "before")]
        self.world.own(EVERY_FRAME)
        look = [sys.executable, "-c", WATCH, json.dumps(self.spots)]
        self.eye = self.world.start(look, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert self.eye.stdout.readline().strip() == "ready", "the screen cannot be looked at"
        return self

    def __exit__(self, *failed):
        said = json.loads(self.eye.communicate("", timeout=20)[0])
        self.page = self.world.own("(() => { const all = window.everyFrame; window.everyFrame = null; return all; })()")
        self.looks, self.longest = said["looks"], said["longest"]
        rows = [(at, dict(zip(self.names, seen))) for at, seen in said["rows"]]
        ends = [at for at, _ in rows[1:]] + [said["until"]]
        self.rows = [(at, end, seen) for (at, seen), end in zip(rows, ends)]

    def spans(self, wrong):
        """Where `wrong` holds of the screen: since when, for how many ms, at which frame of
        keeper's page and for how many of them."""
        found = []
        for at, end, seen in self.rows:
            if not wrong(seen):
                continue
            if found and found[-1][1] == at:
                found[-1][1] = end
            else:
                found.append([at, end])
        frames = [one[0] for one in self.page]
        return [
            {
                "as": [what for since, what in self.moments if since <= at][-1],
                "ms": round(end - at, 1),
                "frame": sum(one < at for one in frames),
                "frames": sum(at <= one < end for one in frames),
            }
            for at, end in found
        ]

    def told(self):
        return f"{self.looks} looks, none more than {self.longest:.0f} ms after the last; {len(self.page)} frames"


def brief(spans):
    if not spans:
        return "never"
    return f"{len(spans)} times, the longest {max(one['ms'] for one in spans)} ms, {max(one['frames'] for one in spans)} frames"


def marked(world):
    """The marks, on both pages, for as long as these are there."""
    world.view(
        "(() => { document.getElementById('marks')?.remove();"
        " const all = document.body.appendChild(Object.assign(document.createElement('div'), { id: 'marks' }));"
        " for (const size of ['32px;height:8px', '8px;height:120px'])"
        " all.appendChild(document.createElement('i')).style ="
        f" 'position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;background:#{MARKS['t3']};width:' + size;"
        " return 1; })()"
    )
    edge = "outline:4px solid #{}!important;outline-offset:-4px!important"
    rules = {"companion-bar": "window", "stone-bar": "stone", "agents-sidebar": "list"}
    css = "".join(f"[data-slot={slot}]{{{edge.format(MARKS[mark])}}}" for slot, mark in rules.items())
    world.own(
        "(() => { const all = new CSSStyleSheet();"
        f" all.replaceSync({json.dumps(css)});"
        " document.adoptedStyleSheets = [...document.adoptedStyleSheets, all]; return 1; })()"
    )


def lies(world, name, within=15):
    """T3's client lies on its slot to the pixel, wherever that is: its corners by the screen,
    and what lies beside them. Answers the slot. (`Whole.stands` knows the one beside the menu.)"""
    ink, d = "7a20d0", 3
    world.view(
        "(() => { document.getElementById('corners')?.remove();"
        " const all = document.body.appendChild(Object.assign(document.createElement('div'), { id: 'corners' }));"
        " for (const at of ['left:0;top:0', 'right:0;top:0', 'left:0;bottom:0', 'right:0;bottom:0'])"
        " all.appendChild(document.createElement('i')).style ="
        f" 'position:fixed;width:6px;height:6px;z-index:2147483647;pointer-events:none;background:#{ink};' + at;"
        " return 1; })()"
    )
    wide, high = world.size

    def exact():
        x, y, width, height = world.slot() or (0, 0, 0, 0)
        if not width:
            return None
        right, bottom = x + width, y + height
        corners = [(x + d, y + d), (right - d, y + d), (x + d, bottom - d), (right - d, bottom - d)]
        beside = [(x - d, y + d), (right + d, y + d), (x + d, y - d), (x + d, bottom + d)]
        beside = [(a, b) for a, b in beside if 0 <= a < wide and 0 <= b < high]
        seen = world.colours(world.shot(name), corners + beside)
        inner = world.view("[innerWidth, innerHeight]") or [0, 0]
        world.seen = [(x, y, width, height), inner, seen]
        fits = abs(inner[0] - width) <= 1 and abs(inner[1] - height) <= 1
        return (x, y, width, height) if fits and seen[:4] == [ink] * 4 and ink not in seen[4:] else None

    try:
        at = wait(f"T3 lies exactly on its slot ({name})", exact, within, 0.2)
    finally:
        world.view("(document.getElementById('corners')?.remove(), 1)")
    clear = world.own(
        f"(() => {{ const [x, y, w, h] = {json.dumps(at)};"
        " const slot = document.querySelector('[data-slot=companion-inside]');"
        " return [[0.02, 0.02], [0.98, 0.02], [0.5, 0.5], [0.02, 0.98], [0.98, 0.98]].every(([a, b]) =>"
        " slot.contains(document.elementFromPoint(x + w * a, y + h * b))); })()"
    )
    same(clear, True, f"nothing of keeper's lies under it but the slot ({name})")
    return at


def without_menu(world):
    """As most people have it: the side menu hidden by its key, which is keeper's."""
    if world.in_view():
        world.key("F6")
        wait("the keyboard is keeper's", lambda: world.own("document.hasFocus()"))
    world.key("alt+shift+b")
    wait("the side menu is gone", lambda: world.own(f"{MENU} === null"))
    world.at_rest(world.slot)


def one_load(world, text, how):
    world.kept(f"the same page, {how}")
    same(world.view("performance.getEntriesByType('navigation').length"), 1, f"one load, {how}")
    same(world.draft(), text, f"the draft, {how}")


def laid(world, at, dx=0, shown=True):
    """The view laid by this hand, and not by the page's: for the controls alone."""
    x, y, width, height = at
    world.call("companion_inside_place", x=x + dx, y=y, width=width, height=height, shown=shown)


def over_places(world):
    """`Places` out of the conversation in the whole window, without the menu: at no moment is
    the list, or the words that stand for it, drawn while T3 lies on the screen; by the
    mouse and by the keyboard, there and back. Then the page is the same, with its draft."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.write("Bring the blanket")
    without_menu(world)
    at = lies(world, "before")
    marked(world)
    x, y = at[0] + 24, at[1]
    spots = {"window": (x, y - 2, "window"), "t3": (x, y + 4, "t3")}
    under = lambda one: one["t3"] and not one["window"]
    bare = lambda one: one["window"] and not one["t3"]
    both = {"window": True, "t3": True}

    # The control: a view that is laid on the list is seen by this record.
    world.tap(PLACES)
    wait("the list", lambda: world.own(LISTED), 20)
    world.hidden_now("the list stands there")
    time.sleep(0.5)
    with Frames(world, **spots) as fault:
        laid(world, at)
        time.sleep(0.15)
        laid(world, at, shown=False)
        time.sleep(0.4)
    found = fault.spans(under)
    print(f"  the control, the view laid on the list by hand: {found}; {fault.told()}")
    assert found and sum(one["ms"] for one in found) > 80, f"a view on the list is not seen: {fault.rows}"
    world.key("Escape")
    world.shown_now("the control is over")
    lies(world, "after-the-control")

    failures, gone = [], []
    for turn, by in enumerate(["mouse", "keys"] * 4):
        with Frames(world, **spots) as frames:
            time.sleep(0.2)
            frames.now("it opens")
            if by == "mouse":
                world.tap(PLACES)
            else:
                # Escape gave it back to the button.
                world.own(f"({PLACES}.focus(), 1)")
                world.key("Return")
            wait("the list", lambda: world.own(LISTED), 20)
            time.sleep(0.7)
            if turn == 0:
                world.shot("list")
            frames.now("it closes")
            world.key("Escape")
            world.shown_now("the list was closed")
            time.sleep(0.5)
        # The record is one of what was done.
        same([frames.rows[0][2], frames.rows[-1][2]], [both, both], f"the first and the last look, turn {turn}")
        assert any(not one["t3"] and not one["window"] for _, _, one in frames.rows), f"the list was seen: {frames.rows}"
        assert any(listed for _, listed, _ in frames.page), "the list was in keeper's page"
        together = [n for n, (_, listed, whole) in enumerate(frames.page) if listed and whole]
        same(together, [], "no frame of keeper's page has the list and the conversation")
        found = frames.spans(under)
        print(f"  {turn}, by the {by}: on the list {found}; {frames.told()}")
        failures += [{"turn": turn, "by": by} | one for one in found]
        gone += [one["ms"] for one in frames.spans(bare) if one["as"] == "it opens"]
    same(lies(world, "after"), at, "it stands where it stood")
    one_load(world, "Bring the blanket", "after the list")
    print(f"  as it opens T3 is gone before the page gives way, by so many ms: {gone}")
    for when in ("it opens", "it closes"):
        those = [one for one in failures if one["as"] == when]
        print(f"  as {when}: T3 on the list {len(those)} times in 8, the longest {max([one['ms'] for one in those], default=0)} ms")
    assert not failures, f"T3 lay on the list {len(failures)} times: {failures}"


over_places.x11_only = "where no program can look at the screen at every frame"


def quick(world, css, corner):
    """Press a button of keeper's the moment it is what lies there, at rest or not."""
    button = world.one(css)
    there = lambda: world.own(
        f"(() => {{ const e = {button}; if (!e) return null; const r = e.getBoundingClientRect();"
        " const x = r.x + r.width / 2, y = r.y + r.height / 2, at = document.elementFromPoint(x, y);"
        " return at && e.contains(at) ? [x, y] : null; })()"
    )
    x, y = wait(f"{css} can be pressed", there, 10, 0.005)
    to = corner[0] + round(x * world.scale), corner[1] + round(y * world.scale)
    world.run("xdotool", "mousemove", *to, "click", 1)


def back_and_forth(world):
    """From the stone to the whole window and back, five times as fast as the button can be
    pressed: whenever it rests T3 stands where it belongs and fills it, loaded once, with
    its draft. What the screen had on the way is told."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.place_on_map("Companion")
    world.twice(world.map_row("Plan the picnic"))
    world.state("ready", threadId=first, within=40)
    world.shows("Pack the sandwiches.")
    wait("the keyboard is in T3", world.in_view, 15)
    world.keep()
    world.write("Bring the blanket")
    world.key("F6")
    wait("the keyboard is keeper's", lambda: world.own("document.hasFocus()"))
    world.key("alt+shift+b")
    wait("the side menu is gone", lambda: world.own(f"{MENU} === null"))
    world.at_rest(world.slot)
    marked(world)
    foot = lambda slot: world.own(f"document.querySelector('[data-slot={slot}]').getBoundingClientRect().bottom - 2")
    on_stone = lies(world, "stone")
    spots = {
        "stone": (on_stone[0] + 24, foot("stone-bar"), "stone"),
        "t3 on the stone": (on_stone[0] + 24, on_stone[1] + 4, "t3"),
    }
    world.tap(world.one(FILL))
    in_window = lies(world, "window")
    assert in_window != on_stone, "the whole window is another place"
    spots |= {
        "window": (in_window[0] + 24, foot("companion-bar"), "window"),
        "t3 in the window": (in_window[0] + 24, in_window[1] + 4, "t3"),
    }

    # The control: laid beside its slot by hand, it is found to be beside it.
    laid(world, in_window, 40)
    try:
        lies(world, "beside", 3)
    except AssertionError as said:
        print(f"  the control, the view laid 40 px beside its slot: {str(said)[:160]}")
    else:
        raise AssertionError("a view beside its slot is not seen")
    laid(world, in_window)
    same(lies(world, "window-again"), in_window, "the control is over")
    world.tap(world.one(SHRINK))
    same(lies(world, "stone-again"), on_stone, "back on the stone")

    here = {"stone": True, "t3 on the stone": True, "window": False, "t3 in the window": False}
    there = {name: not seen for name, seen in here.items()}
    alone = lambda one: (one["t3 on the stone"] and not one["stone"]) or (one["t3 in the window"] and not one["window"])
    bare = lambda one: (one["stone"] and not one["t3 on the stone"]) or (one["window"] and not one["t3 in the window"])
    corner = world.corner()
    for name, presses in (("back on the stone", [FILL, SHRINK] * 5), ("in the window", [*[FILL, SHRINK] * 5, FILL]), ("and back once more", [SHRINK])):
        began = time.monotonic()
        with Frames(world, **spots) as frames:
            for css in presses:
                quick(world, css, corner)
            took = time.monotonic() - began
            time.sleep(2)
        ends, place = (there, in_window) if presses[-1] == FILL else (here, on_stone)
        print(
            f"  {name}: {len(presses)} presses in {took:.1f} s; on the way T3 where its host was not drawn: {brief(frames.spans(alone))};"
            f" a host without T3: {brief(frames.spans(bare))}; {frames.told()}"
        )
        same(frames.rows[-1][2], ends, f"the screen at rest, {name}")
        same(world.on_screen(), True, f"T3 is seen, {name}")
        same(lies(world, name.replace(" ", "-")), place, f"where it belongs, {name}")
        one_load(world, "Bring the blanket", name)
    same(world.state()["threadId"], first, "the same conversation")


back_and_forth.x11_only = over_places.x11_only


# What a letter of the map's own changes: its light, its motion, the inspector, a flag, where it stands.
ON_THE_MAP = """(() => {
  const view = document.querySelector(".journey-view");
  return { light: view?.dataset.light ?? null, motion: view?.dataset.motion ?? null,
    inspector: document.querySelector(".journey-water-inspector") !== null,
    flags: document.querySelectorAll(".place-flag").length,
    at: document.querySelector(".journey-map")?.getAttribute("aria-label") ?? null };
})()"""
HEARS = "(window.keys ? (keys.length = 0) : (window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true)), 1)"
IN_WINDOW = "document.querySelector('[data-whole]') !== null"
HAS = (
    "document.hasFocus() ? (document.activeElement?.getAttribute('aria-label')"
    " ?? document.activeElement?.textContent?.trim().slice(0, 40) ?? 'nothing') : 'T3'"
)


def writing_on(world):
    """Half a sentence in T3, `Places` by the mouse, Escape, and writing on: it is told where the
    letters go, and on the map they do nothing: no flag, no light, no inspector."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.write("Bring the")
    without_menu(world)
    world.press_in(world.COMPOSER)
    world.key("End")
    wait("the keyboard is in T3", world.in_view)
    before = world.own(ON_THE_MAP)
    assert before["at"], f"the map lies under the conversation: {before}"
    world.tap(PLACES)
    wait("the list", lambda: world.own(LISTED), 20)
    time.sleep(0.6)
    world.key("Escape")
    world.shown_now("the list was closed")
    time.sleep(0.4)
    print(f"  after Escape the keyboard is on: {world.own(HAS)!r}")
    world.own(HEARS)
    world.view(HEARS)
    # Among them are the map's own letters: p, i, l, m.
    world.type(" pill in time")
    time.sleep(1)
    listed = world.own(LISTED)
    print(f"  keeper heard {''.join(one for one in world.own('window.keys') if len(one) == 1)!r},"
          f" T3 heard {''.join(one for one in world.view('window.keys') if len(one) == 1)!r}; its draft is {world.draft()!r}")
    print(f"  the list of places is {'open again, for the space pressed its button' if listed else 'closed'}; the keyboard is on {world.own(HAS)!r}")
    world.shot("written")
    same(world.own(ON_THE_MAP), before, "the letters did nothing on the map")
    same(world.own(IN_WINDOW), True, "and led nowhere")
    if listed:
        world.key("Escape")
        wait("the list is closed", lambda: not world.own(LISTED))
        world.shown_now("the list was closed again")
    world.press_in(world.COMPOSER)
    world.key("End")
    world.type(" blanket")
    wait("one press in T3 and the sentence goes on", lambda: world.draft().endswith("blanket"), 8)
    assert world.draft().startswith("Bring the"), world.draft()
    same(world.own(ON_THE_MAP), before, "nor after it")
    one_load(world, world.draft(), "after the letters")


def beside_the_menu(world):
    """The side menu shown and hidden beside the conversation, by its key: T3 never lies on
    what is beside it, leaves no gap, has its new width at once and never goes."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.write("Bring the blanket")
    without_menu(world)
    marked(world)
    narrow = lies(world, "hidden")
    world.key("alt+shift+b")
    wait("the side menu", lambda: world.own(f"{MENU} !== null"))
    wide = lies(world, "shown")
    by = wide[0] - narrow[0]
    same((by > 0, wide[2]), (True, narrow[2] - by), "it gives the menu its room and no more")
    world.key("alt+shift+b")
    same(lies(world, "hidden-again"), narrow, "and has it again")
    # The list begins under its picture, and T3's mark is 120 px high.
    y = narrow[1] + 106
    spots = {}
    for name, at in (("hidden", narrow), ("shown", wide)):
        spots[f"list, {name}"] = (at[0] - 2, y, "list")
        spots[f"t3, {name}"] = (at[0] + 4, y, "t3")
    apart = lambda one: any(one[f"t3, {name}"] and not one[f"list, {name}"] for name in ("hidden", "shown"))
    gone = lambda one: not one["t3, hidden"] and not one["t3, shown"]
    world.view("(window.went = 0, document.addEventListener('visibilitychange', () => went++), 1)")
    worst = 0
    for turn in range(4):
        with Frames(world, **spots) as frames:
            time.sleep(0.2)
            for what in ("the menu comes", "the menu goes"):
                frames.now(what)
                world.key("alt+shift+b")
                time.sleep(0.7)
        late = frames.spans(apart)
        worst = max([worst, *(one["ms"] for one in late)])
        print(f"  {turn}: beside its new place {late}; not on the screen {frames.spans(gone)}; {frames.told()}")
        same(frames.rows[-1][2], frames.rows[0][2], "it ends as it began")
        same([frames.rows[0][2][one] for one in ("list, hidden", "t3, hidden")], [True, True], "both are seen beside each other")
        assert any(one["t3, shown"] for _, _, one in frames.rows), "it was beside the menu"
    same(world.view("window.went"), 0, "it was never hidden")
    same(lies(world, "after"), narrow, "it stands where it stood")
    one_load(world, "Bring the blanket", "beside the menu")
    assert worst < 100, f"its new width came {worst} ms late"


beside_the_menu.x11_only = over_places.x11_only


def round_by_f6(world):
    """F6 round keeper and T3, there and back, without the side menu and with it; T3 has the
    letters each time the round ends in it."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.write("Bring")
    has = lambda css: world.own(f"document.hasFocus() && document.activeElement?.closest({json.dumps(css)}) != null")
    listed, menu = ("the list", "[data-slot=agents-sidebar]"), ("the menu", "[data-companion-menu]")
    without_menu(world)
    text = "Bring"
    for name, stops in (("without the menu", [listed]), ("with the menu", [menu, listed])):
        if stops[0] == menu:
            world.key("F6")
            wait("the keyboard is keeper's", lambda: world.own("document.hasFocus()"))
            world.key("alt+shift+b")
            wait("the side menu", lambda: world.own(f"{MENU} !== null"))
        world.press_in(world.COMPOSER)
        world.key("End")
        for key, way in (("F6", stops), ("shift+F6", stops[::-1])):
            wait("the keyboard is in T3", world.in_view)
            for stop, css in way:
                world.key(key)
                wait(f"{key}: {stop}, {name}", lambda: has(css), 6)
                same(world.on_screen(), True, "T3 stays in sight")
            world.key(key)
            wait(f"{key}: T3, {name}", world.in_view, 6)
            # As a hand goes on. Within a tenth of a second the first key was lost once.
            time.sleep(0.4)
            world.own(HEARS)
            world.view(HEARS)
            world.type(" on")
            text += " on"
            try:
                wait(f"T3 has the letters, {name}", lambda: world.draft() == text, 6)
            except AssertionError as said:
                heard = [world.own("window.keys"), world.view("window.keys")]
                raise AssertionError(f"{said}; {text!r} was written, its draft is {world.draft()!r}; keeper and T3 heard {heard}")
    one_load(world, text, "after the rounds")


def notice_beside(world):
    """A notice of keeper's while the list of conversations is folded: T3 gives up a band for
    it, takes it again, and has the keyboard and every letter all the while."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.tap(world.one("[data-slot=companion-conversations]"))
    whole = world.at_rest(world.slot)
    world.place_on_map("Companion")
    x, y, width, height = world.box(world.map_row("Plan the picnic"))
    world.press(x + 60, y + height / 2)
    act = (
        "[...document.querySelectorAll('.place-stone-act')].find((e) => e.textContent.includes('Pin for quick open')"
        " && e.closest('.place-row')?.innerText.includes('Plan the picnic'))"
    )
    x, y, width, height = world.box(act)
    left, top = world.corner()
    world.run("xdotool", "mousemove", "--sync", left + round(x + width / 2), top + round(y + height / 2))
    time.sleep(1)
    world.tap(act)
    toast = "document.querySelector('[data-sonner-toast]') !== null"
    wait("the notice", lambda: world.own(toast), 6, 0.05)
    world.key("shift+F11")
    world.shown_now("beside the notice")
    # The key of the map brings the view, and leaves the keyboard with keeper.
    world.press_in(world.COMPOSER)
    wait("the keyboard is in T3", world.in_view, 6)
    text, heights, began = "", [], time.monotonic()
    while world.own(toast) and time.monotonic() - began < 15:
        world.type("boats ")
        text += "boats "
        heights.append(world.slot()[3])
        same([world.on_screen(), world.in_view()], [True, True], "T3 is seen, with the keyboard")
        if len(heights) == 2:
            world.shot("notice")
    assert heights, "the notice went before T3 was there"
    print(f"  its height beside the notice {min(heights)}, without it {whole[3]}; {len(heights)} words meanwhile")
    assert min(heights) < whole[3], "T3 gave up a band"
    wait("T3 has all its room", lambda: world.slot() == whole, 6)
    world.type("home")
    wait("every letter is there", lambda: world.draft() == text + "home", 8)
    same(list(lies(world, "after")), list(whole), "it stands where it stood")
    one_load(world, text + "home", "after the notice")


def dialog_left(world):
    """A dialog of the map's with words in it, and a notice leads to a conversation over it:
    Escape there leaves it alone, `Places` leads out to it, and the words are whole."""
    (first, _), desktop = with_notices(world, PICNIC, GARDEN)
    world.opened(first)
    world.go("River")
    world.hidden_now("the map is shown")
    without_menu(world)
    world.tap("document.querySelector('.journey-view [aria-label^=\"New folder in\"]')", within=20)
    field = "document.querySelector('[data-testid=journey-action-dialog] input')"
    wait("the dialog", lambda: world.own(f"Boolean({field})"), 15)
    time.sleep(0.5)
    world.own(f"({field}.focus(), 1)")
    world.type("Half a name")
    words = lambda: world.own(f"{field}?.value ?? null")
    wait("the words", lambda: words() == "Half a name", 6)
    world.still("dialog")

    shed = world.conversation("Tidy the shed", "ASK: 1", until_done=False)
    other = world.start(["python3", "-c", OTHER], stdout=subprocess.PIPE)
    wait("another program's window", lambda: world.windows("elsewhere"))
    one = desktop.shown(1, "a notice")
    desktop.press(one, other)
    world.state("ready", threadId=shed, within=20)
    wait("the whole window", lambda: world.own(IN_WINDOW))
    world.shown_now("the notice was pressed")
    wait("keeper came forward", lambda: world.run("xdotool", "getactivewindow", "getwindowname") == "keeper")
    lies(world, "over-the-dialog")
    same(words(), "Half a name", "the dialog lies under it")

    # Escape by keeper's keyboard, and in T3.
    world.tap(world.one("[data-slot=agents-sidebar] input"))
    world.key("Escape", "Escape")
    time.sleep(0.6)
    same([words(), world.own(IN_WINDOW)], ["Half a name", True], "keeper's Escape leaves both alone")
    world.press_in(world.COMPOSER if world.view(f"Boolean({world.COMPOSER})") else "document.body")
    world.key("Escape")
    time.sleep(0.6)
    same(words(), "Half a name", "and T3's too")

    world.tap(PLACES)
    wait("out to the map", lambda: not world.own(IN_WINDOW))
    world.hidden_now("the dialog is shown")
    same([words(), world.own(LISTED)], ["Half a name", False], "the words are whole, and no list lies on them")
    wait("the keyboard is in the dialog", lambda: world.own(
        "document.hasFocus() && document.activeElement?.closest('[data-testid=journey-action-dialog]') != null"), 6)
    world.still("led-out")
    world.key("Escape")
    wait("in sight the key is its own", lambda: not world.own(f"Boolean({field})"), 6)


# keeper's page from its first moment on: a row for each change of what stands in it.
EVERY_START = """(() => {
  if (window.everyStart) return 1;
  const rows = (window.everyStart = []), began = performance.now();
  const there = (css) => [...document.querySelectorAll(css)].some((e) => e.getClientRects().length > 0);
  let last = "", frames = 0;
  const look = () => {
    frames += 1;
    const words = document.getElementById("root")?.textContent ?? "";
    const now = { river: document.querySelector("[data-river-state]")?.dataset.riverState ?? null,
      menu: there("nav[aria-label=Views]"), chats: words.includes("Chat list"),
      opening: words.includes("Opening the river map"), bar: there("#journey-places"),
      stone: there("[data-place=river]") };
    const said = JSON.stringify(now);
    if (said !== last) rows.push([Math.round(performance.now()), frames, now]);
    last = said;
    if (!now.stone && performance.now() - began < 60000) requestAnimationFrame(look);
  };
  look();
  return 1;
})()"""


def cold_starts(world):
    """keeper is closed and begun again three times, without the side menu: frame by frame, is
    the menu or Chats drawn before the map's bar? On a screen of its own it is a hint alone."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    without_menu(world)
    asks, drawn = world.asked, []
    for turn in range(3):
        time.sleep(1)
        world.close("keeper")
        world.app.wait(20)
        world.pages.clear()
        met = []

        def first_of_all(origin, expression):
            # The recorder goes in with the first word there is with the new page.
            if not met and asks(origin, EVERY_START) == 1:
                met.append(1)
            return asks(origin, expression)

        world.asked = first_of_all
        world.keeper()
        world.asked = asks
        wait("the map", lambda: world.own("window.everyStart.at(-1)?.[2].stone"), 40)
        rows = world.own("window.everyStart")
        shell = next(at for at, _, one in rows if one["river"] is not None)
        when = lambda name: next((at - shell for at, _, one in rows if one[name]), None)
        joined = next((at - shell for at, _, one in rows if one["river"] == "there"), None)
        early = [(at - shell, one) for at, _, one in rows if (one["menu"] or one["chats"]) and at - shell < (when("bar") or 0)]
        print(
            f"  start {turn}: the shell {shell} ms after the page began{', seen from there on alone' if rows[0][2]['river'] is not None else ''};"
            f" from then on the sentence at {when('opening')}, the River at {joined}, the bar at {when('bar')}, the stone at {when('stone')} ms;"
            f" {rows[-1][1]} frames, the menu or Chats before the bar: {early or 'never'}"
        )
        if early:
            drawn.append((turn, early, when("bar")))
    world.still("begun")
    # The wait of five seconds is over on a machine that is slower than that: then they are meant.
    assert not [one for one in drawn if one[2] <= 5000], f"drawn before the bar: {drawn}"


# keeper's page asks the shell by `fetch`. The view's places may be held back here, as a loaded machine does; they, the wish
# for the keyboard and the keys the page hears are noted.
SAYS_LATE = """(() => {
  if (window.saidAll) return 1;
  const own = window.fetch;
  window.saidAll = [];
  window.heardThen = [];
  window.placesWait = 0;
  for (const name of ["keydown", "keyup", "pointerdown", "blur", "focus"])
    addEventListener(name, (e) => { if (e.target === window || e.code || name === "pointerdown")
      window.heardThen.push([Date.now(), name, e.code ?? "", e.repeat ? "again" : ""]); }, true);
  const shown = (body) => {
    try { return JSON.parse(typeof body === "string" ? body : new TextDecoder().decode(body)).shown; } catch { return null; }
  };
  window.fetch = (...all) => {
    const what = /companion_inside_(place|focus)/.exec(String(all[0]?.url ?? all[0]))?.[1];
    if (what === undefined) return own(...all);
    const one = [Date.now(), null, what === "place" ? (shown(all[1]?.body) ? "place, shown" : "place, hidden") : "the keyboard"];
    window.saidAll.push(one);
    const wait = what === "place" ? window.placesWait : 0;
    const sent = wait === 0 ? own(...all) : new Promise((go) => setTimeout(go, wait)).then(() => own(...all));
    return sent.then((answer) => { one[1] = Date.now(); return answer; });
  };
  return 1;
})()"""


def goes_in(world, what, act, lost, leads=True):
    """`act` leads to T3's view, in another place of keeper's where it `leads`: whether the keyboard is in T3 then, else it is
    `lost`. Told with the order of what the shell was asked. (After `SAYS_LATE`.)"""
    before = world.views()
    began = world.own("(window.saidAll.length = window.heardThen.length = 0, Date.now())")
    act()
    if leads:
        wait(what, lambda: world.views() != before, 6)
    shown = "window.saidAll.some(([, till, one]) => one === 'place, shown' && till !== null)"
    wait(f"the shell was told where T3 is: {what}", lambda: world.own(shown), 8)
    until = time.monotonic() + 3
    while not world.in_view() and time.monotonic() < until:
        time.sleep(0.1)
    went = world.in_view()
    said, heard = ([[at - began, *one] for at, *one in world.own(all_)] for all_ in ("window.saidAll", "window.heardThen"))
    said = [f"{one} {since}-{None if till is None else till - began}" for since, till, one in said]
    print(f"  {what}: {'into T3' if went else 'NOT into T3'}; said, from when until answered: {'; '.join(said)}")
    if not went:
        print(f"     keeper's page heard {[' '.join(map(str, one)).strip() for one in heard]}")
        lost.append(what)


def from_the_map(world):
    """The conversation's row on the map has the focus, and T3 is out of sight."""
    world.place_on_map("Companion")
    world.hidden_now("the map is shown")
    x, y, width, height = world.box(world.map_row("Plan the picnic"))
    world.press(x + 60, y + height / 2)


def held_enter(world):
    """Enter held on a conversation's row of the map and let go, again and again: T3 has the
    keyboard once the key is up, and not before."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.own(SAYS_LATE)
    lost = []

    def hold():
        world.run("xdotool", "keydown", "Return")
        time.sleep(1.8)
        early = world.in_view()
        world.run("xdotool", "keyup", "Return")
        same(early, False, "the keyboard waits until the key is up")

    for turn in range(6):
        from_the_map(world)
        goes_in(world, f"{turn} Enter held", hold, lost, leads=False)
    world.kept("all the while")
    assert not lost, f"the keyboard did not go in {len(lost)} times of 6: {lost}"


def late_places(world):
    """The shell hears each place of the view 0.4 s late and the wish for the keyboard at once: a conversation
    opened by Enter from the map, and the key in T3 for the whole window and back, have the keyboard in T3 all the same."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.own(SAYS_LATE)
    lost = []
    for turn in range(3):
        world.own("window.placesWait = 0")
        from_the_map(world)
        world.own("window.placesWait = 400")
        goes_in(world, f"{turn} Enter on the map", lambda: world.key("Return"), lost, leads=False)
        for what in ("the whole window", "back on the stone"):
            # It begins in T3, whatever became of the one before.
            world.press_in(world.COMPOSER)
            wait("the keyboard is in T3", world.in_view, 6)
            goes_in(world, f"{turn} {what}", lambda: world.key("shift+F11"), lost)
    world.own("window.placesWait = 0")
    world.kept("all the while")
    assert not lost, f"the keyboard did not go in {len(lost)} times of 9: {lost}"


def late_shift(world):
    """T3's page is 0.3 s late with its answer to Shift alone, as a busy one is, and WebKit gives the window what a
    page did not take: the key for the whole window keeps the keyboard in T3, and so does Enter from the map after it."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.opened(first)
    world.keep()
    world.own(SAYS_LATE)
    world.view(
        "(window.shiftWaits = 0, addEventListener('keydown', (e) => { const began = Date.now();"
        " while (e.key === 'Shift' && Date.now() - began < window.shiftWaits); }, true), 1)"
    )
    lost = []
    for turn in range(2):
        world.view("window.shiftWaits = 0")
        from_the_map(world)
        goes_in(world, f"{turn} Enter on the map", lambda: world.key("Return"), lost, leads=False)
        for what in ("the whole window", "back on the stone"):
            world.press_in(world.COMPOSER)
            wait("the keyboard is in T3", world.in_view, 6)
            world.view("window.shiftWaits = 300")
            goes_in(world, f"{turn} {what}, Shift answered late", lambda: world.key("shift+F11"), lost)
    world.kept("all the while")
    assert not lost, f"the keyboard did not go in {len(lost)} times of 6: {lost}"


SCENARIOS += [
    *[over_places, back_and_forth, writing_on, beside_the_menu, round_by_f6, notice_beside, dialog_left, cold_starts],
    *[held_enter, late_places, late_shift],
]
