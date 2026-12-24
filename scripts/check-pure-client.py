#!/usr/bin/env python3
"""The window is a pure client of keeperd (keeper 0.14.1, epic-daemon-pure-client S5).

In daemon mode keeper's window builds no Hq and holds no drive, notes vault, session zone
or organisation account runtime: keeperd owns them, and the window only asks. This gate
reads every `.rs` under `src-tauri/crates/keeper/src` and follows, from every root the
window runs —

- each command `lib.rs` registers (its one handler macro and the desktop list spliced in),
- `setup`'s body and the tasks it starts, the window and run event handlers,
- each `keeper-*://` protocol handler,

— the path daemon mode takes. A function's daemon path is its body minus what only embedded
mode runs: after a `relayed!`/`relayed_stream!` among the body's own statements, nothing;
of an `if in_daemon_mode() { … } else { … }` (or `is_shell()`, `!builds_here(<mode>)`),
the `then` side, and what follows it unless that side ends in a `return`; of an
`if !in_daemon_mode()`, the `else` side and what follows unless it ends in a `return`. Only
those shapes (and a flat `&&`/`||` chain of them with mode-free terms) are read; any other
condition naming the mode keeps both sides and what follows. A marked `if` inside a closure
or another block keeps its daemon side and cuts nothing after it.

Calls followed: `module::f`, a bare `f` of the file or one it imports, a function passed as
a value, `Type::f` and `Self::f`, and — for every crate type named in the body, the
function's signature, its own type's fields or what the functions it calls return — that
type's methods the body calls by name (`.f(`) and all its trait methods (a trait object, a
generic, `Drop`). A `static`'s initializer (`LazyLock`, `OnceLock`) is followed where the
static is named. A root reaches a
sink when a function on its path, transitively, is one of:

- `hq`: `hq_ipc::service()` or `HQ.get()` (the window's Hq),
- `drives`: `files_drives::held`, `::open`, `::sessions_drive`,
- `notes`: any function of `notes_vault.rs`, `notes_files.rs` or `notes_nodes.rs`,
- `zones`: any function of `sessions_root.rs`,
- `account`: an `account_ipc.rs` function on the organisation account's `RUNTIME`,
- `refuses`: `daemon_refusal()`, `pair_refusal()` or `DAEMON_REFUSAL` (it refuses in daemon mode),
- `owed`: a daemon branch whose comment says its answer is owed (`owed (D-5)`),

unless that function has a daemon branch of its own, whose daemon path is then followed
instead. Each reach is `root:class`. A function no root reaches along a daemon path, in any
reading, whose own daemon path reaches a sink is a root of its own, `fn:<function>:class`, so
a callback the reading cannot resolve does not escape by being unresolved.

It passes when the reaches are exactly the ones `check-pure-client.toml` lists: under
`[stays]` with the reason it stays in the window, or under a story (`S1`…`S4`) that removes
it. A listed reach that no longer happens fails too, so each story deletes its lines as it
lands. `--strict` fails on every reach a story still lists and on any `[e2e]` row (the
epic's end state). `--list` prints each reach and its shortest chain.

The crate is read for Linux and macOS, x86_64 and aarch64, debug and release; a `cfg`
predicate this reading does not know fails the gate.

This is a regex heuristic over Rust source, not a compiler: it finds what keeper's window
still reaches and keeps the list honest as stories land, but it proves nothing. A method on
a value whose type no text near the call names, a macro's expansion, or a daemon branch that
answers empty without saying it is owed passes here. The proof is the paired run of
`keeperd/tests/shell_e2e.rs` (`the_window_answers_every_tab_as_embedded_mode` with
`KEEPER_SHELL_E2E_HQ_*`), which compares what every tab answers in both modes.
"""
import argparse
import itertools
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

# Daemon mode runs where keeperd does: Linux and macOS. Each reading is its own and the
# reaches are joined (the Graph view, for one, is linked on macOS only).
TARGETS = {
    f"{os}-{arch}-{profile}": {
        "target_os": os,
        "target_family": "unix",
        "target_arch": arch,
        "target_vendor": "apple" if os == "macos" else "unknown",
        "target_env": "" if os == "macos" else "gnu",
        "target_pointer_width": "64",
        "unix": True,
        "windows": False,
        "desktop": True,
        "mobile": False,
        "test": False,
        "debug_assertions": profile == "debug",
        # Tauri's `dev`: a debug build without the custom protocol.
        "dev": profile == "debug",
        "feature": set(),  # keeper declares no features
    }
    for os, arch, profile in itertools.product(
        ("linux", "macos"), ("x86_64", "aarch64"), ("debug", "release")
    )
}


