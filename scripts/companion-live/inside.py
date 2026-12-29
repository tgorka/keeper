#!/usr/bin/env python3
"""The scenarios of scripts/companion-inside-live.sh, which says what they are.

Without `--child` it starts each scenario in a process of its own and says how
they ended; with it, it is one of them. Standard library only.
"""
import argparse
import concurrent.futures
import ctypes
import json
import os
import pathlib
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
# `joint.py` beside it leaves nothing behind in the repository.
sys.dont_write_bytecode = True
KEEPER = "tauri://localhost"
LABEL = "keeper window"
# What a scenario has of the environment it is started in: where programs, GTK's
# descriptions and the engine's codecs are, where that is no fixed place (Nix).
PASSED = ("PATH", "GI_TYPELIB_PATH", "GSETTINGS_SCHEMA_DIR", "GST_PLUGIN_SYSTEM_PATH_1_0")
# Where keeper's page has the view in these scenarios.
SLOT = {"x": 260, "y": 40, "width": 1100, "height": 800}
# What tells a scenario to end; and prctl's word for "when my parent has ended".
ENDS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)
PR_SET_PDEATHSIG = 1


def free_port():
    while True:
        with socket.socket() as one:
            one.bind(("127.0.0.1", 0))
            port = one.getsockname()[1]
        if port != 3773:
            return port


def free_screens():
    """Numbers of X11 screens nobody has, from 90 up.

    Xvfb is never left to choose: under a Wayland desktop whose Xwayland has no
    abstract socket it takes :0 and puts its own socket in the place of the
    desktop's, and the person's X11 programs go to a screen nobody sees.
    """
    for number in range(90, 1000):
        taken = (f"/tmp/.X{number}-lock", f"/tmp/.X11-unix/X{number}")
        if not any(os.path.lexists(one) for one in taken):
            yield number


def wait(what, done, within=12, every=0.1):
    until = time.monotonic() + within
    while True:
        value = done()
        if value:
            return value
        if time.monotonic() > until:
            raise AssertionError(f"{what}: not within {within} s (last: {value!r})")
        time.sleep(every)


def same(said, expected, what):
    assert said == expected, f"{what}: {said!r}, not {expected!r}"


def stat(pid):
    """The name, state and parent of a process; None when there is none."""
    try:
        head, after = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)
    except OSError:
        return None
    after = after.split()
    return head.split("(", 1)[1], after[0], int(after[1])


def children(parent, name="WebKit"):
    found = {}
    for entry in os.listdir("/proc"):
        said = stat(entry) if entry.isdigit() else None
        if said and said[0].startswith(name) and said[1] != "Z" and said[2] == parent:
            found[int(entry)] = said[0]
    return found


def group_lives(process):
    """Whether anything of a process's group is there still."""
    process.poll()
    try:
        os.killpg(process.pid, 0)
    except ProcessLookupError:
        return False
    return True


def begun_by(pid, ancestor):
    """Whether a process is this one, or one it began, or one that one began."""
    while pid > 1:
        if pid == ancestor:
            return True
        said = stat(pid)
        pid = said[2] if said else 0
    return False


