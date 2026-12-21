#!/usr/bin/env python3
"""The window is a pure client of keeperd (keeper 0.14.1, epic-daemon-pure-client S5).

In daemon mode keeper's window builds no Hq and holds no drive, notes vault, session zone
or organisation account runtime: keeperd owns them, and the window only asks. This gate
reads `src-tauri/crates/keeper/src` and follows, from every root the window runs —

- each command `lib.rs` registers (its one handler macro and the desktop list spliced in),
- `setup`'s body and the tasks it starts,
- each `keeper-*://` protocol handler,

— the path daemon mode takes: a `relayed!`/`relayed_stream!` returns there, an
`if in_daemon_mode() { … }` (or `is_shell()`, `!builds_here(…)`) keeps only its block when
it returns, and an `if !in_daemon_mode() { … }` drops its block. A root reaches a sink when a
function on that path, transitively, is one of:

- `hq`: `hq_ipc::service()` or `HQ.get()` (the window's Hq),
- `drives`: `files_drives::held`, `::open`, `::sessions_drive`,
- `notes`: any function of `notes_vault.rs` or `notes_files.rs`,
- `zones`: any function of `sessions_root.rs`,
- `account`: an `account_ipc.rs` function on the organisation account's `RUNTIME`,
- `refuses`: `daemon_refusal()`, `pair_refusal()` or `DAEMON_REFUSAL` (it refuses in daemon mode),
- `owed`: a daemon branch whose comment says its answer is owed (`owed (D-5)`),

unless that function has a daemon branch of its own, whose daemon path is then followed
instead. Each reach is `root:class`. It passes when the reaches are exactly the ones
`check-pure-client.toml` lists: under `[stays]` with the reason it stays in the window, or
under a story (`S1`…`S4`) that removes it. A listed reach that no longer happens fails too,
so each story deletes its lines as it lands. `--strict` ignores the story lists: it fails on
every reach not under `[stays]` (the epic's end state). `--list` prints each reach and its
shortest chain.

Line-level Rust reading, not a compiler: method calls (`.x(`) and associated functions
(`Type::f(`) are not followed, a function is named by its file and name, only a branch among
a body's own statements decides its daemon path, and items under a `cfg` false for the
target read are dropped. A daemon branch that answers empty without saying it is owed
passes here; the e2e (`shell_e2e.rs`) is what compares answers.
"""
import argparse
import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[1]
SRC = ROOT / "src-tauri/crates/keeper/src"
EXPECTED = ROOT / "scripts/check-pure-client.toml"
STORIES = ("S1", "S2", "S3", "S4")
# `lib.rs` registers more than this: fewer read means the handler list was misread.
MIN_COMMANDS = 300

# ---------------------------------------------------------------- lexing


def blank(text, start, end):
    """`text` with [start, end) replaced by spaces, newlines kept."""
    return text[:start] + re.sub(r"[^\n]", " ", text[start:end]) + text[end:]


RAW = re.compile(r'b?r(#*)"')
CHAR = re.compile(r"'(\\u\{[0-9a-fA-F]+\}|\\.|[^\\'\n])'")


def strip(src):
    """Comments and literals' contents as spaces: same length, same lines."""
    out = list(src)
    i, n = 0, len(src)

    def wipe(a, b):
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = src[i]
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            wipe(i, j)
            i = j
        elif src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            wipe(i, j)
            i = j
        elif (m := RAW.match(src, i)) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            close = '"' + m.group(1)
            j = src.find(close, m.end())
            j = n if j < 0 else j + len(close)
            wipe(m.end(), j - len(close))
            i = j
        elif c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            wipe(i + 1, j)
            i = j + 1
        elif c == "'":
            m = CHAR.match(src, i)
            if m:
                wipe(i + 1, m.end() - 1)
                i = m.end()
            else:
                i += 1  # a lifetime
        else:
            i += 1
    return "".join(out)