def cfg_true(expr, env):
    """`expr` under `env`; a predicate this reading does not know is a `ValueError`."""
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
        if m.group(1) == "not" and len(values) != 1:
            raise ValueError(f"cfg not() takes one predicate: {expr}")
        return {"any": any, "all": all}.get(m.group(1), lambda v: not v[0])(values)
    m = re.fullmatch(r'(\w+)\s*=\s*"([^"]*)"', expr)
    if m:
        key, value = m.groups()
        if key not in env:
            raise ValueError(f"unknown cfg predicate: {expr}")
        known = env[key]
        return value in known if isinstance(known, set) else known == value
    if expr not in env or isinstance(env[expr], (set, str)):
        raise ValueError(f"unknown cfg predicate: {expr}")
    return bool(env[expr])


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
IMPL = re.compile(r"\bimpl\b")
TYPE_DEF = re.compile(r"\b(?:struct|enum|trait|union|type)\s+([A-Z]\w*)")
STATIC = re.compile(r"\bstatic\s+(?:mut\s+)?([A-Z][A-Z0-9_]*)\s*:")


def last_type(path):
    """The type a path names: its last segment, generics and references stripped."""
    path = re.sub(r"<.*", "", path.strip())
    path = path.lstrip("&").replace("mut ", "").replace("dyn ", "").strip()
    return path.split("::")[-1].strip(), path.split("::")[:-1]


class Fn:
    def __init__(self, module, owner, name, line, body, owner_module=None, trait=None, sig=""):
        self.module, self.owner, self.name, self.line, self.body = module, owner, name, line, body
        self.sig = sig  # parameters and return type: the types it is handed and hands back
        self.owner_module = owner_module  # where `owner` is defined, when the reading knows
        self.trait = trait  # the trait this method implements, if any

    @property
    def key(self):
        return f"{self.module}::{self.owner}::{self.name}" if self.owner else f"{self.module}::{self.name}"


def impl_blocks(code):
    """Each `impl … {`: (start of `{`, end, implemented type's path, trait path or None)."""
    blocks = []
    for m in IMPL.finditer(code):
        j = m.end()
        # Skip `impl<…>` generics.
        rest = code[j:]
        if rest.lstrip().startswith("<"):
            k = j + rest.index("<")
            depth = 0
            while k < len(code):
                depth += code[k] == "<"
                depth -= code[k] == ">"
                k += 1
                if depth == 0:
                    break
            j = k
        brace = j
        while brace < len(code) and code[brace] not in "{;(":
            brace += 1
        if brace >= len(code) or code[brace] != "{":
            continue  # `impl Trait` in a signature, not a block
        head = re.sub(r"\bwhere\b.*", "", code[j:brace], flags=re.S).strip()
        if " for " in f" {head} ":
            trait, ty = re.split(r"\s+for\s+", head, maxsplit=1)
        else:
            trait, ty = None, head
        blocks.append((brace, match_close(code, brace), ty, trait))
    return blocks


def functions(module, code, blocks):
    found = []
    for m in FN.finditer(code):
        j = match_close(code, m.end() - 1)
        while j < len(code) and code[j] not in "{;":
            j += 1
        if j >= len(code) or code[j] == ";":
            continue
        end = match_close(code, j)
        owner, trait = None, None
        inner = [b for b in blocks if b[0] < m.start() < b[1]]
        if inner:
            brace, _, ty, tr = max(inner, key=lambda b: b[0])
            # A fn inside another fn's body inside the impl is that body's, not a method.
            outer_fn = [f for f in found if f[3] < m.start() < f[4] and f[3] > brace]
            if not outer_fn:
                owner, trait = ty, tr
        found.append((m.group(1), owner, code.count("\n", 0, m.start()) + 1, j, end, trait,
                      code[m.end() - 1:j]))
    out = []
    for name, owner, line, j, end, trait, sig in found:
        name_ty, path = last_type(owner) if owner else (None, [])
        out.append(Fn(module, name_ty, name, line, code[j + 1:end - 1],
                      owner_module=path[-1] if path and path[-1] not in ("crate", "self", "super") else None,
                      trait=last_type(trait)[0] if trait else None, sig=sig))
    return out


def imports(code, parent=None):
    """Names a file takes from another of the crate's modules: name → (module, name)."""
    names = {}
    for m in re.finditer(r"\buse\s+crate::([\w:]+?)::(\{[^;]*\}|\w+(?:\s+as\s+\w+)?)\s*;", code):
        module, rest = m.groups()
        module = module.split("::")[-1]
        items = rest.strip("{}").split(",") if rest.startswith("{") else [rest]
        for item in items:
            item = item.strip()
            if m2 := re.fullmatch(r"(\w+)\s+as\s+(\w+)", item):
                names[m2.group(2)] = (module, m2.group(1))
            elif re.fullmatch(r"\w+", item):
                names[item] = (module, item)
    for m in re.finditer(r"\buse\s+crate::(\w+)\s*;", code):
        names.setdefault(m.group(1), (m.group(1), None))
    if parent:
        for m in re.finditer(r"\buse\s+super::((?:[\w]+::)*)(\{[^;]*\}|\w+(?:\s+as\s+\w+)?)\s*;", code):
            prefix, rest = m.groups()
            segs = [s for s in prefix.split("::") if s]
            module = segs[-1] if segs else parent
            items = rest.strip("{}").split(",") if rest.startswith("{") else [rest]
            for item in items:
                item = item.strip()
                if m2 := re.fullmatch(r"(\w+)\s+as\s+(\w+)", item):
                    names[m2.group(2)] = (module, m2.group(1))
                elif re.fullmatch(r"\w+", item):
                    names[item] = (module, item)
    return names