class World:
    """A keeper, a T3 server, a display and a home, all of one scenario's own."""

    screen = 1400, 900
    scale = 1
    # The keys the person gave T3, beside its own.
    bindings = None
    # Under X; `wayland.py` puts another screen here.
    wayland = False

    def __init__(self, options):
        self.keeper_program, self.t3 = options.keeper, options.server
        self.seed = options.seed
        self.shots = pathlib.Path(options.shots)
        self.name = options.child
        # Not in /tmp: keeper trusts no server whose folders others may write.
        cache = pathlib.Path(os.environ["LIVE_CACHE"])
        self.home = pathlib.Path(tempfile.mkdtemp(prefix=f"inside-{self.name}-", dir=cache))
        self.running = []
        self.seen = []

    def start(self, arguments, env=None, **more):
        process = subprocess.Popen(
            [str(one) for one in arguments],
            env=env or self.env,
            stdin=more.pop("stdin", subprocess.DEVNULL),
            stdout=more.pop("stdout", subprocess.DEVNULL),
            stderr=more.pop("stderr", subprocess.DEVNULL),
            start_new_session=True,
            **more,
        )
        self.running.append(process)
        return process

    def end(self):
        for process in reversed(self.running):
            # With all it began, which may take longer to go than itself.
            for how in (signal.SIGTERM, signal.SIGKILL):
                try:
                    os.killpg(process.pid, how)
                except ProcessLookupError:
                    break
                until = time.monotonic() + 5
                while time.monotonic() < until and group_lives(process):
                    time.sleep(0.05)
        shutil.rmtree(self.home, ignore_errors=True)

    # ------------------------------------------------------------ the desktop

    def display(self):
        env = self.env = {"HOME": str(self.home)}
        env |= {name: os.environ[name] for name in PASSED if name in os.environ}
        boxed = subprocess.run(["bwrap", "--unshare-all", "--ro-bind", "/", "/", "true"], capture_output=True)
        if boxed.returncode != 0:
            (self.home / "tools").mkdir()
            (self.home / "tools/bwrap").symlink_to(HERE / "unboxed.py")
            env["PATH"] = f"{self.home}/tools:{env['PATH']}"
        runtime = self.home / "run"
        runtime.mkdir(mode=0o700)
        for name in ("config", "data", "cache", "state"):
            (self.home / name).mkdir(mode=0o700)
            env[f"XDG_{name.upper()}_HOME"] = str(self.home / name)
        env |= {
            "LANG": "C.UTF-8",
            "USER": "user",
            "SHELL": "/bin/sh",
            "NO_AT_BRIDGE": "1",
            "XDG_RUNTIME_DIR": str(runtime),
            # No service of the person's desktop, and no network but this
            # machine's own.
            "DBUS_SESSION_BUS_ADDRESS": f"unix:path={runtime}/none",
            "http_proxy": "http://127.0.0.1:9",
            "https_proxy": "http://127.0.0.1:9",
            "no_proxy": "127.0.0.1,localhost",
        }
        self.compositor()

    def compositor(self):
        """The screen, and what puts windows on it."""
        size = ["-screen", "0", "{}x{}x24".format(*self.screen), "-nolisten", "tcp", "-dpi", "96"]
        for number in free_screens():
            read, write = os.pipe()
            os.set_inheritable(write, True)
            screen = ["Xvfb", f":{number}", *size, "-displayfd", str(write)]
            process = self.start(screen, pass_fds=[write])
            os.close(write)
            # It says its number once it listens, and nothing when another
            # scenario was quicker. The whole line: it ends when nobody takes it.
            with os.fdopen(read) as line:
                said = line.readline().strip()
            if said == str(number):
                break
            process.wait()
            self.running.remove(process)
        else:
            raise AssertionError("no free X11 screen from :90 up")
        self.env |= {"DISPLAY": f":{said}", "GDK_BACKEND": "x11"}
        # No title bars, as under a tiling compositor: a window's page begins at
        # its corner.
        rules = self.home / "openbox.xml"
        rules.write_text(
            '<openbox_config xmlns="http://openbox.org/3.4/rc">'
            "<theme><keepBorder>no</keepBorder></theme>"
            '<keyboard><keybind key="W-q"><action name="Close"/></keybind>'
            '<keybind key="W-u"><action name="Unmaximize"/></keybind></keyboard>'
            "<applications>"
            '<application class="*"><decor>no</decor></application>'
            "</applications></openbox_config>"
        )
        self.start(["openbox", "--config-file", rules])
        time.sleep(0.5)

    def drawn_with(self):
        """Without a graphics card here: nothing to ask."""

    def run(self, *arguments, check=True):
        done = subprocess.run(
            [str(one) for one in arguments], env=self.env, capture_output=True, text=True, timeout=60
        )
        assert not check or done.returncode == 0, f"{arguments[0]}: {done.stderr[-300:]}"
        return done.stdout.strip()

    def windows(self, title):
        found = self.run("xdotool", "search", "--onlyvisible", "--name", f"^{title}$", check=False)
        return found.split()

    def close(self, title):
        """Close a window as its close button does."""
        self.run("xdotool", "windowactivate", "--sync", self.windows(title)[-1])
        self.run("xdotool", "key", "super+q")

    def shot(self, name):
        file = self.shots / f"inside-{self.name}-{name}.png"
        self.run("import", "-window", "root", file)
        return file

    def pixel(self, x, y):
        said = self.run(
            "import", "-window", "root", "-crop", f"1x1+{x}+{y}", "-depth", "8", "txt:-"
        )
        return re.search(r"#([0-9A-F]{6})", said).group(1).lower()

    def corner(self, title="keeper"):
        found = wait(f"the window {title}", lambda: self.windows(title))
        said = self.run("xdotool", "getwindowgeometry", "--shell", found[-1])
        said = dict(line.split("=") for line in said.splitlines())
        return int(said["X"]), int(said["Y"])

    def press(self, x, y, button=1, title="keeper"):
        """Press at a point of the window's page."""
        left, top = self.corner(title)
        self.run("xdotool", "mousemove", "--sync", left + round(x), top + round(y))
        time.sleep(0.15)
        self.run("xdotool", "click", button)
        time.sleep(0.2)

    def key(self, *keys):
        # By the key itself: asked for F6 by name, xdotool holds Alt with it.
        codes = {"F6": "72", "F11": "95"}
        for one in keys:
            held, _, last = one.rpartition("+")
            one = "+".join(filter(None, [held, codes.get(last, last)]))
            self.run("xdotool", "key", "--clearmodifiers", one)
            time.sleep(0.12)

    def type(self, text):
        self.run("xdotool", "type", "--delay", "15", text)

    # -------------------------------------------------------------- the server

    def server(self):
        self.base, self.work = self.home / "t3", self.home / "work"
        (self.base / "userdata").mkdir(parents=True, mode=0o700)
        self.base.chmod(0o700)
        self.work.mkdir(mode=0o700)
        agent = self.home / "agent.mjs"
        shutil.copy(HERE / "agent.mjs", agent)
        agent.chmod(0o700)
        drivers = "codex claudeAgent cursor fx opencode antigravity kiro pi muse".split()
        instances = {one: {"driver": one, "enabled": False} for one in drivers}
        config = {"source": "local", "commandPath": str(agent), "commandArgs": []}
        instances["echo"] = {
            "driver": "acpRegistry",
            "displayName": "Echo",
            "enabled": True,
            "config": config,
        }
        # An agent asks before it acts: its asking is one of the things to see.
        settings = {"providerInstances": instances, "defaultRuntimeMode": "approval-required"}
        (self.base / "userdata/settings.json").write_text(json.dumps(settings))
        if self.bindings:
            (self.base / "userdata/keybindings.json").write_text(json.dumps(self.bindings))
        self.port = free_port()
        self.origin = f"http://127.0.0.1:{self.port}"
        self.t3_env = {
            key: value
            for key, value in self.env.items()
            if key not in ("DISPLAY", "WAYLAND_DISPLAY", "SWAYSOCK", "GDK_BACKEND")
        } | {
            "T3CODE_LAN": "false",
            "T3CODE_TELEMETRY_ENABLED": "false",
            "T3CODE_NO_BROWSER": "true",
        }
        self.serve()
        self.cli("project", "add", ".", "--title", "Riverside")

    def serve(self):
        at = ["--host", "127.0.0.1", "--port", self.port, "--base-dir", self.base]
        # T3 Code may be behind a wrapper of its own, which ends with the thread
        # that started it: that is the shell's, not one of this program's.
        behind = ["sh", "-c", '"$@" & wait $!', "sh"]
        self.t3_process = self.start(
            [*behind, self.t3, "serve", "--no-browser", *at, self.work], env=self.t3_env, cwd=self.work
        )
        runtime = self.base / "userdata/server-runtime.json"

        def answers():
            # Not what one that was killed left behind.
            try:
                lives = begun_by(json.loads(runtime.read_text())["pid"], self.t3_process.pid)
            except (OSError, ValueError, KeyError):
                return False
            with socket.socket() as one:
                return lives and one.connect_ex(("127.0.0.1", self.port)) == 0

        wait("the server answers", answers, 90)

    def cli(self, *arguments):
        done = subprocess.run(
            [str(one) for one in [self.t3, *arguments, "--base-dir", self.base]],
            env=self.t3_env,
            cwd=self.work,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=120,
        )
        # What it prints may hold a code: it is in no message.
        assert done.returncode == 0, f"t3 {' '.join(arguments[:2])}"
        try:
            return json.loads(done.stdout)
        except ValueError:
            return None

    def conversation(self, title, text, until_done=True):
        def starts():
            # A server that has just begun does not know its agent yet. Until it has asked
            # it which models it has, it knows one alone, `default`; from then on that one
            # is refused.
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

    def environment(self):
        return (self.base / "userdata/environment-id").read_text().strip()

    # ------------------------------------------------------------------ keeper

    def keeper(self):
        self.inspector = f"127.0.0.1:{free_port()}"
        env = self.env | {
            "WEBKIT_INSPECTOR_HTTP_SERVER": self.inspector,
            "KEEPER_COMPANION_HOME": str(self.base),
            "KEEPER_COMPANION_CLI": str(self.t3),
            # A debug build keeps its credentials in this file: there is no
            # secret service here.
            "KEEPER_TEST_SECRETS": str(self.home / "secrets.json"),
            # And has WebKit's own stand-in for a microphone.
            "KEEPER_TEST_MICROPHONE": "1",
            "RUST_LOG": "info,keeper_companion_host=debug",
            "RUST_BACKTRACE": "1",
        }
        secrets = self.home / "secrets.json"
        if not secrets.exists():
            secrets.write_text("{}")
            secrets.chmod(0o600)
        self.log = self.shots / f"inside-{self.name}.log"
        with self.log.open("wb") as log:
            self.app = self.start([self.keeper_program], env=env, stdout=log, stderr=log)
        wait("keeper's page", lambda: self.own("Boolean(window.__TAURI_INTERNALS__)"), 60)
        self.own_engine = children(self.app.pid)
        self.drawn_with()
        # Its window is at the display's corner, so that a place of its page is
        # one of the display.
        window = wait("keeper's window", lambda: self.windows("keeper"))[-1]
        self.run("xdotool", "windowactivate", "--sync", window)
        self.own(
            """(() => {
              window.heard = [];
              const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
              const hear = (event) => invoke("plugin:event|listen", { event,
                target: { kind: "Any" }, handler: transformCallback((one) =>
                  window.heard.push([event, one.payload])) });
              return Promise.all([hear("companion://inside"), hear("companion://inside-leave")])
                .then(() => 1);
            })()"""
        )
        self.dress()

    def dress(self):
        """A mark of keeper's own page, beside the view and under it."""
        self.own(
            """(() => {
              const mark = document.createElement("div");
              mark.id = "mark";
              mark.style = "position:fixed;inset:0;z-index:2147483647;background:#204060";
              document.body.append(mark);
              return 1;
            })()"""
        )

    def asked(self, origin, expression):
        page = [sys.executable, HERE / "page.py", self.inspector, origin, expression]
        done = subprocess.run(
            [str(one) for one in page], capture_output=True, text=True, timeout=60
        )
        return json.loads(done.stdout) if done.returncode == 0 and done.stdout.strip() else None

    def own(self, expression):
        """The value of `expression` in keeper's own page."""
        return self.asked(KEEPER, expression)

    def view(self, expression):
        """The value of `expression` in T3 Code's page."""
        return self.asked(self.origin, expression)

    def call(self, command, **arguments):
        said = self.own(
            f"window.__TAURI_INTERNALS__.invoke({json.dumps(command)}, {json.dumps(arguments)})"
            ".then((value) => ({ value: value ?? null }), (error) => ({ error }))"
        )
        assert said is not None, f"{command}: keeper's page did not answer"
        assert "error" not in said, f"{command}: {said['error']}"
        return said["value"]

    def operation(self, operation):
        return self.call("core_call", operation=operation, input={})

    def connect(self):
        self.call("wire_settings_set", change={"companion": True})
        self.operation("companion.connect")

    def place(self, shown=True, **other):
        self.call("companion_inside_place", **(SLOT | other), shown=shown)

    def state(self, expected=None, within=60, **more):
        if expected is None:
            return self.call("companion_inside_state")

        def is_so():
            said = self.call("companion_inside_state")
            self.seen.append(said["state"])
            wanted = {"state": expected} | more
            return said if all(said[key] == value for key, value in wanted.items()) else None

        return wait(f"the view is {expected} {more or ''}", is_so, within)

    def shows(self, text, within=30):
        wait(
            f"the view shows {text!r}",
            lambda: self.view(f"document.body.innerText.includes({json.dumps(text)})"),
            within,
        )

    def ready(self):
        """Everything up, keeper connected, a conversation in the view."""
        self.display()
        self.server()
        first = self.conversation("Plan the picnic", "SAY: Pack the sandwiches.")
        self.keeper()
        self.connect()
        self.place()
        same(self.call("companion_inside_open", threadId=first), True, "it opened")
        self.state("ready", threadId=first, environmentId=self.environment(), place="inside")
        self.shows("Pack the sandwiches.")
        return first

    COMPOSER = "document.querySelector('[contenteditable=true]')"

    def middle(self, element):
        return wait(
            f"{element} is there",
            lambda: self.view(
                f"(() => {{ const r = ({element}).getBoundingClientRect(); "
                "return [r.x + r.width / 2, r.y + r.height / 2]; })()"
            ),
        )

    def press_in(self, element, button=1):
        x, y = self.middle(element)
        self.press(SLOT["x"] + x, SLOT["y"] + y, button)

    def draft(self):
        return (self.view(f"{self.COMPOSER}?.innerText ?? null") or "").strip()

    def write(self, text):
        self.press_in(self.COMPOSER)
        self.type(text)
        wait("the text is there", lambda: text in self.draft())

    def serving(self):
        """What serves the view: the engine's processes keeper's own page has not."""
        return {pid: name for pid, name in children(self.app.pid).items() if pid not in self.own_engine}