def match_close(text, i):
    """The index after the bracket that closes the one at `i`."""
    pairs = {"{": "}", "(": ")", "[": "]"}
    stack = []
    for j in range(i, len(text)):
        ch = text[j]
        if ch in pairs:
            stack.append(pairs[ch])
        elif ch in ")}]":
            if not stack or stack.pop() != ch:
                return j + 1
            if not stack:
                return j + 1
    return len(text)


# ------------------------------------------------------------------ cfg

# Daemon mode runs where keeperd does: Linux and macOS. Each is read on its own and the
# reaches are joined (the Graph view, for one, is linked on macOS only).
TARGETS = {
    "linux": {"target_os": "linux", "target_family": "unix", "unix": True, "desktop": True,
              "debug_assertions": True, "target_vendor": "unknown"},
    "macos": {"target_os": "macos", "target_family": "unix", "unix": True, "desktop": True,
              "debug_assertions": True, "target_vendor": "apple"},
}


def cfg_true(expr, env):
    expr = expr.strip()
    m = re.fullmatch(r"(any|all|not)\s*\((.*)\)", expr, re.S)
    if m:
        parts, depth, cur = [], 0, ""
        for ch in m.group(2):
            if ch == "," and depth == 0:
                parts.append(cur)
                cur = ""
                continue
            depth += ch == "("
            depth -= ch == ")"
            cur += ch
        if cur.strip():
            parts.append(cur)
        values = [cfg_true(p, env) for p in parts]
        return {"any": any, "all": all}.get(m.group(1), lambda v: not v[0])(values)
    m = re.fullmatch(r'(\w+)\s*=\s*"([^"]*)"', expr)
    if m:
        key, value = m.groups()
        if key == "feature":
            return True
        return env.get(key) == value
    return bool(env.get(expr, False))


def drop_cfg_false(code, raw, env):
    """`code` with each item under a `#[cfg(…)]` false for `env` blanked (`#[cfg(test)]` too)."""
    for m in reversed(list(re.finditer(r"#\[cfg\(", code))):
        attr_end = match_close(code, m.end() - 1)
        expr = raw[m.end():attr_end - 1]
        if cfg_true(expr, env):
            continue
        # The item it guards: through `;`/`,` at depth 0, or a brace block at depth 0.
        j, depth, end = attr_end + 1, 0, None
        while j < len(code):
            ch = code[j]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
                if depth < 0:
                    end = j
                    break
            elif ch == "{" and depth == 0:
                end = match_close(code, j)
                if re.match(r"\s*else\b", code[end:]):
                    k = code.find("{", end)
                    end = match_close(code, k)
                break
            elif ch == "}" and depth == 0:
                end = j
                break
            elif ch in ";," and depth == 0:
                end = j + 1
                break
            j += 1
        code = blank(code, m.start(), end if end is not None else len(code))
    return code


# --------------------------------------------------------------- reading

OWED_NOTE = re.compile(r"//[^\n]*?\bowed \(D-\d+\)")
FN = re.compile(r"\bfn\s+([A-Za-z_]\w*)\s*(?:<[^{;()]*>)?\s*\(")


class Fn:
    def __init__(self, module, name, line, body):
        self.module, self.name, self.line, self.body = module, name, line, body

    @property
    def key(self):
        return f"{self.module}::{self.name}"


def functions(module, code):
    found = []
    for m in FN.finditer(code):
        j = match_close(code, m.end() - 1)
        while j < len(code) and code[j] not in "{;":
            j += 1
        if j >= len(code) or code[j] == ";":
            continue
        end = match_close(code, j)
        found.append(Fn(module, m.group(1), code.count("\n", 0, m.start()) + 1, code[j + 1:end - 1]))
    return found


def imports(code):
    """Bare names a file takes from another of the crate's modules: name → module."""
    names = {}
    for m in re.finditer(r"\buse\s+crate::(\w+)::([^;]+);", code):
        module, rest = m.groups()
        rest = rest.strip()
        if rest.startswith("{"):
            items = rest.strip("{}").split(",")
        else:
            items = [rest]
        for item in items:
            item = item.strip()
            if re.fullmatch(r"[a-z_]\w*", item):
                names[item] = module
            elif m2 := re.fullmatch(r"([a-z_]\w*)\s+as\s+(\w+)", item):
                names[m2.group(2)] = (module, m2.group(1))
    return names