def reexports(code):
    """`pub use sub::*;` / `pub use sub::{a, b as c};` in a module facade."""
    explicit, wildcards = {}, []
    for m in re.finditer(
        r"\bpub(?:\([^)]*\))?\s+use\s+(?:self::)?(\w+)::(\*|\{[^;]*\}|\w+(?:\s+as\s+\w+)?)\s*;",
        code,
    ):
        submod, rest = m.groups()
        if rest == "*":
            if submod not in wildcards:
                wildcards.append(submod)
            continue
        items = rest.strip("{}").split(",") if rest.startswith("{") else [rest]
        for item in items:
            item = item.strip()
            if m2 := re.fullmatch(r"(\w+)\s+as\s+(\w+)", item):
                explicit[m2.group(2)] = (submod, m2.group(1))
            elif re.fullmatch(r"\w+", item):
                explicit[item] = (submod, item)
    return explicit, wildcards


class Crate:
    def __init__(self, target="linux-x86_64-debug", src=None):
        self.target, self.src = target, src or SRC
        self.fns, self.imports, self.code, self.nested, self.external = {}, {}, {}, {}, {}
        self.parent, self.reexports = {}, {}
        self.fields = {}  # (module, type) → its field list
        self.types = {}  # type name → modules defining it
        self.methods = {}  # (defining module or None, type) → method keys
        self.statics = {}  # (module, NAME) → key
        for path in sorted(self.src.rglob("*.rs")):
            rel = path.relative_to(self.src).with_suffix("")
            parts = [p for p in rel.parts if p != "mod"]
            module = parts[-1] if parts else "lib"
            if any(p == "tests" or p.endswith("_tests") for p in parts):
                continue
            parent = parts[-2] if len(parts) >= 2 else ("lib" if module != "lib" else None)
            raw = path.read_text()
            code = strip(raw)
            # A daemon branch that says its answer is owed (`owed (D-5)`) keeps a token,
            # placed before the cfg pass so a comment in code false for this target goes too.
            for m in OWED_NOTE.finditer(raw):
                code = code[:m.start()] + "OWED" + code[m.start() + 4:]
            inner = re.search(r"#!\[cfg\((.*?)\)\]", raw)
            if inner and not cfg_true(inner.group(1), TARGETS[target]):
                continue
            code = drop_cfg_false(code, raw, TARGETS[target])
            if module in self.code:
                raise ValueError(f"two files read as module {module}: {path}")
            self.code[module] = code
            self.parent[module] = parent
            self.imports[module] = imports(code, parent=parent)
            self.reexports[module] = reexports(code)
            self.external[module] = external_names(code)
            self.nested[module] = set(re.findall(r"\bmod\s+([a-z_]\w*)\s*\{", code))
            for m in TYPE_DEF.finditer(code):
                self.types.setdefault(m.group(1), set()).add(module)
                # A struct's or enum's fields: the types its methods' `self.field` holds.
                k = m.end()
                while k < len(code) and code[k] not in "{;(":
                    k += 1
                if k < len(code) and code[k] in "{(":
                    self.fields[(module, m.group(1))] = code[k:match_close(code, k)]
            blocks = impl_blocks(code)
            for f in functions(module, code, blocks):
                if f.key in self.fns:  # the same name twice in one scope (cfg twins): one node
                    self.fns[f.key].body += "\n" + f.body
                else:
                    self.fns[f.key] = f
            for m in STATIC.finditer(code):
                eq = code.find("=", m.end())
                semi = eq
                depth = 0
                while semi < len(code):
                    ch = code[semi]
                    if ch in "([{":
                        depth += 1
                    elif ch in ")]}":
                        depth -= 1
                    elif ch == ";" and depth == 0:
                        break
                    semi += 1
                key = f"{module}::{m.group(1)}"
                self.statics[(module, m.group(1))] = key
                self.fns[key] = Fn(module, None, m.group(1), code.count("\n", 0, m.start()) + 1,
                                   code[eq + 1:semi])
        # A file is compiled only where a `mod` line that survives this reading declares it.
        declared = {"lib"}
        for code in self.code.values():
            declared.update(re.findall(r"\bmod\s+([a-z_]\w*)\s*;", code))
            for m in re.finditer(r"\bcommand_domains!\s*\(", code):
                end = match_close(code, m.end() - 1)
                declared.update(re.findall(r"\b([a-z_]\w*)\b", code[m.end():end - 1]))
        for module in set(self.code) - declared:
            del self.code[module]
            for key in [k for k, f in self.fns.items() if f.module == module]:
                del self.fns[key]
            self.statics = {k: v for k, v in self.statics.items() if k[0] != module}
        for name in list(self.types):
            self.types[name] &= set(self.code)
        self.modules = set(self.code)
        for f in self.fns.values():
            if f.owner:
                home = self.type_home(f.module, f.owner, f.owner_module)
                self.methods.setdefault((home, f.owner), []).append(f.key)

    def resolve_type_module(self, module, ty, _seen=None):
        """Follow `pub use` re-exports from `module` to the module that defines `ty`."""
        seen = set() if _seen is None else _seen
        if module in seen or module not in self.modules:
            return None
        seen.add(module)
        if module in self.types.get(ty, set()):
            return module
        explicit, wildcards = self.reexports.get(module, ({}, []))
        if ty in explicit:
            submod, orig = explicit[ty]
            if found := self.resolve_type_module(submod, orig, seen):
                return found
        for submod in wildcards:
            if found := self.resolve_type_module(submod, ty, seen):
                return found
        return None

    def type_home(self, module, ty, qualified=None):
        """The module that defines `ty` as `module` names it, or None when the reading
        cannot tell (then every crate type of that name is meant)."""
        if qualified in self.modules:
            return self.resolve_type_module(qualified, ty) or qualified
        homes = self.types.get(ty, set())
        if module not in homes and ty in self.external.get(module, set()) \
                and ty not in self.imports.get(module, {}):
            return "<external>"
        if module in homes:
            return module
        imported = self.imports.get(module, {}).get(ty)
        if imported:
            if imported[0] in homes:
                return imported[0]
            if found := self.resolve_type_module(imported[0], imported[1] or ty):
                return found
        return next(iter(homes)) if len(homes) == 1 else None

    def methods_of(self, module, ty, qualified=None):
        home = self.type_home(module, ty, qualified)
        if home == "<external>":
            return []
        keys = list(self.methods.get((home, ty), []))
        if home is None or (None, ty) in self.methods:
            for (h, t), ms in self.methods.items():
                if t == ty and (home is None or h is None):
                    keys.extend(ms)
        return keys

    def free(self, module, name, _seen=None):
        seen = set() if _seen is None else _seen
        if module in seen:
            return None
        seen.add(module)
        key = f"{module}::{name}"
        if key in self.fns and not self.fns[key].owner:
            return key
        explicit, wildcards = self.reexports.get(module, ({}, []))
        if name in explicit:
            submod, orig = explicit[name]
            if found := self.free(submod, orig, seen):
                return found
        for submod in wildcards:
            if found := self.free(submod, name, seen):
                return found
        return None

    def static_key(self, module, name, _seen=None):
        seen = set() if _seen is None else _seen
        if module in seen or module is None:
            return None
        seen.add(module)
        if (module, name) in self.statics:
            return self.statics[(module, name)]
        explicit, wildcards = self.reexports.get(module, ({}, []))
        if name in explicit:
            submod, orig = explicit[name]
            if found := self.static_key(submod, orig, seen):
                return found
        for submod in wildcards:
            if found := self.static_key(submod, name, seen):
                return found
        return None

    def calls(self, f, text):
        """Every crate function `text` of `f` may run."""
        module, found = f.module, []

        def add(keys):
            for key in keys:
                if key and key not in found and key != f.key:
                    found.append(key)

        # `a::b::f(`, `f(`, and paths to functions used as values.
        for m in re.finditer(r"(?<![\w.:])((?:(?:crate|self|super|[a-z_]\w*)::)*)([a-z_]\w*)\b(\s*(?:::<[^()]*?>)?\s*\()?", text):
            path, name, paren = m.group(1), m.group(2), m.group(3)
            if text[m.end():m.end() + 1] == "!":
                continue
            raw_segments = [s for s in path.split("::") if s]
            if raw_segments and raw_segments[0] not in ("crate", "self", "super") \
                    and raw_segments[0] not in self.modules and raw_segments[0] not in self.nested[module]:
                continue  # another crate's path
            segments = [s for s in raw_segments if s not in ("crate", "self", "super")]
            if segments:
                target = segments[-1]
                if target in self.modules:
                    add([self.free(target, name)])
                elif target in self.nested[module]:
                    add([self.free(module, name)])
                continue
            if raw_segments and raw_segments[-1] == "super":
                if parent := self.parent.get(module):
                    add([self.free(parent, name)])
                continue
            if not paren:
                continue
            if local := self.free(module, name):
                add([local])
            elif imported := self.imports[module].get(name):
                if imported[1]:
                    add([self.free(imported[0], imported[1])])
        # `Type::f` and `Self::f`.
        for m in re.finditer(r"(?<![\w.])((?:[a-z_]\w*::)*)([A-Z]\w*)\s*(?:::<[^()]*?>)?::([a-z_]\w*)", text):
            path, ty, name = m.groups()
            first = path.split("::")[0] if path else ""
            if first and first not in ("crate", "self", "super") and first not in self.modules:
                continue  # another crate's type
            if ty == "Self" and f.owner:
                ty, qualified = f.owner, f.owner_module
            else:
                qualified = [s for s in path.split("::") if s][-1] if path else None
            add(k for k in self.methods_of(module, ty, qualified) if k.endswith(f"::{name}"))
        # The crate types the text names (and the function's own): their trait methods run
        # where the reading cannot see the call (a trait object, a generic, `Drop`); their
        # other methods where the text calls one by name.
        # Types named in the text, the function's signature, its own type's fields and what
        # the functions it calls hand back: a receiver the text never names is one of these.
        named = [(module, f.owner, f.owner_module)] if f.owner else []
        typed = text + "\n" + f.sig
        if f.owner:
            home = self.type_home(module, f.owner, f.owner_module)
            typed += "\n" + self.fields.get((home, f.owner), "")
        for key in list(found):
            sig = self.fns[key].sig
            typed += "\n" + (sig[sig.index("->"):] if "->" in sig else "")
        for m in re.finditer(r"(?<![\w])((?:[a-z_]\w*::)*)([A-Z][A-Za-z0-9]*[a-z][A-Za-z0-9]*)\b", typed):
            path, ty = m.groups()
            first = path.split("::")[0] if path else ""
            if first and first not in ("crate", "self", "super") and first not in self.modules:
                continue
            if ty in self.types:
                named.append((module, ty, [s for s in path.split("::") if s][-1] if path else None))
        dotted = set(re.findall(r"\.\s*([a-z_]\w*)\s*(?:::<[^()]*?>)?\s*\(", text))
        for mod, ty, qualified in named:
            for key in self.methods_of(mod, ty, qualified):
                g = self.fns[key]
                if g.trait or g.name in dotted:
                    add([key])
        # A function passed as a value (`.map(helper)`): the file's own or an imported crate fn.
        for m in re.finditer(r"[(,]\s*([a-z_]\w*)\s*(?=[),])", text):
            name = m.group(1)
            if local := self.free(module, name):
                add([local])
            elif imp := self.imports[module].get(name):
                add([self.free(imp[0], imp[1] or name)])
        # Statics named here: their initializer.
        for m in re.finditer(r"(?<![\w.])((?:[a-z_]\w*::)*)([A-Z][A-Z0-9_]+)\b", text):
            path, name = m.groups()
            segments = [s for s in path.split("::") if s]
            home = segments[-1] if segments and segments[-1] in self.modules else None
            if home is None:
                home = module if (module, name) in self.statics else None
            if home is None and (imp := self.imports[module].get(name)):
                home = imp[0]
            add([self.static_key(home, name)])
        return found