# ----------------------------------------------------------------- scenarios


FETCH = """fetch("{at}", {{ method: "POST", headers: {{ "Tauri-Channel-Id": "1" }}, body: "{{}}" }})
  .then((a) => "answered " + a.status, () => "refused")"""


def signed_in(world):
    """Signed in and drawn where keeper's page says; nothing of keeper's
    answers it; keys, focus, hiding."""
    first = world.ready()
    same(world.call("capabilities")["companionInside"], True, "the capability")
    same(world.view("[location.hash, location.search]"), ["", ""], "no code stays in the address")
    said = json.dumps(world.own("window.heard"))
    for secret in (str(world.port), "127.0.0.1", "token", "http", "Plan the picnic"):
        assert secret not in said, f"keeper's page was told {secret}"

    # Nothing of keeper's answers T3's page; keeper's own page is answered.
    for at in ("ipc://localhost/companion_inside_state", "ipc://localhost/plugin%3A__TAURI_CHANNEL__%7Cfetch"):
        same(world.view(FETCH.format(at=at)), "refused", at)
    assert world.own(FETCH.format(at="ipc://localhost/companion_inside_state")).startswith("answered")
    names = "Object.keys(window).filter((k) => /tauri|desktopBridge/i.test(k))"
    same(world.view(names), [], "nothing of keeper's or Electron's is there")
    same(world.view("Object.keys(window.webkit?.messageHandlers ?? {})"), [], "nobody listens")
    same(world.view("typeof MediaDevices.prototype.getDisplayMedia"), "undefined", "no screen")

    # It is drawn as soon as it is ready, and not only once it changes.
    print(f"  drawn {drawn(world):.1f} s after it was ready")
    # Both paint, each its own place, and go on painting.
    paints(world)
    world.shot("ready")

    # The focus did not enter by itself, and enters when it is asked to.
    same(world.view("document.hasFocus()"), False, "the focus stayed with keeper")
    world.view("(window.focus(), document.querySelector('[contenteditable=true]')?.focus(), 1)")
    time.sleep(0.4)
    same(world.own("document.hasFocus()"), True, "the page cannot take it")
    world.call("companion_inside_focus")
    wait("the focus is in the view", lambda: world.view("document.hasFocus()"))
    for keys, left in (
        ("F6", {"back": False, "shrink": False}),
        ("shift+F6", {"back": True, "shrink": False}),
        ("shift+F11", {"back": False, "shrink": True}),
    ):
        world.call("companion_inside_focus")
        wait("the focus is in the view", lambda: world.view("document.hasFocus()"))
        world.own("(window.heard.length = 0, 1)")
        world.view("(window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true), 1)")
        world.key(keys)
        wait(f"{keys} leaves", lambda: world.own("document.hasFocus()"))
        same(world.own("window.heard"), [["companion://inside-leave", left]], keys)
        heard = [one for one in world.view("window.keys") if one != "Shift"]
        same(heard, [], f"the page does not hear {keys}")

    # Every other key is the page's: keeper hears none.
    world.own("(window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true), 1)")
    world.write("Bring the blanket")
    world.key("alt+1", "ctrl+k", "Escape")
    same(world.own("window.keys"), [], "keeper hears no key of the view's")
    world.key("F11")
    full = lambda: world.own("[innerWidth, innerHeight]")
    wait("full screen", lambda: full() == [1400, 900])
    world.key("F11")
    time.sleep(0.5)

    # Hidden and shown: the same page, the same draft, nothing loaded again.
    world.view("(window.kept = 1)")
    asked = len(world.view("performance.getEntriesByType('navigation')"))
    world.call("companion_inside_focus")
    wait("the focus is in the view", lambda: world.view("document.hasFocus()"))
    world.place(shown=False)
    wait("keeper has the focus", lambda: world.own("document.hasFocus()"))
    same(world.pixel(700, 400), "204060", "keeper's own page is there")
    world.place()
    wait("it is drawn", lambda: world.pixel(700, 400) != "204060")
    same(world.view("window.kept"), 1, "the same page")
    same(len(world.view("performance.getEntriesByType('navigation')")), asked, "nothing is loaded")
    assert "Bring the blanket" in world.draft(), "the draft is there"
    # Opened again as it was: nothing is loaded either.
    world.call("companion_inside_open")
    world.call("companion_inside_open", threadId=first)
    world.state("ready", threadId=first)
    same(world.view("window.kept"), 1, "still the same page")


def drawn(world):
    """How long until the conversation is on the screen; it is in the page."""
    began = time.monotonic()

    def colours():
        part = ["-crop", f"700x120+{SLOT['x'] + 40}+{SLOT['y'] + 50}", "+repage"]
        file = world.home / "part.png"
        world.run("import", "-window", "root", *part, file)
        return int(world.run("convert", file, "-unique-colors", "-format", "%w", "info:"))

    wait("the conversation is drawn", lambda: colours() > 20, 3, 0.05)
    return time.monotonic() - began


def paints(world, title="keeper", at=(SLOT["x"], SLOT["y"])):
    """T3's page and keeper's are drawn, and drawn again when they change."""
    left, top = world.corner(title)
    for colour in ("aa3322", "22aa33"):
        world.view(
            "(() => { const m = document.getElementById('mark') ?? document.body.appendChild("
            "Object.assign(document.createElement('div'), { id: 'mark' })); m.style = "
            f"'position:fixed;right:8px;bottom:8px;width:24px;height:24px;z-index:99999;background:#{colour}';"
            "return 1; })()"
        )
        size = world.view("[innerWidth, innerHeight]")
        x, y = left + at[0] + size[0] - 20, top + at[1] + size[1] - 20
        wait(f"the view paints {colour}", lambda: world.pixel(x, y) == colour, 10)
    if title == "keeper":
        same(size, [SLOT["width"], SLOT["height"]], "the view's size")
    for colour in ("205060", "204060"):
        world.own(f"(document.getElementById('mark').style.background = '#{colour}', 1)")
        # Beside the view, and beside its own window.
        wait(f"keeper paints {colour}", lambda: world.pixel(1390, 890) == colour, 10)


def pictures(world):
    return world.view(
        "[...document.querySelectorAll('img')].filter((i) => /^(blob|data):/.test(i.src)"
        " && i.naturalWidth > 0).map((i) => i.naturalWidth)"
    )