class Crate:
    def __init__(self, target="linux", src=SRC):
        self.target, self.src = target, src
        self.fns, self.imports, self.code, self.nested = {}, {}, {}, {}
        for path in sorted(src.glob("*.rs")):
            module = path.stem
            if module.endswith("_tests"):
                continue
            raw = path.read_text()
            code = strip(raw)
            # A daemon branch that says its answer is owed (`owed (D-5)`) keeps a token,
            # placed before the cfg pass so a comment in code false for this target goes too.
            for m in OWED_NOTE.finditer(raw):
                code = code[:m.start()] + "OWED" + code[m.start() + 4:]
            code = drop_cfg_false(code, raw, TARGETS[target])
            self.code[module] = code
            self.imports[module] = imports(code)
            self.nested[module] = set(re.findall(r"\bmod\s+([a-z_]\w*)\s*\{", code))
            for f in functions(module, code):
                # Same name twice in one file (a free fn and an impl's): one node.
                if f.key in self.fns:
                    self.fns[f.key].body += "\n" + f.body
                else:
                    self.fns[f.key] = f
        self.modules = set(self.code)

    def resolve(self, module, path, name):
        segments = [s for s in path.split("::") if s] if path else []
        segments = [s for s in segments if s not in ("crate", "self", "super")]
        if segments:
            target = segments[-1]
            if target in ("Self",):
                target = module
            if target in self.modules:
                key = f"{target}::{name}"
                return key if key in self.fns else None
            # A module nested in this file (`mod linked { … }`): its functions are the file's.
            if target[:1].islower() and target in self.nested[module]:
                key = f"{module}::{name}"
                return key if key in self.fns else None
            return None
        key = f"{module}::{name}"
        if key in self.fns:
            return key
        imported = self.imports[module].get(name)
        if isinstance(imported, tuple):
            key = f"{imported[0]}::{imported[1]}"
        elif imported:
            key = f"{imported}::{name}"
        else:
            return None
        return key if key in self.fns else None

    def calls(self, module, text):
        found = []
        for m in re.finditer(r"(?<![\w.:])((?:(?:crate|self|super|Self|[a-z_]\w*)::)*)([a-z_]\w*)\b(\s*(?:::<[^()]*?>)?\s*\()?", text):
            path, name, paren = m.group(1), m.group(2), m.group(3)
            if (not path and not paren) or text[m.end():m.end() + 1] == "!":
                continue
            key = self.resolve(module, path, name)
            if key and key not in found:
                found.append(key)
        return found


# ---------------------------------------------------------- daemon path

POSITIVE = re.compile(r"(?<![\w!])(?:(?:crate::)?(?:hq_ipc::)?in_daemon_mode|(?:crate::)?(?:shell_mode::)?is_shell)\s*\(\s*\)")
NEGATED = re.compile(r"!\s*(?:(?:crate::)?(?:hq_ipc::)?in_daemon_mode|(?:crate::)?(?:shell_mode::)?is_shell)\s*\(\s*\)")
BUILDS = re.compile(r"(!\s*)?(?:(?:crate::)?hq_ipc::)?builds_here\s*\(")
RELAYED = re.compile(r"\brelayed(?:_stream)?!\s*\(")
IF = re.compile(r"\bif\s+")


def polarity(cond):
    """+1: the block runs in daemon mode, -1: it never does, 0: cannot tell, None: no marker."""
    terms = []
    for part in re.split(r"&&|\|\|", cond):
        # `builds_here(<mode>)` first: it is true embedded, whatever predicate it is given.
        if b := BUILDS.search(part):
            terms.append(+1 if b.group(1) else -1)
        elif NEGATED.search(part):
            terms.append(-1)
        elif POSITIVE.search(part):
            terms.append(+1)
        else:
            terms.append(None)
    marked = [t for t in terms if t is not None]
    if not marked:
        return None
    if len(terms) == 1:
        return marked[0]
    if "&&" in cond and "||" not in cond:
        return -1 if -1 in marked else 0
    if "||" in cond and "&&" not in cond:
        return +1 if +1 in marked else 0
    return 0