def external_names(code):
    """Names a file imports from another crate (`use tauri::Window;`): never a crate type."""
    names = set()
    for m in re.finditer(r"\buse\s+(?!crate\b|self\b|super\b)([\w:]+?)::(\{[^;]*\}|\w+(?:\s+as\s+\w+)?)\s*;", code):
        rest = m.group(2)
        for item in (rest.strip("{}").split(",") if rest.startswith("{") else [rest]):
            item = item.strip()
            if m2 := re.fullmatch(r"\w+\s+as\s+(\w+)", item):
                names.add(m2.group(1))
            elif re.fullmatch(r"\w+", item):
                names.add(item)
    return names


# ---------------------------------------------------------- daemon path

MARK = r"(?:(?:crate::)?(?:hq_ipc::)?in_daemon_mode|(?:crate::)?(?:shell_mode::)?is_shell)\s*\(\s*\)"
MARKED = re.compile(MARK)
RELAYED = re.compile(r"\brelayed(?:_stream)?!\s*\(")
IF = re.compile(r"\bif\s+")


def outer_parens(expr):
    """`expr` without parentheses that wrap all of it."""
    expr = expr.strip()
    while expr.startswith("(") and match_close(expr, 0) == len(expr):
        expr = expr[1:-1].strip()
    return expr


