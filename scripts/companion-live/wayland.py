"""The same scenarios on Wayland with a real graphics card, for `inside.py`
(`--wayland`): sway without a screen stands where Xvfb and openbox stand, and
what a scenario asks of xdotool, import, xclip and setxkbmap is done there.

It has a compositor, a socket and a folder of its own: nothing of it is on the
desktop of the person who runs it, and nothing of theirs is in it.
"""
import json
import os
import pathlib
import re
import subprocess
import time

from inside import World, children, wait

# The kernel's numbers of the keys, by the names xdotool knows them under.
CODES = {
    **{"ctrl": 29, "shift": 42, "alt": 56, "super": 125, "ISO_Level3_Shift": 100, "Escape": 1},
    **{"BackSpace": 14, "Tab": 15, "Return": 28, "KP_Enter": 96, "space": 57, "slash": 53},
    **{"Home": 102, "End": 107, "Delete": 111, "Insert": 110, "Page_Up": 104, "Page_Down": 109},
    **{"Up": 103, "Down": 108, "Left": 105, "Right": 106, "bracketleft": 26, "bracketright": 27, " ": 57, "\n": 28},
}
for row, first in (("1234567890-=", 2), ("qwertyuiop[]", 16), ("asdfghjkl;'`", 30), ("\\zxcvbnm,./", 43)):
    CODES |= {character: first + at for at, character in enumerate(row)}
SHIFTED = dict(
    zip('!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:"~|ZXCVBNM<>?', "1234567890-=qwertyuiop[]asdfghjkl;'`\\zxcvbnm,./")
)
# The acts of xdotool's that the scenarios use: one ends the words of the one before.
ACTS = {
    *["search", "windowactivate", "windowsize", "windowmove", "getwindowgeometry", "getactivewindow"],
    *["getwindowname", "mousemove", "mousedown", "mouseup", "click", "key", "keydown", "keyup", "type"],
}
SLOW = re.compile("llvmpipe|softpipe|swrast|software", re.I)

on_x11 = World.start, World.run


def compositor(self):
    """sway on the card, with no title bars and every window where a scenario looks for it."""
    wide, high = self.screen
    rules = self.home / "sway.conf"
    rules.write_text(
        f"output HEADLESS-1 resolution {wide}x{high} position 0 0 scale {self.scale}\n"
        "default_border none\n"
        "default_floating_border none\n"
        "focus_follows_mouse no\n"
        "xwayland disable\n"
        # As a desktop that lets a program come forward; sway's own is only to mark it.
        "focus_on_window_activation focus\n"
        "bindsym Mod4+q kill\n"
        "bindsym Mod4+u nop\n"
        f'for_window [title="^keeper$"] floating enable, resize set {wide // self.scale} {high // self.scale},'
        " move absolute position 0 0\n"
        'for_window [title="^(?!keeper$).*"] floating enable, move absolute position 0 0\n'
    )
    runtime = pathlib.Path(self.env["XDG_RUNTIME_DIR"])
    headless = {"WLR_BACKENDS": "headless", "WLR_LIBINPUT_NO_DEVICES": "1", "WLR_RENDER_DRM_DEVICE": self.card}
    said = self.shots / f"sway-{self.name}.log"
    with said.open("wb") as log:
        self.start(["sway", "-V", "-c", rules], env=self.env | headless, stdout=log, stderr=log)
    name = wait("the compositor", lambda: next(runtime.glob("sway-ipc.*.sock"), None), 20)
    screen = wait("its socket", lambda: next((one for one in runtime.glob("wayland-*") if one.suffix != ".lock"), None))
    self.env |= {"WAYLAND_DISPLAY": screen.name, "SWAYSOCK": str(name), "GDK_BACKEND": "wayland"}
    drawn_by = re.search(r"GL renderer: (.+)", said.read_text(errors="replace"))
    assert drawn_by and not SLOW.search(drawn_by.group(1)), f"no graphics card draws the screen, see {said}"
    self.hand = subprocess.Popen(
        [self.hand_program, str(wide), str(high)],
        env=self.env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        bufsize=1,
        start_new_session=True,
    )
    self.running.append(self.hand)
    assert self.hand.stdout.readline().strip() == "ready", "no pointer and keyboard"


def drawn_with_the_card(self):
    """The process of keeper's page has the card open: the trial is of what a person sees."""

    def opened(pid):
        try:
            return self.card in {os.readlink(one) for one in pathlib.Path(f"/proc/{pid}/fd").iterdir()}
        except OSError:
            return False

    wait("keeper's page is drawn with the card", lambda: any(map(opened, children(self.app.pid, "WebKitWeb"))), 20)


def tell(self, line):
    self.hand.stdin.write(line + "\n")