def branched(text):
    return bool(RELAYED.search(text)) or any(
        polarity(cond) is not None for _, cond, _ in ifs(text)
    )


def depth_at(text, i):
    """How many blocks are open at `i` (0: the function body's own statements)."""
    return text.count("{", 0, i) - text.count("}", 0, i)


def ifs(text, nested=False):
    """Each `if COND {` (not `if let`) among the body's own statements — or, `nested`, inside
    a block: (start, cond, index of `{`). An `if` in a closure, loop or another block does not
    decide whether the body's later statements run."""
    for m in IF.finditer(text):
        if re.match(r"let\b", text[m.end():]) or (depth_at(text, m.start()) != 0) != nested:
            continue
        j, depth = m.end(), 0
        while j < len(text):
            ch = text[j]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif ch == "{" and depth == 0:
                break
            elif ch == ";" and depth == 0:
                j = -1
                break
            j += 1
        if j < 0 or j >= len(text):
            continue
        yield m.start(), text[m.end():j], j


def returns(block):
    return bool(re.search(r"\breturn\b", block))


def prune_nested(text):
    """`text` with the embedded-only block of each marked `if` inside a block blanked: an
    `if in_daemon_mode() {…} else {…}` there keeps its `then`, an `if !…` its `else`. Its
    `return`, if any, leaves only that closure or block's caller, so nothing after is cut."""
    for start, cond, brace in sorted(ifs(text, nested=True), reverse=True):
        pol = polarity(cond)
        if pol not in (-1, 1):
            continue
        then_end = match_close(text, brace)
        if pol < 0:
            text = blank(text, brace + 1, then_end - 1)
        elif e := re.match(r"\s*else\s*\{", text[then_end:]):
            k = then_end + e.end() - 1
            text = blank(text, k + 1, match_close(text, k) - 1)
    return text


def daemon_path(text):
    """The part of a function body daemon mode runs."""
    return prune_nested(top_path(text))


def top_path(text):
    first = None
    for r in RELAYED.finditer(text):
        if depth_at(text, r.start()) == 0:
            first = ("relayed", r.start(), None, None)
            break
    for start, cond, brace in ifs(text):
        if first and start > first[1]:
            break
        pol = polarity(cond)
        if pol is None or pol == 0:
            continue
        first = ("if", start, pol, brace)
        break
    if not first:
        return text
    kind, start, pol, brace = first
    if kind == "relayed":
        return text[:start]
    then_end = match_close(text, brace)
    then_inner = text[brace + 1:then_end - 1]
    rest, else_inner = text[then_end:], ""
    if e := re.match(r"\s*else\s*", rest):
        k = e.end()
        if rest[k:k + 1] == "{":
            close = match_close(rest, k)
            else_inner, rest = rest[k + 1:close - 1], rest[close:]
        else:  # `else if …`: the chain stays with the else side
            close = k
            while close < len(rest) and rest[close] != "{":
                close += 1
            end = match_close(rest, close)
            while (e2 := re.match(r"\s*else\s*", rest[end:])):
                close = rest.find("{", end + e2.end())
                end = match_close(rest, close)
            else_inner, rest = rest[k:end], rest[end:]
    before = text[:start]
    if pol > 0:
        return before + "\n" + then_inner + ("" if returns(then_inner) else "\n" + top_path(rest))
    return before + "\n" + else_inner + "\n" + top_path(rest)


# ----------------------------------------------------------------- sinks

SINK_MODULES = {"notes_vault": "notes", "notes_files": "notes", "sessions_root": "zones"}
SINK_FNS = {
    "hq_ipc::service": "hq",
    "hq_ipc::daemon_refusal": "refuses",
    "hq_ipc::pair_refusal": "refuses",
    "files_drives::held": "drives",
    "files_drives::open": "drives",
    "files_drives::sessions_drive": "drives",
}
TEXT_SINKS = [
    ("hq_ipc", re.compile(r"(?<![\w.])HQ\s*\.\s*get\s*\("), "hq"),
    (None, re.compile(r"\bDAEMON_REFUSAL\b"), "refuses"),
    (None, re.compile(r"\bOWED\b"), "owed"),
    ("account_ipc", re.compile(r"(?<![\w.])RUNTIME\b"), "account"),
]


