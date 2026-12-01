#!/usr/bin/env python3
"""MA-G11: every module's contract crate exports its catalogue, or waits for it on the
pending list (story 123.7; SR-20, DR-14).

A workspace member declared `contract` in scripts/module-roles.json has a catalogue when a
source file of its crate declares a non-empty `pub static OPERATIONS: &[OperationSpec] = &[…]`
outside comments and the crate depends on keeper-runtime-api: unconditionally (a catalogue
crate of its own, as keeper-graph-api is) or as an optional dependency that only its
`catalogue` feature enables, never a default feature. keeper-runtime-api itself is the
catalogue's own contract.

Any other contract crate fails, named, unless catalogue/pending.toml lists it: `[[pending]]`
with the rung that will add its catalogue, or `[[covered]]` by a crate that has one. A pending
entry whose crate has a catalogue fails (the list only shrinks), and so does an entry naming
no contract crate of the workspace.

A member of any other role whose source exposes operations (a `pub static` or `pub const` slice
of `OperationSpec`) fails: a module's catalogue is a contract crate's, whatever role its crate
is given. A crate with a catalogue names its module (`pub const MODULE: &str`), and that
module's operations are on keeper-cli's list: catalogue/snapshot.json, which keeper-cli's test
`the_snapshot_is_the_catalogue` holds equal to the list `compose::modules` builds.

DR-14: a contract crate whose catalogue is optional resolves, with its default features, no
keeper-runtime-api and no schemars (`cargo tree -p <crate> -e normal,build`), so keeper-hq,
which pins some of these crates, builds none of it.

KEEPER_CATALOGUE_MANIFEST, KEEPER_CATALOGUE_ROLES, KEEPER_CATALOGUE_PENDING and
KEEPER_CATALOGUE_SNAPSHOT select fixtures (scripts/check-catalogue-coverage-test.py). A failed
cargo command never prints 'passed'.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = Path(os.environ.get("KEEPER_CATALOGUE_MANIFEST", ROOT / "src-tauri/Cargo.toml"))
ROLES = Path(os.environ.get("KEEPER_CATALOGUE_ROLES", ROOT / "scripts/module-roles.json"))
PENDING = Path(os.environ.get("KEEPER_CATALOGUE_PENDING", ROOT / "catalogue/pending.toml"))
SNAPSHOT = Path(os.environ.get("KEEPER_CATALOGUE_SNAPSHOT", ROOT / "catalogue/snapshot.json"))
RUNTIME_API = "keeper-runtime-api"
LEAN_FORBIDDEN = (RUNTIME_API, "schemars")
SPEC_SLICE = r"&\s*(?:'static\s+)?\[\s*(?:keeper_runtime_api::)?OperationSpec\s*\]"
# The catalogue: declared, and holding at least one operation.
OPERATIONS = re.compile(r"pub\s+static\s+OPERATIONS\s*:\s*" + SPEC_SLICE + r"\s*=\s*&\s*\[\s*[^\]\s]")
# Any exposed slice of operations, whatever its name.
EXPOSED = re.compile(r"pub\s+(?:static|const)\s+\w+\s*:\s*" + SPEC_SLICE)
MODULE = re.compile(r"pub\s+const\s+MODULE\s*:\s*&\s*(?:'static\s+)?str\s*=\s*\"([^\"]+)\"")
# A string or char literal (kept) or a comment (dropped).
TOKENS = re.compile(r"\"(?:\\.|[^\"\\])*\"|'(?:\\.|[^'\\])'|//[^\n]*|/\*.*?\*/", re.S)


def cargo(*args):
    result = subprocess.run(["cargo", *args, "--manifest-path", str(MANIFEST)],
                            text=True, stdout=subprocess.PIPE)
    if result.returncode:
        raise SystemExit(f"cargo {' '.join(args)} failed ({result.returncode})")
    return result.stdout


def code(path):
    """`path`'s source with its comments dropped and its literals kept."""
    return TOKENS.sub(lambda m: " " if m.group(0)[0] == "/" else m.group(0),
                      path.read_text(encoding="utf-8"))


def sources(package):
    src = Path(package["manifest_path"]).parent / "src"
    return [code(path) for path in sorted(src.rglob("*.rs"))]


def declares_operations(package):
    return any(OPERATIONS.search(text) for text in sources(package))