def press_keys(self, combination):
    # A number is X's, which begins to count 8 later.
    codes = [
        int(one) - 8 if one.isdigit() and len(one) > 1 else CODES[one if one in CODES else one.lower()]
        for one in combination.split("+")
    ]
    for code in codes:
        tell(self, f"k {code} 1")
        time.sleep(0.02)
    for code in reversed(codes):
        tell(self, f"k {code} 0")
        time.sleep(0.01)


def sway(self, *words):
    return on_x11[1](self, "swaymsg", *words)


def windows(self):
    found, todo = [], [json.loads(sway(self, "-t", "get_tree"))]
    while todo:
        one = todo.pop()
        todo += one.get("nodes", []) + one.get("floating_nodes", [])
        if one.get("app_id") is not None:
            found.append(one)
    return found


def window(self, name):
    return next((one for one in windows(self) if str(one["id"]) == name), None)


def act(self, what, words, on):
    """One act of xdotool's; `on` is the window the one before it found."""
    options = {}
    while words and words[0].startswith("--"):
        option = words.pop(0)
        options[option] = words.pop(0) if option in ("--name", "--repeat", "--delay") else True
    if what == "search":
        name = re.compile(options["--name"])
        return "\n".join(str(one["id"]) for one in windows(self) if one["name"] and name.search(one["name"]))
    if what == "getactivewindow":
        return next((str(one["id"]) for one in windows(self) if one["focused"]), "")
    if what == "getwindowname":
        found = window(self, words[0] if words else on)
        return (found and found["name"]) or ""
    if what == "getwindowgeometry":
        # In pixels of the screen, as X tells it.
        at = {key: value * self.scale for key, value in window(self, words[-1])["rect"].items()}
        return f"X={at['x']}\nY={at['y']}\nWIDTH={at['width']}\nHEIGHT={at['height']}"
    if what == "windowactivate":
        sway(self, f"[con_id={words[0]}] focus")
    elif what in ("windowsize", "windowmove"):
        a, b = (int(one) // self.scale for one in words[1:])
        sway(self, f"[con_id={words[0]}] " + (f"resize set {a} {b}" if what == "windowsize" else f"move absolute position {a} {b}"))
    elif what == "mousemove":
        tell(self, f"m {words[0]} {words[1]}")
        time.sleep(0.05)
    elif what in ("mousedown", "mouseup"):
        tell(self, f"b {words[0]} {int(what == 'mousedown')}")
    elif what == "click":
        for _ in range(int(options.get("--repeat", 1))):
            if words[0] in "45":
                tell(self, f"w {1 if words[0] == '5' else -1}")
            else:
                tell(self, f"b {words[0]} 1")
                time.sleep(0.03)
                tell(self, f"b {words[0]} 0")
            time.sleep(0.06)
    elif what in ("keydown", "keyup"):
        for one in words:
            tell(self, f"k {CODES[one]} {int(what == 'keydown')}")
    elif what == "key":
        for one in words:
            press_keys(self, one)
    elif what == "type":
        for one in words[0]:
            # A plus sign holds the keys of a combination together.
            press_keys(self, "shift+=" if one == "+" else f"shift+{SHIFTED[one]}" if one in SHIFTED else one)
            time.sleep(0.012)
    return ""


def run(self, *arguments, check=True):
    words = [str(one) for one in arguments]
    program, rest = words[0], words[1:]
    if program == "import":
        # `-window root`, then what ImageMagick does with it.
        picture = self.home / "screen.ppm"
        on_x11[1](self, "grim", "-t", "ppm", picture)
        return on_x11[1](self, "convert", picture, *rest[2:], check=check)
    if program == "xclip":
        return on_x11[1](self, "wl-paste", "--list-types", check=False)
    if program == "setxkbmap":
        tell(self, f"l {rest[0]}")
        return ""
    if program != "xdotool":
        return on_x11[1](self, *words, check=check)
    said = ""
    while rest:
        what = rest.pop(0)
        assert what in ACTS, f"xdotool {what} is not known here"
        # What is typed may be any word, and is the last act.
        others = [] if what == "type" else [at for at, one in enumerate(rest) if one in ACTS]
        end = min(others, default=len(rest))
        said, rest = act(self, what, rest[:end], said), rest[end:]
    return said


def start(self, arguments, env=None, **more):
    words = [str(one) for one in arguments]
    if words[0] != "xclip":
        return on_x11[0](self, words, env, **more)
    kind = words[words.index("-t") + 1]
    kind = kind if "/" in kind else "text/plain;charset=utf-8"
    with open(words[-1], "rb") as file:
        return on_x11[0](self, ["wl-copy", "--foreground", "--type", kind], env, stdin=file, **more)


def put_on(options):
    """Every world of this process stands on Wayland from now on."""
    World.wayland, World.card, World.hand_program = True, options.card, options.hand
    World.compositor, World.drawn_with, World.run, World.start = compositor, drawn_with_the_card, run, start