class Reach:
    def __init__(self, crate, inert=()):
        self.crate = crate
        self.memo, self.active, self.cut = {}, set(), False
        # Functions `[stays]` names: their reach is harmless in daemon mode, not followed.
        for key in inert:
            self.memo[key] = {}

    def intrinsic(self, f):
        if f.key in SINK_FNS:
            return SINK_FNS[f.key]
        return SINK_MODULES.get(f.module)

    def of_text(self, module, text, here):
        """class → shortest chain, for code of `module` run in daemon mode."""
        found = {}
        for mod, pattern, cls in TEXT_SINKS:
            if (mod is None or mod == module) and pattern.search(text):
                found.setdefault(cls, [here or f"{module} ({pattern.pattern})"])
        for callee in self.crate.calls(module, text):
            for cls, chain in self.of(callee).items():
                link = ([here] if here else []) + chain
                if cls not in found or len(link) < len(found[cls]):
                    found[cls] = link
        return found

    def of(self, key):
        if key in self.memo:
            return self.memo[key]
        if key in self.active:
            self.cut = True  # this answer is partial: whoever asked must not keep theirs
            return {}
        f = self.crate.fns[key]
        cls = self.intrinsic(f)
        if cls and not branched(f.body):
            self.memo[key] = {cls: [key]}
            return self.memo[key]
        self.active.add(key)
        outer, self.cut = self.cut, False
        found = self.of_text(f.module, daemon_path(f.body), key)
        self.active.discard(key)
        # A result computed while a cycle was cut is kept only by the cycle's head, which
        # saw every member; anything inside is computed again for its own callers.
        if not self.cut or not self.active:
            self.memo[key] = found
        self.cut = self.cut or outer
        return found


# ----------------------------------------------------------------- roots


def registered(crate):
    """Every desktop command: `module::name`, from the handler macro and the desktop list."""
    lib = crate.code["lib"]
    names = []
    start = lib.find("macro_rules! keeper_with_commands")
    for m in re.finditer(r"^\s*([a-z_][a-z0-9_]*)::([a-z_][a-z0-9_]*),\s*$", lib[start:], re.M):
        key = f"{m.group(1)}::{m.group(2)}"
        if key in crate.fns and key not in names:
            names.append(key)
    return names


def setup_roots(crate):
    """`setup`'s body as one root, and each `keeper-*://` protocol handler."""
    lib = crate.code["lib"]
    roots = {}
    m = re.search(r"\.setup\(\s*\|", lib)
    if m:
        brace = lib.find("{", m.end())
        roots["setup"] = lib[brace + 1:match_close(lib, brace) - 1]
    raw = (crate.src / "lib.rs").read_text()
    for m in re.finditer(r"register_asynchronous_uri_scheme_protocol\(", lib):
        end = match_close(lib, m.end() - 1)
        handler = re.search(r"\b(\w+_protocol)::handle\b", lib[m.end():end])
        literal = re.search(r'"([^"]+)"', raw[m.end():end])
        name = handler.group(1) if handler else literal.group(1) if literal else f"offset{m.start()}"
        roots[f"protocol:{name}"] = lib[m.end():end - 1]
    return roots


def reaches(inert=(), src=None):
    """`root:class` → chain, for every root that reaches a sink in daemon mode on any target."""
    src = src or SRC
    out, commands = {}, 0
    crates = [Crate(target, src) for target in TARGETS]
    unknown = [key for key in inert if all(key not in crate.fns for crate in crates)]
    if unknown:
        raise ValueError(f"[stays] names no such function: {', '.join(unknown)}")
    for crate in crates:
        found, count = reaches_on(crate, inert)
        commands = max(commands, count)
        for key, chain in found.items():
            if key not in out or len(chain) < len(out[key]):
                out[key] = chain
    return out, commands


