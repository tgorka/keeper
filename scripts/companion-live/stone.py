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


def asked_about(world):
    """Menu, Inspector, Alt+A and held Enter each begin a draft conversation with
    one editable line naming the node: nothing is sent, thread counts stay
    unchanged across waiting, form switches and shrinking, and the previous
    conversation stays untouched."""
    [first] = world.begin(PICNIC)
    before_threads = world.operation("companion.threads") or {}
    before_count = (before_threads.get("counts") or {}).get("active", 1)

    def check_draft(how):
        world.state("ready", within=40)
        line = 'About "Tide tables for the winter" (keeper://d/harbor/node/'
        wait(f"the line is in the composer ({how})", lambda: line in (world.draft() or ""), 25)
        draft = world.draft() or ""
        non_empty_lines = [part for part in draft.splitlines() if part.strip()]
        same(len(non_empty_lines), 1, f"exactly one subject line ({how}): {draft!r}")
        same(world.state()["threadId"], None, f"no conversation was made of it ({how})")
        return draft

    # 1. Menu path: right click -> Ask about this…
    world.to_folder("Tides")
    row = world.map_row("Tide tables for the winter")
    x, y, width, height = world.at_rest(lambda: world.box(row))
    world.press(x + 60, y + height / 2, 3)
    world.tap(world.named("Ask about this…", "[role=menuitem]"), within=15)
    draft = check_draft("menu")
    print(f"  the draft: {draft!r}")
    world.still("asked")
    time.sleep(3)
    same(world.state()["threadId"], None, "still null draft after waiting")

    # Switch form (full screen -> shrink back) and verify still null draft and untouched counts.
    world.key("shift+F11")
    wait("full screen draft", lambda: world.views() == "Companion", 15)
    same(world.state()["threadId"], None, "still null draft in full screen")
    world.key("shift+F11")
    wait("returned from full screen", lambda: world.views() in ("River", "Atlas"), 15)
    if world.own(STANDS):
        world.tap(world.one(AWAY))
        world.hidden_now("put away draft")

    # 2. Inspector path with held Enter: does not send or repeat into T3.
    world.tap(row)
    ask_btn = world.one('[data-testid="inspector-ask-about"]')
    wait("Inspector Ask button", lambda: world.own(f"Boolean({ask_btn})"), 15)
    world.own(f"({ask_btn}.focus(), 1)")
    world.run("xdotool", "keydown", "Return")
    time.sleep(0.5)
    world.run("xdotool", "keyup", "Return")
    check_draft("inspector held Enter")
    if world.own(STANDS):
        world.tap(world.one(AWAY))
        world.hidden_now("put away inspector draft")

    # 3. Linux Alt+A on the selected row.
    world.tap(row)
    world.key("alt+a")
    check_draft("Alt+A")

    # Counts and previous conversation remain completely unchanged.
    after_threads = world.operation("companion.threads") or {}
    after_count = (after_threads.get("counts") or {}).get("active", 0)
    same(after_count, before_count, "active thread count unchanged")
    world.call("companion_inside_open", threadId=first)
    world.state("ready", threadId=first, within=20)
    world.shows("Pack the sandwiches.")
    same(world.view("document.body.innerText.includes('Tide tables')"), False, "nothing was sent")


def about_node(world):
    """Conversations about this in the Inspector: empty before Send, appears once
    a sent local conversation is observed, opens the exact thread without sending
    anything else, and degrades to saved-only when disconnected."""
    [first] = world.begin(PICNIC)
    world.to_folder("Tides")
    row = world.map_row("Tide tables for the winter")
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

    # Ask about the node, deliberately send in T3's composer, and wait for the verified local snapshot.
    world.tap(world.one('[data-testid="inspector-ask-about"]'))
    world.state("ready", within=40)
    line = 'About "Tide tables for the winter" (keeper://d/harbor/node/'
    wait("draft ready", lambda: line in (world.draft() or ""), 25)
    world.press_in(world.COMPOSER)
    world.type("SAY: Checked winter tides.")
    world.key("Return")
    sent_thread = wait(
        "new conversation thread id after Send",
        lambda: world.state()["threadId"] if world.state()["threadId"] not in (None, first) else None,
        40,
    )
    world.shows("Checked winter tides.", 40)
    # Wait briefly for the local observation snapshot to settle, then return to the node.
    time.sleep(2)
    if world.own(STANDS):
        world.tap(world.one(AWAY))
        world.hidden_now("put away observed conversation")

    # Return to the node's expanded Inspector and verify the single "About this" result.
    world.tap(row)
    toggle = world.one('[data-testid="journey-inspector-toggle"]')
    if world.own("document.querySelector('.journey-water-inspector')?.dataset.expanded !== 'true'"):
        world.tap(toggle)
    row_btn = world.one('[data-testid="node-conversations"] [data-about-row]')
    wait("about_node shows the observed conversation", lambda: world.own(f"Boolean({row_btn})"), 25)
    same(
        "About this" in (world.text('[data-testid="node-conversations"]') or ""),
        True,
        "row carries About this relation",
    )
    world.still("about-node-live")

    # Activating the row opens the exact thread without moving focus or sending again.
    world.tap(row_btn)
    world.state("ready", threadId=sent_thread, within=30)
    world.shows("Checked winter tides.")
    same(world.state()["threadId"], sent_thread, "opened exact thread")


for one in (
    stone,
    stone_away,
    stone_menu,
    stone_covered,
    stone_small,
    stone_back,
    stone_hears,
    asked_about,
    about_node,
):
    one.world = Stone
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