def picture(world, name="river.png", size=48):
    file = world.home / name
    world.run("convert", "-size", f"{size}x{size}", "xc:#3366cc", file)
    return file


def copied(world, picture=None, text=None):
    """Hold a picture on the clipboard, as a screenshot tool does, or a text."""
    kind = "image/png" if picture else "UTF8_STRING"
    file = picture or world.home / "copied.txt"
    if text:
        file.write_text(text)
    world.start(["xclip", "-quiet", "-selection", "clipboard", "-t", kind, "-i", file])
    offers = ["xclip", "-selection", "clipboard", "-o", "-t", "TARGETS"]
    wait("the clipboard", lambda: kind in world.run(*offers, check=False).split())


def draggable(world, file):
    offer = world.start([sys.executable, HERE / "offer.py", file], stdout=subprocess.PIPE)
    assert offer.stdout.readline().strip() == b"ready", "the file's window did not come"
    return offer


def went_along(world, conversation, text):
    """Another page is there, at the same conversation, with what nobody sent."""
    wait("another page", lambda: world.view("[document.readyState, typeof window.kept]") == ["complete", "undefined"], 15)
    wait("the text went along", lambda: text in (world.draft() or ""), 15)
    wait("the picture went along", lambda: pictures(world), 15)
    world.state("ready", threadId=conversation)


def moved(world):
    """The view goes into a window of its own and back: the text, the picture and
    the conversation go along. It is loaded anew each time, since what the
    graphics card drew for one window is not there for another."""
    first = world.ready()
    world.view("(window.kept = 1)")
    world.write("Bring the blanket")
    copied(world, picture=picture(world))
    world.key("ctrl+v")
    wait("the picture is attached", lambda: pictures(world))

    same(world.call("companion_inside_detach"), True, "it has a window of its own")
    world.state("ready", place="window")
    wait("the window", lambda: world.windows("Companion"))
    wait("the view fills it", lambda: world.view("innerWidth") == 1200)
    went_along(world, first, "Bring the blanket")
    paints(world, "Companion", (0, 0))
    world.shot("window")
    world.view("(window.kept = 1)")
    x, y = world.middle(world.COMPOSER)
    world.press(x, y, title="Companion")
    world.key("End")
    world.type(" and tea")
    wait("it takes keys there", lambda: "and tea" in world.draft())

    # Its window closes: the view is keeper's again, unseen until it is shown.
    world.close("Companion")
    world.state("ready", place="inside")
    same(world.windows("Companion"), [], "no window is left")
    same(world.pixel(700, 400), "204060", "keeper's own page is there")
    world.place()
    went_along(world, first, "and tea")
    paints(world)
    world.view("(window.kept = 1)")

    # And by what the separate window is opened with, there and back.
    same(world.call("companion_open"), True, "the separate window")
    world.state("ready", place="window")
    same(len(world.windows("Companion")), 1, "one window")
    went_along(world, first, "and tea")
    world.view("(window.kept = 1)")
    same(world.call("companion_inside_open"), True, "and back")
    world.state("ready", place="inside")
    went_along(world, first, "and tea")
    paints(world)
    same(len(children(world.app.pid, "keeper")), 0, "no process of its own")

    # Another conversation asked for with a text, right into its own window, while
    # the page is busy: the page that comes gets both.
    other = world.conversation("Count the boats", "SAY: Three boats.")
    world.view("(setTimeout(() => { const t = Date.now(); while (Date.now() - t < 1600); }, 50), 1)")
    world.call("companion_open", threadId=other, prompt="And the oars?")
    world.state("ready", place="window", threadId=other)
    world.shows("Three boats.")
    wait("the text came with it", lambda: "And the oars?" in (world.draft() or ""), 15)
    world.call("companion_inside_open", threadId=first)
    world.state("ready", place="inside", threadId=first)
    wait("the first one's text", lambda: "and tea" in (world.draft() or ""), 15)

    # There and back faster than a page loads: where it stands last it is seen.
    for name in ("companion_inside_detach", "companion_inside_open", "companion_inside_detach", "companion_inside_open"):
        world.call(name)
    world.state("ready", place="inside")
    wait("the text is there", lambda: "and tea" in (world.draft() or ""), 15)
    paints(world)
    pages = lambda: [one for one in world.serving().values() if one.startswith("WebKitWeb")]
    wait("one process runs the page", lambda: len(pages()) == 1)


def hidden(world):
    """Hidden for half a minute while its conversation goes on: it keeps its
    page, its stream and its draft."""
    world.ready()
    going = world.conversation("Count the boats", "STREAM: 50", until_done=False)
    world.call("companion_inside_open", threadId=going)
    world.state("ready", threadId=going)
    parts = "Math.max(0, ...[...document.body.innerText.matchAll(/Part (\\d+):/g)].map((m) => +m[1]))"
    began = wait("the answer comes", lambda: world.view(parts))
    world.write("Which one is ours?")
    world.view("(window.kept = 1)")
    world.place(shown=False)
    time.sleep(31)
    same(world.view("document.visibilityState"), "hidden", "it is hidden")
    asleep = world.view(parts)
    world.place()
    now = wait("the answer went on", lambda: (world.view(parts) or 0) > began + 100 and world.view(parts), 5)
    print(f"  part {began} when hidden, {asleep} while hidden, {now} once shown")
    same(world.view("window.kept"), 1, "nothing was loaded")
    assert "Which one is ours?" in world.draft(), "the draft is there"
    world.state("ready", threadId=going)
    paints(world)


def failed(world):
    """The page's process ends, hangs, or its server is gone: keeper goes on
    and says so, and the same conversation comes back with its text."""
    first = world.ready()
    world.write("Bring the blanket")
    time.sleep(0.6)
    page = [pid for pid, name in world.serving().items() if name.startswith("WebKitWeb")]
    same(len(page), 1, "one process runs the page")
    os.kill(page[0], signal.SIGKILL)
    world.state("failed", threadId=first)
    assert world.app.poll() is None, "keeper goes on"
    wait("keeper's own page is seen", lambda: world.pixel(700, 400) == "204060")
    same(world.call("companion_inside_open"), True, "brought back")
    world.state("ready", threadId=first)
    world.shows("Pack the sandwiches.")
    wait("the text came back", lambda: "Bring the blanket" in world.draft())
    paints(world)

    # Ended, and opened in its own window instead: it is there again.
    page = [pid for pid, name in world.serving().items() if name.startswith("WebKitWeb")]
    os.kill(page[0], signal.SIGKILL)
    world.state("failed", threadId=first)
    same(world.call("companion_inside_detach"), True, "it has a window of its own")
    world.state("ready", place="window", threadId=first)
    wait("the text is there too", lambda: "Bring the blanket" in (world.draft() or ""), 15)
    world.view("(window.kept = 1)")
    world.call("companion_inside_open")
    wait("another page", lambda: world.view("[document.readyState, typeof window.kept]") == ["complete", "undefined"], 15)
    world.state("ready", place="inside", threadId=first)
    wait("and back", lambda: "Bring the blanket" in (world.draft() or ""), 15)
    paints(world)

    # It hangs: said within the time it has, and brought back the same way.
    world.own("(window.heard.length = 0, 1)")
    hangs = world.start(
        [sys.executable, HERE / "page.py", world.inspector, world.origin, "(() => { for (;;); })()"]
    )
    time.sleep(0.5)
    world.press(700, 500)
    world.type("x")
    world.state("failed", threadId=first, within=25)
    os.killpg(hangs.pid, signal.SIGKILL)
    same(world.call("companion_inside_open", threadId=first), True, "brought back")
    world.state("ready", threadId=first)
    said = [one["state"] for _, one in world.own("window.heard")]
    same(said, ["failed", "starting", "ready"], "what keeper's page is told")
    wait("the text came back", lambda: "Bring the blanket" in world.draft())

    # Its server is gone when the page is loaded: said, and well once it is back.
    world.view("(setTimeout(() => location.reload(), 300), 1)")
    os.killpg(world.t3_process.pid, signal.SIGKILL)
    world.state("failed", within=40)
    world.serve()
    same(world.call("companion_inside_open"), True, "brought back")
    world.state("ready", threadId=first)
    wait("the text came back", lambda: "Bring the blanket" in world.draft())