def split_top(expr, op):
    """`expr` split on `op` outside any parentheses or brackets."""
    parts, depth, last, i = [], 0, 0, 0
    while i < len(expr):
        ch = expr[i]
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif depth == 0 and expr.startswith(op, i):
            parts.append(expr[last:i])
            i += len(op)
            last = i
            continue
        i += 1
    parts.append(expr[last:])
    return parts


def mode_value(expr):
    """What `expr` is in daemon mode: +1 true, -1 false, 0 a shape this reading does not
    know, None an expression that does not name the mode (its value unknown)."""
    expr = outer_parens(expr)
    names_mode = MARKED.search(expr) or "builds_here" in expr
    if not names_mode:
        return None
    if expr.count("(") != expr.count(")"):
        return 0
    ands, ors = split_top(expr, "&&"), split_top(expr, "||")
    if len(ands) > 1 and len(ors) > 1:
        return 0  # `&&` and `||` at one level: precedence this reading does not weigh
    if len(ands) > 1 or len(ors) > 1:
        values = [mode_value(part) for part in (ands if len(ands) > 1 else ors)]
        if 0 in values:
            return 0
        if len(ands) > 1:
            return -1 if -1 in values else +1 if all(v == 1 for v in values) else 0
        return +1 if +1 in values else -1 if all(v == -1 for v in values) else 0
    if expr.startswith("!") and not expr.startswith("!="):
        inner = mode_value(expr[1:])
        return -inner if inner in (1, -1) else inner
    if re.fullmatch(MARK, expr):
        return +1
    m = re.fullmatch(r"(?:crate::)?(?:hq_ipc::)?builds_here\s*\((.*)\)", expr)
    if m and re.fullmatch(MARK, m.group(1).strip()):
        return -1  # `builds_here(daemon)` is true only embedded
    return 0


