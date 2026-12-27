"""The conversations of another machine (D-124) in the whole keeper, for `inside.py`:
`alder` is the T3 Code of this device, `birch` another one with a home and a port
of its own, each linked to the other for reading. keeper is told of alder alone.
The page and the person's hand are `stone.Stone`'s.
"""
import json
import os
import re
import signal
import subprocess
import time

from inside import World, same, wait
from joint import PICNIC
from stone import STANDS, Stone

ORCHARD = ("Prune the orchard", "SAY: Start with the pear trees.")
# A conversation of one id on both machines, as one that was moved has it.
TWIN = "30000000-0000-4000-8000-0000000000aa"
NEAR = ("Mend the near gate", "SAY: This is the near one.")
FAR = ("Mend the far gate", "SAY: This is the far one.")
OTHERS = "Show conversations of my other machines"
ANSWERED = "The person said"
READING = "document.body.innerText.includes('Connect to interact')"
# T3's own buttons where an agent asks for leave.
ALLOW = (
    "[...document.querySelectorAll('button')].find((e) =>"
    " /^(Allow once|Approve once|Approve|Allow)$/.test(e.innerText.trim()))"
)

# T3's command line gives a new conversation an id of its own choice; its socket
# takes one. The token comes by the environment, never as an argument.
LAUNCH = """
const { ORIGIN, TOKEN, WANTED } = process.env;
const { id, title, text } = JSON.parse(WANTED);
const socket = new WebSocket(`${ORIGIN.replace("http", "ws")}/ws?orchestrationProtocol=2`, {
  headers: { authorization: `Bearer ${TOKEN}` },
});
await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = () => reject(new Error("refused")); });
let last = 0;
const waiting = new Map();
socket.onmessage = ({ data }) => {
  const frame = JSON.parse(data);
  if (frame._tag === "Ping") socket.send('{"_tag":"Pong"}');
  if (frame._tag === "Exit") waiting.get(frame.requestId)?.(frame.exit);
};
const call = (tag, payload) => new Promise((resolve) => {
  last += 1;
  waiting.set(String(last), resolve);
  socket.send(JSON.stringify({ _tag: "Request", id: String(last), tag, payload, headers: [] }));
});
const projects = await (await fetch(`${ORIGIN}/api/orchestration/shell`, {
  headers: { authorization: `Bearer ${TOKEN}`, "x-t3-orchestration-protocol": "2" },
})).json();
const { providers } = (await call("server.getConfig", {})).value;
const provider = providers.find((one) => one.enabled && one.models?.length > 0);
const model = provider.models.find((one) => one.isDefault) ?? provider.models[0];
const exit = await call("orchestration.launchThread", {
  commandId: crypto.randomUUID(), threadId: id, projectId: projects.projects[0].id, title,
  modelSelection: { instanceId: provider.instanceId, model: model.slug },
  runtimeMode: "approval-required", interactionMode: "default", workspaceStrategy: { type: "root" },
  initialMessage: { text, attachments: [] },
});
process.exit(exit._tag === "Success" ? 0 : 1);
"""


class Machine:
    """What a T3 Code has here beside `World`'s: a name of its own, and
    conversations of a given id."""

    called = "alder"

    def serve(self):
        file = self.base / "userdata/settings.json"
        settings = json.loads(file.read_text())
        if settings.get("environmentName") != self.called:
            file.write_text(json.dumps(settings | {"environmentName": self.called}))
        super().serve()

    def conversation(self, title, text, until_done=True):
        def starts():
            # Until T3 has asked its agent which models it has, it knows one alone,
            # `default`; from then on that one is refused.
            for model in ("echo", "default"):
                try:
                    return self.cli(
                        *["thread", "start", ".", text, "--title", title, "--provider", "echo"],
                        *["--model", model, "--json", *(["--wait"] if until_done else [])],
                    )
                except AssertionError:
                    pass
            return None

        return wait(f"the conversation {title!r} begins", starts, 90, 1)["threadId"]

    def conversation_of(self, id, title, text):
        two = ["--scope", "orchestration:read", "--scope", "orchestration:operate"]
        token = self.cli("auth", "session", "issue", *two, "--json")["token"]
        env = self.t3_env | {
            "ORIGIN": self.origin,
            "TOKEN": token,
            "WANTED": json.dumps({"id": id, "title": title, "text": text}),
        }

        def launched():
            node = ["node", "--input-type=module", "-e", LAUNCH]
            return subprocess.run(node, env=env, capture_output=True, timeout=60).returncode == 0

        wait(f"the conversation {title!r} of a given id", launched, 60, 1)
        return id