def exposes_operations(package):
    return any(EXPOSED.search(text) for text in sources(package))


def module_of(package):
    return next((m.group(1) for text in sources(package) if (m := MODULE.search(text))), None)


def runtime_edge(package):
    """'always', 'catalogue' (optional, enabled by `catalogue` only), 'misplaced' or None."""
    edges = [d for d in package["dependencies"]
             if d["name"] == RUNTIME_API and d["kind"] in (None, "build")]
    if not edges:
        return None
    if any(not d["optional"] for d in edges):
        return "always"
    features = package["features"]
    enablers = sorted(f for f, items in features.items()
                      if f"dep:{RUNTIME_API}" in items or RUNTIME_API in items)
    if enablers != ["catalogue"] or "catalogue" in features.get("default", []):
        return "misplaced"
    return "catalogue"


def lean(name):
    out = cargo("tree", "-p", name, "-e", "normal,build", "--prefix", "none")
    found = {m.group(1) for line in out.splitlines()
             if (m := re.match(r"^(\S+) v\S+", line))}
    return sorted(found.intersection(LEAN_FORBIDDEN))


roles = json.loads(ROLES.read_text())
pending = tomllib.loads(PENDING.read_text()) if PENDING.exists() else {}
metadata = json.loads(cargo("metadata", "--no-deps", "--format-version", "1"))
member_ids = set(metadata["workspace_members"])
packages = {p["name"]: p for p in metadata["packages"] if p["id"] in member_ids}
contracts = sorted(n for n in packages if roles.get(n) == "contract" and n != RUNTIME_API)

errors = []
has_catalogue = {}
for name in contracts:
    package = packages[name]
    edge = runtime_edge(package)
    if edge == "misplaced":
        errors.append(f"{name}: keeper-runtime-api must be enabled by the `catalogue` feature "
                      "alone, never by default (DR-14)")
    has_catalogue[name] = edge in ("always", "catalogue") and declares_operations(package)

for name in sorted(packages):
    if roles.get(name) != "contract" and exposes_operations(packages[name]):
        errors.append(f"{name}: exposes operations, but is a {roles.get(name)!r} crate; a module's "
                      "catalogue is its contract crate's (MA-G11)")

on_list = {op["id"].split(".", 1)[0]
           for op in json.loads(SNAPSHOT.read_text()).get("operations", [])}
for name in contracts:
    if not has_catalogue[name]:
        continue
    module = module_of(packages[name])
    if module is None:
        errors.append(f"{name}: has a catalogue but names no module (`pub const MODULE: &str`)")
    elif module not in on_list:
        errors.append(f"{name}: module {module!r} is not on keeper-cli's list "
                      f"({SNAPSHOT.name}, compose::modules) (MA-G11)")

listed = {}
for table in ("pending", "covered"):
    for entry in pending.get(table, []):
        crate = entry.get("crate", "")
        if crate in listed:
            errors.append(f"{crate}: listed twice in {PENDING.name}")
        listed[crate] = (table, entry)
        if crate not in contracts:
            errors.append(f"{crate}: {PENDING.name} lists a crate that is no contract crate "
                          "of the workspace")
            continue
        if has_catalogue[crate]:
            errors.append(f"{crate}: has a catalogue now; remove it from {PENDING.name}")
        if table == "pending" and not str(entry.get("rung", "")).strip():
            errors.append(f"{crate}: a pending entry names the rung that will add its catalogue")
        if table == "covered" and not has_catalogue.get(entry.get("by", ""), False):
            errors.append(f"{crate}: covered by {entry.get('by')!r}, which has no catalogue")

for name in contracts:
    if not has_catalogue[name] and name not in listed:
        errors.append(f"{name}: a module contract crate with no catalogue under its `catalogue` "
                      f"feature, and not on {PENDING.name} (MA-G11)")

for name in contracts:
    if runtime_edge(packages[name]) != "always":
        if leaked := lean(name):
            errors.append(f"{name}: its default features resolve {', '.join(leaked)} (DR-14)")

if errors:
    raise SystemExit("\n".join(errors))
print(f"catalogue coverage passed ({len(contracts)} contract crates, "
      f"{sum(has_catalogue.values())} with a catalogue, {len(listed)} listed)")