WORKER = """
addEventListener("install", () => skipWaiting());
addEventListener("activate", (event) => event.waitUntil(clients.claim()));
addEventListener("message", (event) =>
  event.waitUntil(new Promise(() => setInterval(() => fetch("/beat"), 200))));
"""


def stubborn(world):
    """Disconnecting ends a page that does not want to end: one with a service
    worker that goes on, one with a worker that never rests, and one that never
    rests itself."""
    # The server's program again, with one script more to serve.
    program = pathlib.Path(world.t3)
    own = world.home / "server"
    shutil.copytree(program.parent, own, symlinks=True)
    # A package's files may be ones nobody writes.
    subprocess.run(["chmod", "-R", "u+w", own], check=True)
    (own / "client/beat.js").write_text(WORKER)
    world.t3 = own / program.name
    first = world.ready()
    for what in ("a service worker", "a worker", "a loop"):
        if what == "a service worker":
            made = world.view(
                "navigator.serviceWorker.register('/beat.js').then(() => navigator.serviceWorker.ready)"
                ".then((r) => (r.active.postMessage('go'), 'made'), (e) => String(e))"
            )
            same(made, "made", "a service worker")
            time.sleep(1)
        elif what == "a worker":
            made = world.view(
                "(window.busy = new Worker(URL.createObjectURL(new Blob(['for (;;);']))), 'made')"
            )
            same(made, "made", "a worker that never rests")
        else:
            world.start(
                [sys.executable, HERE / "page.py", world.inspector, world.origin, "(() => { for (;;); })()"]
            )
            time.sleep(1)
        serving = world.serving()
        same(len(serving), 2, "two processes serve it")
        began = time.monotonic()
        world.operation("companion.disconnect")
        took = time.monotonic() - began
        same(world.serving(), {}, f"no process is left of a page with {what}")
        same([pid for pid in serving if stat(pid) and stat(pid)[1] != "Z"], [], "none at all")
        # Nearly all of it is WebKit's own processes ending: 4.7 to 5.7 s on a machine with little
        # else to do, 7.2 s once beside three builds. What must not happen is that it never ends.
        assert took < 10, f"disconnecting took {took:.1f} s"
        print(f"  disconnected in {took:.1f} s from a page with {what}")
        if what != "a loop":
            world.operation("companion.connect")
            world.call("companion_inside_open", threadId=first)
            world.state("ready", threadId=first)


def hostile(world):
    """What a page does to keeper around it: it cannot hold keeper up, ask or
    tell the person anything while they do not see it, or take keeper's window."""
    first = world.ready()

    def goes_on(what):
        began = time.monotonic()
        world.call("companion_inside_state")
        world.call("companion_inside_place", **SLOT, shown=True)
        # Asked of keeper's own loop, not of its page alone.
        world.call("window_fullscreen_get")
        assert time.monotonic() - began < 3, f"keeper was held up by {what}"

    dialogs = lambda: [
        one
        for one in world.run("xdotool", "search", "--onlyvisible", "--name", ".", check=False).split()
        if one not in world.windows("keeper")
    ]
    before = dialogs()
    # Finding 1: printing, seen and unseen.
    for shown in (True, False):
        world.place(shown=shown)
        world.view("(setTimeout(() => print(), 50), 1)")
        time.sleep(1)
        goes_on("print()")
        same(dialogs(), before, "no print dialog")

    # Finding 3: unseen, it asks and tells nothing.
    world.place(shown=False)
    time.sleep(0.5)
    world.view(
        "(() => { for (let n = 0; n < 8; n++) setTimeout(() => {"
        " window.open(`http://host${n}.invalid/`, '_blank');"
        " const a = document.createElement('a'); a.download = `f${n}.txt`;"
        " a.href = URL.createObjectURL(new Blob(['x'])); a.click(); }, n * 250); return 1; })()"
    )
    time.sleep(3)
    same(dialogs(), before, "nothing is asked for a page nobody sees")
    world.place()
    time.sleep(1.5)
    same(dialogs(), before, "nor afterwards, of what it did unseen")
    # Seen, a no to what it asked by itself holds for every host.
    question = "Open this in your browser\\?"
    world.view("(window.open('http://one.invalid/', '_blank'), 1)")
    asks = wait("keeper asks", lambda: world.windows(question))
    world.run("xdotool", "windowactivate", "--sync", asks[-1])
    world.key("Escape")
    wait("the question went", lambda: not world.windows(question))
    world.view("(window.open('http://two.invalid/', '_blank'), 1)")
    time.sleep(1.2)
    same(world.windows(question), [], "another host waits as well")
    # A press of the person's makes one question of it, whatever the page asks after.
    world.view(
        "(() => { const a = document.createElement('a'); a.id = 'press'; a.href = 'http://link.invalid/';"
        " a.textContent = 'Press'; a.onclick = (e) => e.preventDefault();"
        " a.style = 'position:fixed;top:200px;left:200px;z-index:99999'; document.body.append(a); return 1; })()"
    )
    for one, more in (("three", "four"), ("five", "six")):
        world.press_in("document.getElementById('press')")
        world.view(f"(window.open('http://{one}.invalid/', '_blank'), 1)")
        asks = wait("keeper asks for the press", lambda: world.windows(question))
        world.run("xdotool", "windowactivate", "--sync", asks[-1])
        world.key("Escape")
        wait("the question went", lambda: not world.windows(question))
        world.view(f"(window.open('http://{more}.invalid/', '_blank'), 1)")
        time.sleep(1.2)
        same(world.windows(question), [], "one press, one question")
    world.view("(document.getElementById('press').remove(), 1)")

    # Finding 8: its full screen is not keeper's window's.
    size = world.own("[innerWidth, innerHeight]")
    world.view(
        "(addEventListener('mousedown', () => document.documentElement.requestFullscreen(), { once: true }), 1)"
    )
    world.press(SLOT["x"] + 500, SLOT["y"] + 300)
    time.sleep(1)
    same(world.call("window_fullscreen_get"), False, "keeper's window is not full screen")
    same(world.own("[innerWidth, innerHeight]"), size, "it kept its size")

    # Finding 7: a question of the page's own is no hang, however long it stands.
    world.own("(window.heard.length = 0, 1)")
    world.press(100, 400)
    wait("the person is in keeper", lambda: world.own("document.hasFocus()"))
    world.view("(setTimeout(() => { window.said = confirm('Delete it?'); }, 50), 1)")
    time.sleep(0.7)
    world.call("companion_inside_open", threadId=first)
    time.sleep(12)
    same(world.state()["state"], "ready", "it is there")
    states = [one["state"] for event, one in world.own("window.heard") if event.endswith("inside")]
    assert "failed" not in states, f"keeper said {states}"
    world.shot("confirm")
    # It did not take the focus either: a key meant for keeper answers nothing.
    world.own("(window.keys = [], addEventListener('keydown', (e) => keys.push(e.key), true), 1)")
    same(world.own("document.hasFocus()"), True, "the focus stayed with keeper")
    # Its OK is the window's own button to GTK, and has a shortcut with Alt.
    world.key("Return", "alt+o", "alt+c", "KP_Enter", "space")
    heard_there = [key for key in world.own("window.keys") if key != "Alt"]
    same(heard_there, ["Enter", "o", "c", "Enter", " "], "keeper hears its keys")
    # Asked for by the person it does, and is answered by a key.
    world.call("companion_inside_focus")
    # The page cannot say so while it waits for the answer; keeper's can.
    wait("the focus is in the view", lambda: world.own("document.hasFocus()") is False)
    world.key("Return")
    wait("OK is still what Enter says there", lambda: world.view("window.said === true"))
    # The other way round it stays: a question asked while the person is there.
    world.call("companion_inside_focus")
    wait("the focus is in the view", lambda: world.view("document.hasFocus()"))
    world.view("(setTimeout(() => { window.said = confirm('Again?'); }, 50), 1)")
    time.sleep(0.8)
    world.key("Escape")
    wait("a key answers it", lambda: world.view("window.said === false"))
    world.key("F6")
    wait("F6 leaves", lambda: world.own("document.hasFocus()"))

    # Finding 5: a key held since keeper's page presses nothing in the view.
    approve = (
        "(() => { const b = document.createElement('button'); b.id = 'approve'; b.textContent = 'Approve';"
        " b.style = 'position:fixed;top:200px;left:200px;z-index:99999'; document.body.append(b);"
        " window.pressed = 0; b.onclick = () => { window.pressed += 1; }; b.focus(); return 1; })()"
    )
    world.view(approve)
    world.own("(document.activeElement?.blur(), 1)")
    world.press(100, 400)
    wait("the focus is keeper's", lambda: world.own("document.hasFocus()"))
    for way in ("companion_inside_focus", "companion_inside_detach"):
        world.run("xdotool", "keydown", "Return")
        time.sleep(0.12)
        world.call(way)
        if way == "companion_inside_detach":
            wait("another page", lambda: world.view("[document.readyState, typeof window.pressed]") == ["complete", "undefined"], 15)
            world.view(approve)
        time.sleep(1.3)
        world.run("xdotool", "keyup", "Return")
        time.sleep(0.2)
        same(world.view("window.pressed"), 0, f"a held key pressed nothing after {way}")
        world.view("(document.getElementById('approve').focus(), 1)")
        if way == "companion_inside_detach":
            window = world.windows("Companion")[-1]
            world.run("xdotool", "windowactivate", "--sync", window)
            wait("the window has the focus", lambda: world.view("document.hasFocus()"))
        world.key("Return")
        wait("pressed anew it is a key", lambda: world.view("window.pressed") == 1)
        world.view("(window.pressed = 0, 1)")
        world.key("F6")
        time.sleep(0.3)