class Far(Machine, World):
    """The other machine: a server and nothing else, ended with the world it is of."""

    called = "birch"

    def __init__(self, world):
        self.t3, self.running, self.shots = world.t3, world.running, world.shots
        self.name = f"{world.name}-far"
        self.home = world.home / "far"
        self.home.mkdir(mode=0o700)
        self.env = world.env | {"HOME": str(self.home)}
        for name in ("config", "data", "cache", "state"):
            (self.home / name).mkdir(mode=0o700)
            self.env[f"XDG_{name.upper()}_HOME"] = str(self.home / name)

    def stop(self):
        os.killpg(self.t3_process.pid, signal.SIGKILL)
        self.t3_process.wait(10)


class Linked(Machine, Stone):
    """A keeper beside alder, which is linked to birch."""

    def begin(self, near, far, access="read-only", twins=False):
        """Both servers with their conversations, linked; keeper connected, and the
        other machines' list switched on by the person's hand."""
        self.display()
        self.server()
        self.far = Far(self)
        self.far.server()
        for one, other in ((self, self.far), (self.far, self)):
            code = other.cli("auth", "pairing", "create", "--json")["credential"]
            one.cli("environment", "link", other.origin, "--pairing-code", code, "--access", access)
        ids = [self.conversation(*one) for one in near], [self.far.conversation(*one) for one in far]
        if twins:
            self.conversation_of(TWIN, *NEAR)
            self.far.conversation_of(TWIN, *FAR)
        self.settle_in()
        self.keeper()
        self.join()
        self.still("settings")
        self.tap(
            "[...document.querySelectorAll('[role=switch]')].find((e) =>"
            f" e.labels?.[0]?.textContent === {json.dumps(OTHERS)})"
        )
        wait("the switch is on", lambda: self.own(
            "[...document.querySelectorAll('[role=switch]')].some((e) => e.getAttribute('aria-checked') === 'true'"
            f" && e.labels?.[0]?.textContent === {json.dumps(OTHERS)})"), 30)
        return ids

    def row_of(self, thread, machine):
        """The list's line of this conversation on this machine, by its key."""
        return self.one(f'[data-slot=agents-sidebar] [data-item="thread:{machine.environment()}/{thread}"]')

    def listed(self, thread, machine, within=60):
        """The row is in the list, whose projects are opened by hand as they come;
        from a list of some alone the person goes back to the whole."""
        inside = "document.querySelector('[data-slot=agents-sidebar] %s')"
        folded, back = inside % "[data-lines] [aria-expanded=false]", inside % "[data-item=back]"

        def there():
            if self.own(f"Boolean({self.row_of(thread, machine)})"):
                return True
            for one in (back, folded):
                if self.own(f"Boolean({one})"):
                    self.tap(one)
                    break
            return False

        wait(f"the row at {machine.called}", there, within)

    def tap_row(self, thread, machine, within=60):
        self.listed(thread, machine, within)
        self.tap(self.row_of(thread, machine))

    def to_list(self):
        self.go("Companion")
        self.state("ready", within=40)
        wait("T3 is signed in", lambda: self.view("location.pathname") not in (None, "/pair", "/"), 20)

    def opens(self, thread, machine, says, place="inside", press=None):
        """A press on that row opens that very conversation; how long it took."""
        began = time.monotonic()
        (press or (lambda: self.tap_row(thread, machine)))()
        self.state("ready", threadId=thread, environmentId=machine.environment(), place=place, within=30)
        self.shows(says, 30)
        took = time.monotonic() - began
        print(f"  {says!r} {place} {took:.1f} s after the press, at {self.path(machine)}")
        return took

    def only_to_read(self):
        """T3 shows it for reading, and says what it needs for more."""
        wait("T3 says that it is for reading", lambda: self.view(READING), 15)
        said = [one for one in self.words().splitlines() if "birch" in one]
        print(f"  for reading alone; T3 says: {said}")

    def path(self, machine):
        """Where T3's page stands, without the ids."""
        path = self.view("location.pathname") or ""
        names = {self.environment(): "<alder>", self.far.environment(): "<birch>"}
        for real, name in names.items():
            path = path.replace(real, name)
        return re.sub(r"[0-9a-f]{8}-[0-9a-f-]{27}", "<id>", path)

    def words(self):
        return self.view("document.body.innerText") or ""