def reaches_on(crate, inert):
    reach = Reach(crate, inert)
    out = {}
    for key in registered(crate):
        name = key.split("::")[1]
        for cls, chain in reach.of(key).items():
            out[f"{name}:{cls}"] = chain
    for root, text in setup_roots(crate).items():
        if root == "setup":
            # One root per task setup starts, so each is listed (and fixed) on its own.
            for callee in crate.calls("lib", daemon_path(text)):
                for cls, chain in reach.of(callee).items():
                    out[f"setup:{callee}:{cls}"] = chain
        else:
            for cls, chain in reach.of_text("lib", daemon_path(text), root).items():
                out[f"{root}:{cls}"] = chain
    return out, len(registered(crate))


# ------------------------------------------------------------------ main


E2E_KEYS = ("notes", "capture", "files", "sessions", "graph", "agents", "jobs", "settings", "log")


def load(path=None):
    data = tomllib.loads((path or EXPECTED).read_text())
    stays = data.get("stays", {})
    stories = {s: list(data.get(s, [])) for s in STORIES}
    e2e = data.get("e2e", {})
    unknown = sorted(set(data) - {"stays", "e2e", *STORIES})
    if unknown:
        raise ValueError(f"unknown tables or keys: {', '.join(unknown)}")
    bad = sorted(k for k in e2e if k not in E2E_KEYS)
    if bad:
        raise ValueError(f"[e2e] names no tab shell_e2e.rs reads: {', '.join(bad)}")
    return stays, stories, e2e


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--strict", action="store_true", help="fail on every reach a story still lists")
    parser.add_argument("--list", action="store_true", help="print every reach and its chain")
    args = parser.parse_args(argv)

    try:
        stays, stories, e2e = load()
    except ValueError as error:
        print(f"check:pure-client: {error}", file=sys.stderr)
        return 1
    inert = [key for key in stays if "::" in key and key.count(":") == 2]
    stays = {key: why for key, why in stays.items() if key not in inert}
    try:
        found, commands = reaches(inert=inert)
    except ValueError as error:
        print(f"check:pure-client: {error}", file=sys.stderr)
        return 1
    if commands < MIN_COMMANDS:
        print(f"check:pure-client: read only {commands} commands from lib.rs", file=sys.stderr)
        return 1
    owner = {}
    for story, keys in stories.items():
        for key in keys:
            if key in owner or key in stays:
                print(f"check:pure-client: {key} is listed twice", file=sys.stderr)
                return 1
            owner[key] = story

    if args.list:
        for key in sorted(found):
            tag = "stays" if key in stays else owner.get(key, "NEW")
            print(f"{tag:5} {key}  <- {' -> '.join(found[key])}")

    problems = []
    for key in sorted(found):
        if key in stays:
            continue
        if key in owner and not args.strict:
            continue
        chain = " -> ".join(found[key])
        why = f"(listed for {owner[key]})" if key in owner else "(not listed)"
        problems.append(f"  {key} {why}: {chain}")
    stale = sorted(k for k in list(owner) + list(stays) if k not in found)

    if problems:
        print("check:pure-client: in daemon mode the window reaches what keeperd owns:", file=sys.stderr)
        print("\n".join(problems), file=sys.stderr)
    if stale:
        print(
            "check:pure-client: listed in scripts/check-pure-client.toml but no longer reached "
            "(delete the line):\n" + "\n".join(f"  {k}" for k in stale),
            file=sys.stderr,
        )
    if args.strict and e2e:
        problems.append("  [e2e] still lists " + ", ".join(f"{k} ({v})" for k, v in sorted(e2e.items())))
        print("check:pure-client: shell_e2e.rs still expects tabs to differ:\n" + problems[-1],
              file=sys.stderr)
    if problems or stale:
        return 1
    left = sum(1 for k in owner if k in found)
    print(f"check:pure-client: {commands} commands, {len(found)} reaches: {len(stays)} stay in the window "
          f"({len(inert)} functions not followed), {left} listed for "
          f"{', '.join(f'{s} ({len(stories[s])})' for s in STORIES if stories[s]) or 'no story'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