def ended(world):
    """Disconnecting leaves no process and no data; connected again, the view
    begins as one that was never there."""
    first = world.ready()
    world.write("Bring the blanket")
    window = next((world.home / "data").rglob("companion/window"))
    kept = [one for one in window.iterdir() if one.is_dir()]
    same(len(kept), 1, "one web data")
    same(len(world.serving()), 2, "two processes serve it")
    world.call("companion_inside_detach")
    for again in (False, True):
        world.operation("companion.disconnect")
        same(world.serving(), {}, "no process is left")
        same([one for one in window.iterdir() if one.is_dir()], [], "no web data is left")
        same(world.call("companion_inside_state")["state"], "none", "no view")
        time.sleep(1)
        same([one for one in window.iterdir() if one.is_dir()], [], "nothing wrote it again")
        assert world.app.poll() is None and world.own("1") == 1, "keeper goes on"
        if again:
            break
        world.operation("companion.connect")
        same(world.call("companion_inside_open", threadId=first), True, "it opened")
        world.state("ready", threadId=first, place="inside")
        same(world.draft(), "", "nothing of the one before")
        world.press_in(world.COMPOSER)
        world.type("One more thing")
    # Nothing of the kind is left on the server either.
    listed = json.dumps(world.cli("auth", "session", "list", "--json"))
    assert LABEL not in listed, "the sign-in is given back"


def quit_and_back(world):
    """keeper quits right after the last letter: the text is there when it runs
    again, still signed in, and so is the look the person chose in T3."""
    first = world.ready()
    look = "localStorage.getItem('t3code:theme')"
    same(world.view(look), "keeper", "keeper's look")
    world.view("(localStorage.setItem('t3code:theme', 'dark'), 1)")
    world.press_in(world.COMPOSER)
    world.type("Bring the blanket and the big umbrella")
    # In the moment the page has the last letter, which T3 writes down later.
    wait("the page has it", lambda: world.draft().endswith("umbrella"), every=0)
    world.close("keeper")
    try:
        world.app.wait(20)
    except subprocess.TimeoutExpired:
        raise AssertionError("keeper did not quit") from None
    world.keeper()
    world.place()
    same(world.call("companion_inside_open", threadId=first), True, "it opened")
    world.state("ready", threadId=first)
    wait("the text is there", lambda: "the big umbrella" in world.draft())
    assert world.view(look) != "keeper", "their choice of a look stays"


def last_one(world):
    """keeper runs again and the companion is opened as it was: the conversation
    that stood there last stands there, with one load; one that is gone meanwhile
    is a new one, and disconnected nothing is known of it."""
    first = world.ready()
    other = world.conversation("Water the garden", "SAY: The tomatoes first.")
    world.call("companion_inside_open", threadId=other)
    world.state("ready", threadId=other)
    kept = lambda: [one.read_text() for one in (world.home / "data").rglob("companion/window/*/last")]
    wait("it is written down", lambda: any(other in one for one in kept()))
    assert "garden" not in kept()[0], "no title is kept"

    def again():
        world.close("keeper")
        world.app.wait(20)
        world.keeper()
        world.place()
        same(world.call("companion_inside_open"), True, "it opened")

    again()
    world.state("ready", threadId=other)
    world.shows("The tomatoes first.")
    # Nothing on the way: a first page of another address would be in it, too.
    same(world.view("history.length"), 1, "one load")
    assert first not in kept()[0]

    # Gone while keeper was away: no such conversation is there.
    world.close("keeper")
    world.app.wait(20)
    last = next((world.home / "data").rglob("companion/window/*/last"))
    last.write_text(json.dumps([world.environment(), "gone-meanwhile"]))
    world.keeper()
    world.place()
    same(world.call("companion_inside_open"), True, "it opened")
    world.state("ready", threadId=None)
    wait("a new conversation", lambda: world.view(f"location.pathname.startsWith('/draft/') && Boolean({world.COMPOSER})"))
    wait("the old one is forgotten", lambda: kept() == [])
    world.shot("gone")

    world.call("companion_inside_open", threadId=first)
    world.state("ready", threadId=first)
    wait("it is written down", kept)
    world.operation("companion.disconnect")
    same(kept(), [], "disconnected, nothing is known of it")


def jumps(world):
    """From one conversation to another by T3's own keys in its page inside
    keeper: Ctrl+Shift+[ and ], which it has everywhere, and a number, once the
    person took "in the desktop app only" from it in T3's settings."""
    # As its Settings › Keybindings write them, here in the test's own T3.
    world.bindings = [{"key": f"mod+{n}", "command": f"thread.jump.{n}"} for n in (1, 2)]
    first = world.ready()
    other = world.conversation("Water the garden", "SAY: The tomatoes first.")
    world.press_in(world.COMPOSER)
    wait("the focus is in the view", lambda: world.view("document.hasFocus()"))
    time.sleep(1)

    def there(keys):
        world.key(keys)
        time.sleep(1.5)
        same(world.view("document.hasFocus()"), True, f"the keyboard stayed in T3 after {keys}")
        return world.call("companion_inside_state")["threadId"]

    # The list has an end: whichever is the last, both are met there and back.
    around = [there(keys) for keys in ("ctrl+shift+bracketleft", "ctrl+shift+bracketright", "ctrl+shift+bracketleft")]
    same(set(around), {first, other}, "there and back")
    same({there("ctrl+1"), there("ctrl+2")}, {first, other}, "each number is one of them")