def linked(world):
    """Another machine's conversation opens in keeper's window by a press on its
    row, and on the map's stone. Over a link for reading T3's page reads it by
    itself, and asks the person for a code of that machine to do more. Of two of
    one id each row opens its own."""
    _, (orchard,) = world.begin([PICNIC], [ORCHARD], twins=True)
    far = world.far
    world.to_list()
    world.listed(orchard, far)
    world.still("list")
    world.opens(orchard, far, "Start with the pear trees.")
    world.shown_now("the conversation")
    world.only_to_read()
    world.still("opened")

    # Of two of one id each its own, there and back, twice.
    for machine in (world, far):
        world.listed(TWIN, machine)
    for turn in range(2):
        world.opens(TWIN, far, "This is the far one.")
        assert "This is the near one." not in world.words(), "it is the far one alone"
        if turn == 0:
            world.still("far-twin")
        world.opens(TWIN, world, "This is the near one.")
        assert "This is the far one." not in world.words(), "it is the near one alone"
    world.still("near-twin")

    # From the map, on its stone.
    world.place_on_map("Companion")
    world.still("map")
    world.opens(orchard, far, "Start with the pear trees.",
                press=lambda: world.twice(world.map_row("Prune the orchard")))
    world.on_the_stone("from its row on the map")
    world.still("stone")

    # One that waits for the person cannot be answered there either.
    waits = far.conversation("Tidy the shed", "ASK: 1", until_done=False)
    world.go("Companion")
    world.opens(waits, far, "ls the-garden")
    world.only_to_read()
    same(world.view(f"Boolean({ALLOW})"), False, "T3 offers no answer")
    world.still("waits")


def linked_more(world):
    """Over a link that lets this machine work on the other, T3's page connects by
    itself, and the person may write there."""
    _, (orchard,) = world.begin([PICNIC], [ORCHARD], "full-access")
    world.to_list()
    world.opens(orchard, world.far, "Start with the pear trees.")
    wait("T3 connects by itself", lambda: "Ask anything" in world.words(), 20)
    assert not world.view(READING), "nothing is asked of the person"
    world.still("opened")


def linked_apart(world):
    """Where conversations open in the separate window, another machine's does."""
    (picnic,), (orchard,) = world.begin([PICNIC], [ORCHARD], twins=True)
    far = world.far
    world.to_list()
    world.opens(picnic, world, "Pack the sandwiches.")
    world.tap(world.named("Separate window"))
    world.state("ready", place="window")
    wait("the window", lambda: world.windows("Companion"))
    front = lambda: world.run("xdotool", "windowactivate", "--sync", world.windows("keeper")[-1])

    def pressed(thread, machine):
        def press():
            front()
            world.tap_row(thread, machine, 90)

        return press

    for thread, machine, says in (
        (orchard, far, "Start with the pear trees."),
        (TWIN, world, "This is the near one."),
        (TWIN, far, "This is the far one."),
        (picnic, world, "Pack the sandwiches."),
        (orchard, far, "Start with the pear trees."),
    ):
        world.opens(thread, machine, says, "window", pressed(thread, machine))
    same(len(world.windows("Companion")), 1, "one window")
    world.run("xdotool", "windowactivate", "--sync", world.windows("Companion")[-1])
    world.still("window")


def linked_gone(world):
    """The other machine's server is gone: a press on its row says so in plain
    words, whether the list knows it yet or not; this device's conversations go
    on opening, and the other's do once it is back."""
    (picnic,), (orchard,) = world.begin([PICNIC], [ORCHARD])
    far = world.far
    world.to_list()
    world.opens(orchard, far, "Start with the pear trees.")
    world.opens(picnic, world, "Pack the sandwiches.")
    far.stop()

    def refused(name):
        world.tap_row(orchard, far)
        said = wait("keeper says that it does not answer", lambda: re.search(
            r"[^\n]*did not answer[^\n]*", world.own("document.body.innerText") or ""), 30)
        print(f"  {name}: {said.group(0)!r}")
        world.still(name)
        same(world.state()["threadId"], picnic, "what was open stays")

    refused("pressed")
    world.opens(picnic, world, "Pack the sandwiches.")
    at = wait("the list says it", lambda: re.search(
        r"birch does not answer\. Its list is from [^\n]+", world.text("[data-slot=agents-sidebar]") or ""), 90)
    print(f"  the list: {at.group(0)!r}")
    refused("pressed-again")
    garden = world.conversation("Water the garden", "SAY: The tomatoes first.")
    world.opens(garden, world, "The tomatoes first.")

    far.serve()
    wait("birch answers again", lambda: "birch does not answer" not in world.text("[data-slot=agents-sidebar]"), 120)
    world.opens(orchard, far, "Start with the pear trees.")
    world.still("back")


