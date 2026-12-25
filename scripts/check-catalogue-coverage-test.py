#!/usr/bin/env python3
"""Self-test of scripts/check-catalogue-coverage.py (MA-G11; story 123.7-AC1).

Each case is a throwaway Cargo workspace under a temporary directory, resolved by real cargo
(path dependencies only, nothing fetched): a `keeper-runtime-api`, a `keeper-done-api` whose
`catalogue` feature declares its operations, and a `keeper-scratch-api` declared a contract
with no catalogue. The unmutated tree is checked last.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
GUARD = ROOT / "scripts/check-catalogue-coverage.py"

DONE_LIB = """pub const MODULE: &str = "done";
#[cfg(feature = "catalogue")]
pub static OPERATIONS: &[keeper_runtime_api::OperationSpec] = &[keeper_runtime_api::OperationSpec];
"""
ON_LIST = '{"operations": [{"id": "done.x"}]}'


def crate(base, name, manifest_tail="", lib=""):
    directory = base / name
    (directory / "src").mkdir(parents=True)
    (directory / "Cargo.toml").write_text(
        f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n{manifest_tail}')
    (directory / "src/lib.rs").write_text(lib)


def workspace(base, done_default=False):
    (base / "Cargo.toml").write_text(
        '[workspace]\nresolver = "2"\n'
        'members = ["keeper-runtime-api", "keeper-done-api", "keeper-scratch-api"]\n')
    crate(base, "keeper-runtime-api", lib="pub struct OperationSpec;\n")
    default = '\ndefault = ["catalogue"]' if done_default else ""
    crate(base, "keeper-done-api",
          '\n[dependencies]\nkeeper-runtime-api = { path = "../keeper-runtime-api", '
          f'optional = true }}\n\n[features]\ncatalogue = ["dep:keeper-runtime-api"]{default}\n',
          DONE_LIB)
    crate(base, "keeper-scratch-api")
    roles = {name: "contract" for name in
             ("keeper-runtime-api", "keeper-done-api", "keeper-scratch-api")}
    (base / "roles.json").write_text(json.dumps(roles))
    modules_dir = base / "modules"
    modules_dir.mkdir(parents=True, exist_ok=True)
    (modules_dir / "done.json").write_text(ON_LIST)


def run(label, base, pending, expected=None):
    (base / "pending.toml").write_text(pending)
    env = dict(os.environ,
               KEEPER_CATALOGUE_MANIFEST=str(base / "Cargo.toml"),
               KEEPER_CATALOGUE_ROLES=str(base / "roles.json"),
               KEEPER_CATALOGUE_PENDING=str(base / "pending.toml"),
               KEEPER_CATALOGUE_SNAPSHOT=str(base / "modules"))
    result = subprocess.run([sys.executable, str(GUARD)], env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    print(f"=== {label}: exit {result.returncode} ===\n{result.stdout}", flush=True)
    if expected is None:
        assert result.returncode == 0, label
    else:
        assert result.returncode != 0 and expected in result.stdout, label


SCRATCH_PENDING = '[[pending]]\ncrate = "keeper-scratch-api"\nrung = "a later rung"\n'

with tempfile.TemporaryDirectory(prefix="catalogue-coverage-") as tmp:
    base = Path(tmp)
    workspace(base)
    run("a contract with no catalogue RED, named", base, "",
        "keeper-scratch-api: a module contract crate with no catalogue")
    run("the same crate on the pending list GREEN", base, SCRATCH_PENDING)
    run("a pending entry without its rung RED", base,
        '[[pending]]\ncrate = "keeper-scratch-api"\n', "names the rung")
    run("a pending entry for a crate that has a catalogue RED", base,
        SCRATCH_PENDING + '[[pending]]\ncrate = "keeper-done-api"\nrung = "done"\n',
        "keeper-done-api: has a catalogue now")
    run("a pending entry for no contract crate RED", base,
        SCRATCH_PENDING + '[[pending]]\ncrate = "keeper-gone-api"\nrung = "x"\n',
        "keeper-gone-api: pending.toml lists a crate")
    run("covered by a crate with a catalogue GREEN", base,
        '[[covered]]\ncrate = "keeper-scratch-api"\nby = "keeper-done-api"\n')

    # Review 123.7 note 1: the three dodges.
    lib = base / "keeper-done-api/src/lib.rs"
    no_catalogue = "keeper-done-api: a module contract crate with no catalogue"
    lib.write_text(DONE_LIB.replace("= &[keeper_runtime_api::OperationSpec]", "= &[ ]"))
    run("an empty OPERATIONS RED", base, SCRATCH_PENDING, no_catalogue)
    lib.write_text('pub const MODULE: &str = "done";\n'
                   "// pub static OPERATIONS: &[keeper_runtime_api::OperationSpec] = "
                   "&[keeper_runtime_api::OperationSpec];\n"
                   "/* pub static OPERATIONS: &[keeper_runtime_api::OperationSpec] =\n"
                   "   &[keeper_runtime_api::OperationSpec]; */\n"
                   "pub const NOTE: &str = \"// not a comment\";\n")
    run("OPERATIONS only in comments RED", base, SCRATCH_PENDING, no_catalogue)
    lib.write_text(DONE_LIB.replace('pub const MODULE: &str = "done";\n', ""))
    run("a catalogue naming no module RED", base, SCRATCH_PENDING, "names no module")
    lib.write_text(DONE_LIB)
    run("the catalogue back GREEN", base, SCRATCH_PENDING)
    (base / "modules/done.json").unlink()
    (base / "modules/other.json").write_text('{"operations": [{"id": "other.x"}]}')
    run("a catalogued module missing from keeper-cli's list RED", base, SCRATCH_PENDING,
        "keeper-done-api: module 'done' is not on keeper-cli's list")
    (base / "modules/other.json").unlink()
    (base / "modules/done.json").write_text(ON_LIST)
    roles = json.loads((base / "roles.json").read_text())
    roles["keeper-done-api"] = "port"
    (base / "roles.json").write_text(json.dumps(roles))
    run("a crate declared port that exposes operations RED", base, SCRATCH_PENDING,
        "keeper-done-api: exposes operations, but is a 'port' crate")

with tempfile.TemporaryDirectory(prefix="catalogue-coverage-") as tmp:
    base = Path(tmp)
    workspace(base, done_default=True)
    run("a catalogue in the default features RED", base, SCRATCH_PENDING, "keeper-done-api")

result = subprocess.run([sys.executable, str(GUARD)], text=True,
                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
print(f"=== the unmutated tree: exit {result.returncode} ===\n{result.stdout}", flush=True)
assert result.returncode == 0, "the unmutated tree"
print("catalogue coverage self-test passed")