def polarity(cond):
    """+1: the block runs in daemon mode, -1: it never does, 0: a shape this reading does not
    know (both sides kept), None: the condition does not name the mode."""
    value = mode_value(" ".join(cond.split()))
    return value


def depth_at(text, i):
    """How many blocks are open at `i` (0: the function body's own statements)."""
    return text.count("{", 0, i) - text.count("}", 0, i)


def ifs(text, nested=False):
    """Each `if COND {` (not `if let`) among the body's own statements — or, `nested`, inside
    a block: (start, cond, index of `{`)."""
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
    """Whether the block's last statement among its own is an unconditional `return`."""
    stmts, depth, cur = [], 0, ""
    for i, ch in enumerate(block):
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        if ch == ";" and depth == 0:
            stmts.append(cur)
            cur = ""
            continue
        cur += ch
        # A block statement (`if … { }`, `for … { }`) ends at its brace unless it goes on.
        if ch == "}" and depth == 0 and not re.match(r"\s*(else\b|[.?),;]|$)", block[i + 1:]):
            stmts.append(cur)
            cur = ""
    stmts.append(cur)
    last = [s.strip() for s in stmts if s.strip()]
    return bool(last) and re.match(r"return\b", last[-1]) is not None


def else_of(text, then_end):
    """The `else` after a `then` block: (start, end) of what it runs — an `else { … }`'s
    inside, an `else if …` chain whole — and where the statement ends; or (None, then_end)."""
    e = re.match(r"\s*else\s*", text[then_end:])
    if not e:
        return None, then_end
    k = then_end + e.end()
    if text[k:k + 1] == "{":
        close = match_close(text, k)
        return (k + 1, close - 1), close
    # `else if …`: the chain, to the end of its last block.
    end = k
    while True:
        brace = text.find("{", end)
        end = match_close(text, brace)
        if not re.match(r"\s*else\b", text[end:]):
            return (k, end), end
        end += re.match(r"\s*else\s*", text[end:]).end()
        if text[end:end + 1] == "{":
            close = match_close(text, end)
            return (k, close), close


def prune_nested(text):
    """`text` with the embedded-only side of each marked `if` inside a block blanked. Its
    `return`, if any, leaves only that closure or block, so nothing after is cut."""
    for start, cond, brace in sorted(ifs(text, nested=True), reverse=True):
        pol = polarity(cond)
        if pol not in (-1, 1):
            continue
        then_end = match_close(text, brace)
        if pol < 0:
            text = blank(text, brace + 1, then_end - 1)
        else:
            span, _ = else_of(text, then_end)
            if span is not None:
                text = blank(text, *span)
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
        if pol in (None, 0):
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
    span, end = else_of(text, then_end)
    rest = text[end:]
    taken = then_inner if pol > 0 else (text[span[0]:span[1]] if span else "")
    tail = "" if returns(taken) else "\n" + top_path(rest)
    return text[:start] + "\n" + top_path(taken) + tail


# ----------------------------------------------------------------- sinks

SINK_MODULES = {"notes_vault": "notes", "notes_files": "notes", "notes_nodes": "notes", "sessions_root": "zones"}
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


def is_sink(f):
    return f.key in SINK_FNS or f.module in SINK_MODULES


