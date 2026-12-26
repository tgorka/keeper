"""T3 Code's client on the map's large stone (D-122), for `inside.py`: from a row
of the map to the stone, to the whole window and back by one key and by the
buttons, what covers it, too little room, a step back, dictation, and a node
asked about. The page and the person's hand are `joint.Whole`'s.
"""
import json
import time

from inside import same, wait
from joint import GARDEN, PICNIC, Whole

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
    first, _ = world.begin(("Plan the picnic", LONG), GARDEN)
    world.flag_up()
    world.menu(False)
    world.from_the_list("Plan the picnic", first)
    world.shows("Line 89")
    world.exactly("wide", 685, 503)
    wait("the keyboard is in T3", world.in_view, 15)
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
            world.shown_now(how)
            same(world.views(), "Companion", f"the whole window, {how}")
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
    first, _ = world.begin(PICNIC, GARDEN)
    world.go("River")
    world.menu(True)
    world.from_the_list("Plan the picnic", first)
    world.exactly("menu", 648, 503)
    world.still("menu")


def stone_covered(world):
    """What keeper lays over the stone hides T3 for as long as it is there: the
    search, its answer, Options, a dialog and the list of links."""
    first, _ = world.begin(PICNIC, GARDEN)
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
        # A menu beside the stone, as Options where its words are short, hides nothing.
        x, y, width, height = world.at_rest(world.slot)
        lies = world.own(
            f"(() => {{ const r = {stands}.getBoundingClientRect(); return r.left < {x + width} && r.right > {x}"
            f" && r.top < {y + height} && r.bottom > {y}; }})()"
        )
        if lies:
            world.hidden_now(name)
        else:
            same(world.on_screen(), True, f"T3 stays beside {name}")
        world.still(name)
        closes()
        wait(f"{name} is gone", lambda: not world.own(f"Boolean({stands})"), 10)
        back(name)

    sunk = "document.querySelector('.journey-plane[data-sunk]')"

    def close_search():
        # One Escape for each thing that is open; the next one would put the conversation away.
        for _ in range(3):
            if not world.own(f"Boolean({sunk})"):
                break
            world.key("Escape")
            time.sleep(0.6)

    over("search", lambda: world.tap(world.named("Search Atlas") + " ?? document.querySelector('.journey-search button, .journey-search input')"),
         sunk, close_search)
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
    world.key("Escape", "Escape")
    if not world.own(STANDS):
        world.key("Escape")
    back("the answer")


def stone_small(world):
    """The window shrinks and grows: T3 is never shown as a phone's page, and the
    stone says why with one button."""
    first, _ = world.begin(PICNIC, GARDEN)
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
    world.shown_now("the whole window")
    same(world.views(), "Companion", "the whole window")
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


def stone_hears(world):
    """T3's own dictation on the stone: keeper asks for the microphone once, and T3
    hears on the stone and in the whole window, and nothing while put away."""
    first, _ = world.begin(PICNIC, GARDEN)
    world.from_the_list("Plan the picnic", first)
    speak = "document.querySelector('button[aria-label=\"Start voice input\"]')"
    question = "Let T3 Code use the microphone\\?"
    # Every stream T3 asks for is noted, with what becomes of its sound: on the prototype,
    # since the engine may let go of what is written on the object itself.
    world.view(
        "(() => { const all = window.sounds = [], media = MediaDevices.prototype, was = media.getUserMedia;"
        " media.getUserMedia = async function (...a) { const s = await was.apply(this, a), track = s.getAudioTracks()[0];"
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
        world.view("(navigator.mediaDevices.getUserMedia({ audio: true }).then(() => 1), 1)")
        wait("keeper asks", lambda: world.windows(question))
    world.run("xdotool", "windowactivate", "--sync", world.windows(question)[-1])
    world.key("Tab", "Return")
    hears = lambda: world.view("[sounds.at(-1)?.track.readyState, sounds.at(-1)?.track.muted]") == ["live", False]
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


def asked_about(world):
    """A file's menu begins a conversation with one line that names it: it is in
    the composer, and nothing is sent."""
    first, _ = world.begin(PICNIC, GARDEN)
    # The one drive is the top of its map.
    world.to_folder("Tides")
    row = world.map_row("Tide tables for the winter")
    x, y, width, height = world.box(row)
    world.press(x + 60, y + height / 2, 3)
    world.tap(world.named("Ask about this…", "[role=menuitem]"), within=15)
    world.state("ready", within=40)
    line = 'About "Tide tables for the winter" (keeper://d/harbor/node/'
    wait("the line is in the composer", lambda: line in (world.draft() or ""), 25)
    print(f"  the draft: {world.draft()!r}")
    world.still("asked")
    time.sleep(5)
    assert line in world.draft(), "it is there still"
    same(world.state()["threadId"] in (None, first), True, "no conversation was made of it")


for one in (stone, stone_menu, stone_covered, stone_small, stone_back, stone_hears, asked_about):
    one.world = Stone
SCENARIOS = [stone, stone_menu, stone_covered, stone_small, stone_back, stone_hears, asked_about]