def given(world):
    """What a person gives the page and takes from it: a picture pasted, files
    dropped, links pressed."""
    opened = world.home / "opened"
    tools = world.home / "bin"
    tools.mkdir()
    for name in ("xdg-open", "gio", "gnome-open", "kde-open", "wslview"):
        (tools / name).write_text(f"#!/bin/sh\necho \"$@\" >> {opened}\n")
        (tools / name).chmod(0o700)
    world.display()
    world.env["PATH"] = f"{tools}:{world.env['PATH']}"
    world.server()
    other = world.conversation("Water the garden", "SAY: The tomatoes first.")
    links = (
        f"SAY: See [the garden](t3-thread://v2/{world.environment()}/{other}), "
        "[the notes](https://example.com/notes), [the hosts](file:///etc/hosts) and [the map](keeper://view/journey)."
    )
    first = world.conversation("Plan the picnic", links)
    world.keeper()
    world.connect()
    world.place()
    world.call("companion_inside_open", threadId=first)
    world.state("ready", threadId=first)
    world.shows("the notes")

    # A text is pasted once, by WebKit; a picture is handed over by keeper.
    copied(world, text="oats and milk")
    world.press_in(world.COMPOSER)
    world.key("ctrl+v")
    wait("the text is pasted", lambda: "oats and milk" in world.draft())
    same(world.draft().count("oats and milk"), 1, "once")
    copied(world, picture=picture(world))
    world.key("ctrl+v")
    wait("the picture is attached", lambda: pictures(world))
    same(len(pictures(world)), 1, "once")

    # A file dropped reaches the page, which stays where it is.
    drag = draggable(world, picture(world, "boat.png", 64))
    wait("the file's window", lambda: world.windows("Files"))
    x, y = world.middle(world.COMPOSER)
    left, top = world.corner()
    world.run("xdotool", "mousemove", "--sync", 30, 20, "mousedown", 1)
    for step in range(1, 13):
        to = left + SLOT["x"] + x, top + SLOT["y"] + y
        world.run("xdotool", "mousemove", "--sync", *(round(30 + (one - 30) * step / 12) for one in to))
        time.sleep(0.05)
    time.sleep(0.3)
    world.run("xdotool", "mouseup", 1)
    wait("the dropped picture is attached", lambda: len(pictures(world)) == 2)
    same(world.view("location.pathname.split('/').pop()"), first, "the page stayed")
    os.killpg(drag.pid, signal.SIGTERM)
    world.shot("given")

    # A web link goes to the browser; one to a file is never opened by the view.
    link = "[...document.querySelectorAll('a, button')].find((e) => e.textContent.trim() === '{}')"
    world.press_in(link.format("the notes"))
    wait("the browser", lambda: opened.exists() and "https://example.com/notes" in opened.read_text())
    hosts = world.view(f"({link.format('the hosts')})?.outerHTML?.slice(0, 200) ?? 'no link'")
    print(f"  T3 makes of a file link: {hosts}")
    if hosts != "no link":
        world.press_in(link.format("the hosts"))
        time.sleep(1)
    same(world.view("location.protocol"), "http:", "the page stayed")
    assert "hosts" not in opened.read_text(), "the file was not opened"
    # T3 takes keeper's own address away: what is left leads nowhere (docs/companion.md).
    was = opened.read_text()
    same(world.view(f"({link.format('the map')}).getAttribute('href')"), None, "no address of keeper's")
    world.press_in(link.format("the map"))
    time.sleep(1)
    same([world.view("location.pathname.split('/').pop()"), opened.read_text()], [first, was], "it leads nowhere")
    # One to a conversation goes there, in the view.
    world.call("companion_inside_open", threadId=first)
    world.state("ready", threadId=first)
    world.view("(window.kept = 1)")
    # T3 writes the conversation's own title there.
    title = "[...document.querySelectorAll('a, button')].filter((e) => e.textContent.includes('Water the garden')).pop()"
    world.press_in(title)
    world.state("ready", threadId=other)
    world.shows("The tomatoes first.")
    same(world.view("window.kept"), 1, "in the same page")


def taken(world):
    """A picture of an answer copied out, a file copied in a file manager, and a
    secret an agent asks for, given in T3's own card."""
    world.display()
    world.server()
    boat = picture(world, "boat.png", 64)
    shutil.copy(boat, world.work / "boat.png")
    shows = world.conversation("Draw a boat", f"SAY: Here it is: ![a boat]({world.work / 'boat.png'})")
    world.keeper()
    world.connect()
    world.place()
    world.call("companion_inside_open", threadId=shows)
    world.state("ready", threadId=shows)
    image = "[...document.querySelectorAll('img')].find((i) => i.naturalWidth === 64)"
    wait("the picture is shown", lambda: world.view(f"Boolean({image})"), 20)
    copied(world, text="oats")
    world.press_in(image, 3)
    copy = "[...document.querySelectorAll('[role=menuitem], button')].find((e) => e.textContent.trim() === 'Copy image')"
    wait("T3's own menu", lambda: world.view(f"Boolean({copy})"), 8)
    world.shot("menu")
    world.press_in(copy)
    offers = ["xclip", "-selection", "clipboard", "-o", "-t", "TARGETS"]
    wait("the picture is on the clipboard", lambda: "image/png" in world.run(*offers, check=False).split(), 8)

    # A file copied in a file manager is not read: whoever fills the clipboard would
    # say which file (docs/companion.md, what stays in the desktop app).
    listed = world.home / "copied.uris"
    listed.write_text(boat.as_uri() + "\r\n")
    world.start(["xclip", "-quiet", "-selection", "clipboard", "-t", "text/uri-list", "-i", listed])
    wait("the clipboard", lambda: "text/uri-list" in world.run(*offers, check=False).split())
    world.press_in(world.COMPOSER)
    before = len(pictures(world))
    world.key("ctrl+v")
    time.sleep(2)
    same(len(pictures(world)), before, "no file is taken")
    print(f"  a copied file pasted writes {world.draft()!r}")

    asks = world.conversation("Open the gate", "SECRET", until_done=False)
    world.call("companion_inside_open", threadId=asks)
    world.state("ready", threadId=asks)
    field = "document.querySelector('input[type=password]')"
    wait("T3's card", lambda: world.view(f"Boolean({field})"), 30)
    # T3 draws the card anew once while the turn begins.
    time.sleep(3)
    world.press_in(field)
    world.type("gull-4711")
    wait("it is typed there", lambda: world.view(f"{field}.value") == "gull-4711")
    world.shot("secret")
    world.key("Return")
    world.shows("The secret: it came.", 20)
    assert "gull-4711" not in world.view("document.body.innerText"), "it is shown nowhere"
    assert "gull-4711" not in world.log.read_text(errors="replace"), "nor in keeper's log"


def asked(world):
    """What the page may use of the device: keeper asks, once for each kind,
    and only for the microphone and the clipboard."""
    world.ready()
    ask = "(window.answer = null, {}.then(() => 'given', (e) => e.name).then((a) => window.answer = a), 1)"
    sound = ask.format("navigator.mediaDevices.getUserMedia({ audio: true })")
    clipboard = ask.format("navigator.clipboard.readText()")
    question = "Let T3 Code use the microphone\\?"

    def answers():
        return wait("the page is answered", lambda: world.view("window.answer"))

    for refused in ("{ video: true }", "{ audio: true, video: true }"):
        world.view(ask.format(f"navigator.mediaDevices.getUserMedia({refused})"))
        assert answers() != "given", f"{refused} was given"
        same(world.windows(question), [], "nobody is asked")
    same(world.view("Notification.requestPermission()"), "denied", "no notification")

    # Hidden, its question waits: nobody is asked about a page they do not see.
    world.place(shown=False)
    world.view(sound)
    time.sleep(1)
    same(world.windows(question), [], "nobody is asked about a hidden page")
    world.place()
    dialog = wait("keeper asks", lambda: world.windows(question))
    world.shot("asks")
    world.run("xdotool", "windowactivate", "--sync", dialog[-1])
    world.key("Escape")
    same(answers(), "NotAllowedError", "a no")
    world.view(sound)
    same(answers(), "NotAllowedError", "holds")
    same(world.windows(question), [], "and nobody is asked again")

    question = "Let T3 Code read the clipboard\\?"
    copied(world, text="oats")
    x, y = SLOT["x"] + 500, SLOT["y"] + 300
    # Asked for in a press, as a browser wants it.
    listen = f"addEventListener('mousedown', () => {{ {clipboard}; }}, {{ once: true }})"
    for asks in (True, False):
        world.view(f"({listen}, 1)")
        world.press(x, y)
        if asks:
            dialog = wait("keeper asks", lambda: world.windows(question))
            world.run("xdotool", "windowactivate", "--sync", dialog[-1])
            world.key("Tab", "Return")
        said = answers()
        if asks and world.wayland:
            # There the question takes the focus, and the engine gives up on what was
            # copied before it did: the yes holds, for the next press (docs/companion.md).
            same(said, "NotAllowedError", "the press that brought the question")
        else:
            same(said, "given", "a yes, once for all")
        same(world.windows(question), [], "nobody is asked")
        world.view("(window.answer = null, 1)")