def linked_asks(world):
    """An agent on the other machine waits for the person. No key held while its
    row is pressed answers it, in the list or on the map; a press in T3 does. The
    link lets this machine work there: over one for reading nobody could answer."""
    (picnic,), _ = world.begin([PICNIC], [], "full-access")
    far = world.far
    waits = far.conversation("Tidy the shed", "ASK: 1", until_done=False)
    asks = far.conversation("Paint the fence", "QUESTION: 1", until_done=False)
    world.to_list()
    needs = lambda: world.own(
        "document.querySelector('[data-item=needs]')?.innerText.replace(/\\D/g, '')")
    wait("both need the person", lambda: needs() == "2", 60)
    world.still("needs")

    def nobody_answered(how):
        time.sleep(1)
        for said, what in ((world.words(), "T3's page"), (far_says(far, waits), "birch"), (far_says(far, asks), "birch")):
            assert ANSWERED not in said, f"{how}: {what} was told an answer"

    def held(key, how, press, thread, says):
        """`key` goes down before the press and up once the conversation is there."""
        world.run("xdotool", "keydown", key)
        try:
            press()
            world.state("ready", threadId=thread, environmentId=far.environment(), within=30)
            world.shows(says, 30)
            time.sleep(1.5)
        finally:
            world.run("xdotool", "keyup", key)
        nobody_answered(f"{key} held, {how}")
        print(f"  {key} held {how}: nothing was answered, the keyboard in T3: {world.in_view()}")

    allow = lambda: world.view(f"Boolean({ALLOW})")
    for key in ("Return", "space", "1", "y", "a"):
        for thread, says in ((waits, "ls the-garden"), (asks, "Which colour for the north side?")):
            world.opens(picnic, world, "Pack the sandwiches.")
            world.listed(thread, far)
            # The list has the keyboard, as where a person comes from there.
            world.key("F6")
            wait("the keyboard is keeper's", lambda: world.own("document.hasFocus()"))
            held(key, "in the list", lambda thread=thread: world.tap(world.row_of(thread, far)), thread, says)
    world.state("ready", threadId=asks)

    # By the keyboard alone, from the map: Enter opens it, and is held.
    world.key("F6")
    world.place_on_map("Companion")
    x, y, _, height = world.box(world.map_row("Tidy the shed"))
    world.press(x + 60, y + height / 2)
    held("Return", "on the map", lambda: None, waits, "ls the-garden")
    wait("it stands on the stone", lambda: world.own(STANDS), 15)
    wait("T3 asks", allow, 15)
    world.still("asks")
    print(f"  T3's buttons: {world.view('[...document.querySelectorAll(String.fromCharCode(98,117,116,116,111,110))].map((e) => e.innerText.trim()).filter(Boolean)')}")

    # The person answers in T3, by a press.
    world.press_in(ALLOW)
    world.shows("The person said: allow.", 20)
    wait("birch was told", lambda: "The person said: allow." in far_says(far, waits), 20)
    world.still("answered")


def far_says(machine, thread):
    """What the conversation holds on its own server, asked there."""
    two = ["--scope", "orchestration:read"]
    token = getattr(machine, "reading", None) or machine.cli("auth", "session", "issue", *two, "--json")["token"]
    machine.reading = token
    from urllib.request import Request, urlopen

    asked = Request(
        f"{machine.origin}/api/orchestration/threads/{thread}/transcript",
        headers={"authorization": f"Bearer {token}", "x-t3-orchestration-protocol": "2"},
    )
    with urlopen(asked, timeout=20) as answer:
        return answer.read().decode()


SCENARIOS = [linked, linked_more, linked_apart, linked_gone, linked_asks]
for one in SCENARIOS:
    one.world = Linked