class Reach:
    """Every function's reach in daemon mode, at once: each function's own sinks (a sink
    function with no daemon branch, a text sink on its daemon path) joined over the calls on
    its daemon path until nothing changes, keeping the shortest chain per class."""

    def __init__(self, crate, inert=()):
        self.crate = crate
        inert = set(inert)
        self.edges, reach = {}, {}
        for key, f in crate.fns.items():
            if key in inert:
                self.edges[key], reach[key] = [], {}
                continue
            cls = SINK_FNS.get(key) or SINK_MODULES.get(f.module)
            path = daemon_path(f.body)
            if cls and path == f.body:
                self.edges[key], reach[key] = [], {cls: [key]}
                continue
            reach[key] = self.text_sinks(f, path, key)
            self.edges[key] = crate.calls(f, path)
        changed = True
        while changed:
            changed = False
            for key, callees in self.edges.items():
                mine = reach[key]
                for callee in callees:
                    for cls, chain in reach[callee].items():
                        if cls not in mine or len(chain) + 1 < len(mine[cls]):
                            mine[cls] = [key] + chain
                            changed = True
        self.reach = reach

    @staticmethod
    def text_sinks(f, text, here):
        return {cls: [here] for mod, pattern, cls in TEXT_SINKS
                if (mod is None or mod == f.module) and pattern.search(text)}

    def of(self, key):
        return self.reach[key]

    def of_text(self, f, text, here):
        """class → shortest chain, for code of `f` run in daemon mode."""
        found = self.text_sinks(f, text, here)
        for callee in self.crate.calls(f, text):
            for cls, chain in self.reach[callee].items():
                if cls not in found or len(chain) + 1 < len(found[cls]):
                    found[cls] = [here] + chain
        return found


# ----------------------------------------------------------------- roots


def registered(crate):
    """Every desktop command: `module::name`, from `commands/*.rs` (or legacy `lib.rs` macro)."""
    names, missing = [], []
    cmd_dir = crate.src / "commands"
    sources = []
    if cmd_dir.is_dir():
        for path in sorted(cmd_dir.glob("*.rs")):
            if path.stem == "mod" or path.stem.endswith("_tests"):
                continue
            code = crate.code.get(path.stem)
            if code is None:
                continue
            file_sections = []
            for section in ("shared", "desktop"):
                for m in re.finditer(rf"\b{section}\s*:\s*\[", code):
                    end = match_close(code, m.end() - 1)
                    file_sections.append(code[m.end():end - 1])
            if not file_sections:
                raise ValueError(f"{crate.target}: {path.name} has no shared: or desktop: command list")
            sources.extend(file_sections)
        pattern = re.compile(r"\b(?:crate::)?([a-z_][a-z0-9_]*)::([a-z_][a-z0-9_]*)\b")
    else:
        lib = crate.code["lib"]
        start = lib.find("macro_rules! keeper_with_commands")
        if start < 0:
            raise ValueError("lib.rs has no keeper_with_commands handler macro")
        sources.append(lib[start:])
        pattern = re.compile(r"^\s*([a-z_][a-z0-9_]*)::([a-z_][a-z0-9_]*),\s*$", re.M)
    if not sources:
        raise ValueError("no registered command lists found in commands/*.rs or lib.rs")
    for text in sources:
        for m in pattern.finditer(text):
            key = f"{m.group(1)}::{m.group(2)}"
            resolved = crate.free(m.group(1), m.group(2))
            if resolved:
                if resolved not in names:
                    names.append(resolved)
            else:
                missing.append(key)
    if missing:
        raise ValueError(f"{crate.target}: registered handlers this reading cannot find: {', '.join(missing)}")
    return names


def closure_roots(crate):
    """`setup`'s body, the window and run event handlers, and each protocol handler."""
    lib = crate.code["lib"]
    raw = (crate.src / "lib.rs").read_text()
    roots = {}
    for name, method in (("setup", "setup"), ("event:window", "on_window_event"), ("event:run", "run")):
        for m in re.finditer(rf"\.{method}\(\s*(?:move\s*)?(?:\|([^|]*)\||([a-z_][\w:]*)\s*\))", lib):
            if m.group(2):  # a function passed by name
                key = crate.free("lib", m.group(2).split("::")[-1]) if "::" not in m.group(2) else \
                    crate.free(m.group(2).split("::")[-2], m.group(2).split("::")[-1])
                if key is None:
                    raise ValueError(f".{method}({m.group(2)}) names no function this reading finds")
                text = f"{m.group(2)}();"  # the root calls it, so it is reached
            else:
                rest = lib[m.end():]
                body = re.match(r"\s*(?:->[^{]*)?\{", rest)
                if body:
                    brace = m.end() + body.end() - 1
                    text = lib[brace + 1:match_close(lib, brace) - 1]
                else:  # an expression closure
                    text = lib[m.end():match_close(lib, m.end() - len(m.group(0)) + len(method) + 1) - 1]
            roots[name] = roots.get(name, "") + "\n" + text
    for m in re.finditer(r"register_asynchronous_uri_scheme_protocol\(", lib):
        end = match_close(lib, m.end() - 1)
        handler = re.search(r"\b(\w+_protocol)::handle\b", lib[m.end():end])
        literal = re.search(r'"([^"]+)"', raw[m.end():end])
        name = handler.group(1) if handler else literal.group(1) if literal else f"offset{m.start()}"
        roots[f"protocol:{name}"] = lib[m.end():end - 1]
    return roots