def heard(world):
    """The microphone after a yes: silent while the view is not on the screen,
    and on again when it is."""
    world.ready()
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
    for _ in range(2):
        world.place(shown=False)
        wait("it hears nothing while hidden", lambda: world.view("track.muted") is True)
        time.sleep(1)
        same(world.view("[track.muted, track.readyState]"), [True, "live"], "and goes on hearing nothing")
        world.place()
        wait("it hears again", lambda: world.view("track.muted") is False)
    same(world.view("window.was"), ["mute", "unmute"] * 2, "silenced and back, never ended")
    # In its own window it is another page: nothing listens by itself there.
    world.call("companion_inside_detach")
    world.state("ready", place="window")
    wait("another page", lambda: world.view("[document.readyState, typeof window.track]") == ["complete", "undefined"], 15)


def soak(world, minutes, out):
    """What the view costs, shown and hidden, while a conversation goes on."""
    world.ready()
    seconds = round(minutes * 60)
    going = world.conversation("Count the boats", f"STREAM: {seconds + 30}", until_done=False)
    world.call("companion_inside_open", threadId=going)
    world.state("ready", threadId=going)
    tick = os.sysconf("SC_CLK_TCK")

    def spent(pid):
        after = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
        return (int(after[11]) + int(after[12])) / tick

    def weighs(pid):
        text = pathlib.Path(f"/proc/{pid}/smaps_rollup").read_text()
        return int(re.search(r"^Pss:\s+(\d+)", text, re.M).group(1)) / 1024

    half = seconds / 2
    every = min(30.0, max(5.0, seconds / 12))
    lines = ["second\tshown\tprocess\tpss_mb (keeper: rss)\tcpu_percent"]
    began = time.monotonic()
    for shown in (True, False):
        world.place(shown=shown)
        until = time.monotonic() + half
        serving = world.serving()
        named = {"view" if n.startswith("WebKitWeb") else "network": p for p, n in serving.items()}
        named["keeper"] = world.app.pid
        was = {name: spent(pid) for name, pid in named.items()}
        at = time.monotonic()
        while at < until:
            time.sleep(min(every, max(1.0, until - at)))
            now = time.monotonic()
            for name, pid in named.items():
                cost = spent(pid)
                percent = 100 * (cost - was[name]) / (now - at)
                was[name] = cost
                mb = weighs_keeper(pid) if name == "keeper" else weighs(pid)
                lines.append(f"{now - began:.0f}\t{int(shown)}\t{name}\t{mb:.0f}\t{percent:.1f}")
            at = now
    out.write_text("\n".join(lines) + "\n")
    print(out.read_text())


def weighs_keeper(pid):
    """keeper lets nobody look into it: what it has in memory, shared or not."""
    text = pathlib.Path(f"/proc/{pid}/status").read_text()
    return int(re.search(r"^VmRSS:\s+(\d+)", text, re.M).group(1)) / 1024


SCENARIOS = [signed_in, moved, hidden, failed, ended, stubborn, hostile, quit_and_back, last_one, jumps, given, taken, asked, heard]


def scenarios():
    """Those of the shell alone, over a page of one colour, then those of the
    whole keeper (`joint.py`), its map's stone (`stone.py`) and another machine's
    conversations (`linked.py`), each with the world it runs in."""
    import joint
    import linked
    import stone

    alone = {one.__name__: (World, one) for one in SCENARIOS}
    whole = {one.__name__: (joint.Whole, one) for one in joint.SCENARIOS}
    others = [*stone.SCENARIOS, *linked.SCENARIOS]
    return alone | whole | {one.__name__: (one.world, one) for one in others}


def told_to_end(*_):
    """A scenario told to end takes its programs with it, once."""
    for one in ENDS:
        signal.signal(one, signal.SIG_IGN)
    raise SystemExit("told to end")


def child(options):
    for one in ENDS:
        signal.signal(one, told_to_end)
    # Told so too when what started it is gone, however that ended: its programs
    # are in groups of their own and would stay.
    ctypes.CDLL(None).prctl(PR_SET_PDEATHSIG, signal.SIGTERM, 0, 0, 0)
    if os.getppid() != int(os.environ["LIVE_STARTER"]):
        raise SystemExit("what started it was gone already")
    kind, scenario = (World, None) if options.child == "soak" else scenarios()[options.child]
    world = kind(options)
    try:
        if scenario is None:
            soak(world, options.soak, world.shots / "soak.tsv")
        else:
            scenario(world)
    except SystemExit:
        raise
    except BaseException:
        try:
            world.shot("failed")
            print("  the view was", world.seen[-3:], world.call("companion_inside_state"))
        except Exception:  # noqa: BLE001 - what went wrong first is what is told
            pass
        raise
    finally:
        for one in ENDS:
            signal.signal(one, signal.SIG_IGN)
        world.end()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--keeper", required=True)
    parser.add_argument("--server", required=True)
    parser.add_argument("--shots", default=None)
    parser.add_argument("--only", default="")
    parser.add_argument("--seed")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--soak", type=float)
    # By scripts/companion-inside-live.sh, which looks for the card and builds the hand.
    parser.add_argument("--card")
    parser.add_argument("--hand")
    parser.add_argument("--child")
    options = parser.parse_args()
    if options.card:
        import wayland

        wayland.put_on(options)
    if options.child:
        child(options)
        return 0
    for program in filter(None, (options.keeper, options.server, options.seed)):
        if not os.access(program, os.X_OK):
            print(f"no program at {program}", file=sys.stderr)
            return 2
    options.keeper, options.server = (os.path.abspath(one) for one in (options.keeper, options.server))
    options.seed = options.seed and os.path.abspath(options.seed)
    shots = pathlib.Path(options.shots or tempfile.mkdtemp(prefix="keeper-inside-")).absolute()
    shots.mkdir(parents=True, exist_ok=True)
    names = ["soak"] if options.soak else list(scenarios())
    names = [one for one in names if not options.only or one in options.only.split(",")]
    if options.card and not options.soak:
        for name in [one for one in names if hasattr(scenarios()[one][1], "x11_only")]:
            print(f"--   {name}: not on Wayland, {scenarios()[name][1].x11_only}")
            names.remove(name)
    cache = pathlib.Path(os.environ.get("XDG_CACHE_HOME") or pathlib.Path.home() / ".cache")
    cache.mkdir(parents=True, exist_ok=True)
    # The person's own environment names their server, their desktop and their
    # secrets: a scenario has none of it.
    env = {name: os.environ[name] for name in PASSED if name in os.environ}
    env |= {"LIVE_CACHE": str(cache), "LIVE_STARTER": str(os.getpid()), "LANG": "C.UTF-8"}
    # At once, and not when the scenarios are over: they end with it.
    signal.signal(signal.SIGINT, signal.SIG_DFL)

    def run(name):
        began = time.monotonic()
        arguments = ["--keeper", options.keeper, "--server", options.server, "--shots", str(shots)]
        if options.seed:
            arguments += ["--seed", options.seed]
        if options.card:
            arguments += ["--card", options.card, "--hand", options.hand]
        if options.soak:
            arguments += ["--soak", str(options.soak)]
        # A scenario that takes longer says so.
        limit = options.soak * 60 + 300 if options.soak else getattr(scenarios()[name][1], "limit", 300)
        done = subprocess.Popen(
            [sys.executable, "-u", __file__, *arguments, "--child", name],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            said = done.communicate(timeout=limit)[0].rstrip()
        except subprocess.TimeoutExpired:
            # Asked and not killed: it has programs to end.
            done.terminate()
            said = f"{done.communicate()[0].rstrip()}\nnot over within {limit:.0f} s"
        took = time.monotonic() - began
        print(f"{'ok  ' if done.returncode == 0 else 'FAIL'} {name} ({took:.0f} s)")
        if said:
            print(said if done.returncode == 0 else said[-3000:])
        sys.stdout.flush()
        return done.returncode == 0

    with concurrent.futures.ThreadPoolExecutor(max(1, options.jobs)) as pool:
        ended_well = list(pool.map(run, names))
    print(f"{sum(ended_well)} of {len(names)} well; pictures and keeper's logs in {shots}")
    return 0 if names and all(ended_well) else 1


if __name__ == "__main__":
    # One module, however it is asked for: `wayland.py` changes its world.
    sys.modules["inside"] = sys.modules["__main__"]
    sys.exit(main())