def reaches(inert=(), src=None):
    """`root:class` → chain, for every root that reaches a sink in daemon mode on any target."""
    out, commands = {}, 0
    crates, seen = [], set()
    for target in TARGETS:
        crate = Crate(target, src)
        fingerprint = hash(tuple(sorted(crate.code.items())))
        if fingerprint not in seen:  # a reading identical to another adds nothing
            seen.add(fingerprint)
            crates.append(crate)
    unknown = [key for key in inert if all(key not in crate.fns for crate in crates)]
    if unknown:
        raise ValueError(f"[stays] names no such function: {', '.join(unknown)}")
    orphans, reached = {}, set()
    for crate in crates:
        found, lost, seen_here, count = reaches_on(crate, inert)
        commands = max(commands, count)
        reached |= seen_here
        for key, chain in list(found.items()) + list(lost.items()):
            bucket = out if key in found else orphans
            if key not in bucket or len(chain) < len(bucket[key]):
                bucket[key] = chain
    # An orphan is one no root reaches in any reading.
    for key, chain in orphans.items():
        if key[len("fn:"):].rsplit(":", 1)[0] not in reached:
            out[key] = chain
    return out, commands


def reaches_on(crate, inert):
    reach = Reach(crate, inert)
    lib = Fn("lib", None, "<root>", 0, "")
    out = {}
    commands = registered(crate)
    for key in commands:
        name = key.split("::")[1]
        for cls, chain in reach.of(key).items():
            out[f"{name}:{cls}"] = chain
    roots = closure_roots(crate)
    # The process's own start (`run_with`): what it runs outside the closures above.
    run = crate.fns.get("lib::run_with")
    if run:
        text = run.body
        # Not the closures (roots of their own), nor the handler list (each command is one).
        for m in re.finditer(r"\.(?:setup|on_window_event|run|invoke_handler|register_asynchronous_uri_scheme_protocol)\(|\bkeeper_with_commands!\s*\(", text):
            text = blank(text, m.end(), match_close(text, m.end() - 1) - 1)
        for m in re.finditer(r"\bmacro_rules!\s*\w+\s*\{", text):
            text = blank(text, m.end(), match_close(text, m.end() - 1) - 1)
        for callee in crate.calls(run, daemon_path(text)):
            for cls, chain in reach.of(callee).items():
                out[f"run:{callee}:{cls}"] = chain
        roots["run"] = text
    for root, text in roots.items():
        if root == "run":
            continue
        if root == "setup":
            # One root per task setup starts, so each is listed (and fixed) on its own.
            for callee in crate.calls(lib, daemon_path(text)):
                for cls, chain in reach.of(callee).items():
                    out[f"setup:{callee}:{cls}"] = chain
        else:
            for cls, chain in reach.of_text(lib, daemon_path(text), root).items():
                out[f"{root}:{cls}"] = chain
    # What no root reaches in any mode is a callback this reading did not resolve: a root of
    # its own when its daemon path reaches a sink.
    # Walked along daemon paths only: a caller only embedded mode runs must not hide one.
    seen, todo = set(), list(commands)
    for text in roots.values():
        todo.extend(crate.calls(lib, daemon_path(text)))
    while todo:
        key = todo.pop()
        if key in seen:
            continue
        seen.add(key)
        todo.extend(reach.edges.get(key, []))
    orphans = {}
    for key, f in sorted(crate.fns.items()):
        if key in seen or key in inert or is_sink(f) or key in ("lib::run", "lib::run_with"):
            continue
        if f.name == "main" or not f.body.strip():
            continue
        for cls, chain in reach.of(key).items():
            orphans[f"fn:{key}:{cls}"] = chain
    return out, orphans, seen, len(commands)


# ------------------------------------------------------------------ main

E2E_KEYS = ("notes", "capture", "files", "graph", "agents", "jobs", "settings", "log")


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
        # A `[stays]` key that is a function is not followed; any other is a reach.
        probe = Crate(next(iter(TARGETS)), SRC)
        inert = [key for key in stays if key in probe.fns or re.fullmatch(r"[\w]+(::[\w]+)+", key)]
        stays = {key: why for key, why in stays.items() if key not in inert}
        found, commands = reaches(inert=inert)
    except ValueError as error:
        print(f"check:pure-client: {error}", file=sys.stderr)
        return 1
    if commands < MIN_COMMANDS:
        print(f"check:pure-client: read only {commands} commands from src/commands/", file=sys.stderr)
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
