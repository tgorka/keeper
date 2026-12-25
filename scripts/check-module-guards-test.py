#!/usr/bin/env python3
"""On-disk acceptance tests. --ci runs the complete CI guard suite per case.

Fixtures use real Cargo resolution, never mocked metadata or tree output.
Core-frozen cases run against an isolated temporary tree so parallel test runs
never mutate or race on src-tauri/crates/keeper-core/src/lib.rs.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
CI = argparse.ArgumentParser()
CI.add_argument("--ci", action="store_true")
ARGS = CI.parse_args()


def run(label, guard, expected=None, env=None, scripts_dir=SCRIPTS, cwd=ROOT):
    command = (["bash", str(scripts_dir / "check-crate-graph.sh")] if ARGS.ci else
               [sys.executable, str(scripts_dir / guard)])
    result = subprocess.run(command, cwd=cwd, env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    print(f"=== {label}: exit {result.returncode} ===\n{result.stdout}", flush=True)
    if expected is None:
        assert result.returncode == 0, label
    else:
        assert result.returncode != 0 and expected in result.stdout, label


def stop(number, _frame):
    raise SystemExit(128 + number)


for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
    signal.signal(number, stop)

with tempfile.TemporaryDirectory(prefix="keeper-core-frozen-") as temporary:
    temp_root = Path(temporary)
    for entry in ROOT.iterdir():
        if entry.name not in {"scripts", "src-tauri"}:
            (temp_root / entry.name).symlink_to(entry)

    temp_scripts = temp_root / "scripts"
    temp_scripts.mkdir()
    for entry in SCRIPTS.iterdir():
        if entry.name in {"check-core-frozen.py", "check-crate-graph.sh"}:
            shutil.copy2(entry, temp_scripts / entry.name)
        else:
            (temp_scripts / entry.name).symlink_to(entry)

    temp_tauri = temp_root / "src-tauri"
    temp_tauri.mkdir()
    for entry in (ROOT / "src-tauri").iterdir():
        if entry.name != "crates":
            (temp_tauri / entry.name).symlink_to(entry)

    temp_crates = temp_tauri / "crates"
    temp_crates.mkdir()
    for entry in (ROOT / "src-tauri/crates").iterdir():
        if entry.name != "keeper-core":
            (temp_crates / entry.name).symlink_to(entry)

    temp_keeper_core = temp_crates / "keeper-core"
    temp_keeper_core.mkdir()
    for entry in (ROOT / "src-tauri/crates/keeper-core").iterdir():
        if entry.name != "src":
            (temp_keeper_core / entry.name).symlink_to(entry)

    core = temp_keeper_core / "src"
    core.mkdir()
    for entry in (ROOT / "src-tauri/crates/keeper-core/src").iterdir():
        if entry.name == "lib.rs":
            shutil.copy2(entry, core / "lib.rs")
        else:
            (core / entry.name).symlink_to(entry)

    lib = core / "lib.rs"
    original = lib.read_bytes()
    scratch = core / "scratch.rs"
    directory = core / "scratch"
    assert not scratch.exists() and not directory.exists(), "scratch fixture already exists"

    scratch.write_text("")
    lib.write_bytes(original + b"\npub mod scratch;\n")
    run("core module + file RED", "check-core-frozen.py", "scratch",
        scripts_dir=temp_scripts, cwd=temp_root)

    lib.write_bytes(original)
    scratch.unlink(missing_ok=True)
    run("core module reverted GREEN", "check-core-frozen.py",
        scripts_dir=temp_scripts, cwd=temp_root)

    directory.mkdir()
    run("core bare directory RED", "check-core-frozen.py", "scratch",
        scripts_dir=temp_scripts, cwd=temp_root)

    directory.rmdir()
    run("core directory reverted GREEN", "check-core-frozen.py",
        scripts_dir=temp_scripts, cwd=temp_root)

with tempfile.TemporaryDirectory(prefix="keeper-module-guards-") as temporary:
    root = Path(temporary)
    names = {"keeper-scratch": "implementation", "keeper-core": "legacy",
             "keeper-sync": "legacy", "keeper-port": "port",
             "keeper-provider": "provider", "keeper-testkit": "composition-root",
             "keeper-paths": "path-leaf", "keeper-folder": "folder-leaf",
             "keeper-scratch-api": "contract", "keeper-app": "composition-root",
             "keeper-rt": "runtime", "keeper-tp": "transport", "keeper-ad": "adapter",
             "keeper-logfile": "leaf"}
    (root / "Cargo.toml").write_text(
        '[workspace]\nresolver = "2"\nmembers = ' + json.dumps(list(names)) +
        '\nexclude = ["bridge", "tokio", "serde", "serde_json", "rusqlite", "tonic", "prost", "hyper", "tower"]\n')
    roles = root / "roles.json"
    roles.write_text(json.dumps(names))
    env = dict(os.environ, KEEPER_MODULE_MANIFEST=str(root / "Cargo.toml"),
               KEEPER_MODULE_ROLES=str(roles), CARGO_NET_OFFLINE="true",
               CARGO_TERM_COLOR="never")

    def crate(name, dependency=None, kind="dependencies", feature=False):
        path = root / name
        path.mkdir(exist_ok=True)
        (path / "lib.rs").write_text("")
        text = f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2021"\n[lib]\npath = "lib.rs"\n'
        deps = [dependency] if isinstance(dependency, str) else list(dependency or [])
        if deps:
            text += f'[{kind}]\n'
            for dep in deps:
                text += f'{dep} = {{ path = "../{dep}"'
                text += ', optional = true }\n' if feature else ' }\n'
            if feature:
                text += '[features]\nextra = [' + ', '.join(f'"dep:{dep}"' for dep in deps) + ']\n'
        (path / "Cargo.toml").write_text(text)

    for name in [*names, "bridge", "tokio", "serde", "serde_json", "rusqlite", "tonic", "prost", "hyper", "tower"]:
        crate(name)
    run("fixture baseline GREEN", "check-module-edges.py", env=env)
    cases = [
        ("implementation normal core", "keeper-scratch", "keeper-core", "dependencies", False),
        ("implementation build provider", "keeper-scratch", "keeper-provider", "build-dependencies", False),
        ("path leaf port", "keeper-paths", "keeper-port", "dependencies", False),
        ("folder leaf port", "keeper-folder", "keeper-port", "dependencies", False),
        ("folder leaf sync", "keeper-folder", "keeper-sync", "dependencies", False),
        # G12 (121.4): keeper-logfile is a leaf with no first-party dependency.
        ("leaf sync", "keeper-logfile", "keeper-sync", "dependencies", False),
        ("leaf path leaf", "keeper-logfile", "keeper-paths", "dependencies", False),
        ("leaf port", "keeper-logfile", "keeper-port", "dependencies", False),
        ("leaf build contract", "keeper-logfile", "keeper-scratch-api", "build-dependencies", False),
        ("port provider", "keeper-port", "keeper-provider", "dependencies", False),
        ("legacy build provider", "keeper-core", "keeper-provider", "build-dependencies", False),
        ("optional provider", "keeper-port", "keeper-provider", "dependencies", True),
        ("target provider", "keeper-core", "keeper-provider", 'target.\'cfg(target_os = "windows")\'.dependencies', False),
        ("runtime implementation", "keeper-rt", "keeper-scratch", "dependencies", False),
        ("transport rusqlite", "keeper-tp", "rusqlite", "dependencies", False),
        ("transport tonic", "keeper-tp", "tonic", "dependencies", False),
        ("transport prost", "keeper-tp", "prost", "dependencies", False),
        ("transport hyper", "keeper-tp", "hyper", "dependencies", False),
        ("transport tower", "keeper-tp", "tower", "dependencies", False),
        ("transport port", "keeper-tp", "keeper-port", "dependencies", False),
        ("implementation runtime", "keeper-scratch", "keeper-rt", "dependencies", False),
        ("port transport", "keeper-port", "keeper-tp", "dependencies", False),
        ("provider adapter", "keeper-provider", "keeper-ad", "dependencies", False),
        ("contract runtime", "keeper-scratch-api", "keeper-rt", "dependencies", False),
        ("path leaf transport", "keeper-paths", "keeper-tp", "dependencies", False),
        ("folder leaf adapter", "keeper-folder", "keeper-ad", "dependencies", False),
        ("legacy runtime", "keeper-core", "keeper-rt", "dependencies", False),
    ]
    for label, name, dependency, kind, feature in cases:
        crate(name, dependency, kind, feature)
        run(label + " RED", "check-module-edges.py", dependency, env)
        crate(name)
        run(label + " reverted GREEN", "check-module-edges.py", env=env)
    del names["keeper-scratch"]
    roles.write_text(json.dumps(names))
    run("undeclared member RED", "check-module-edges.py", "keeper-scratch", env)
    names["keeper-scratch"] = "implementation"
    roles.write_text(json.dumps(names))
    run("undeclared member reverted GREEN", "check-module-edges.py", env=env)
    for name, dependency, kind in [
        ("keeper-scratch", "keeper-testkit", "dev-dependencies"),
        ("keeper-folder", "keeper-paths", "dependencies"),
        ("keeper-app", "keeper-provider", "dependencies"),
        ("keeper-core", "keeper-provider", "dev-dependencies"),
        ("keeper-rt", "keeper-scratch-api", "dependencies"),
        ("keeper-tp", ["keeper-scratch-api", "tokio", "serde_json"], "dependencies"),
        ("keeper-logfile", "serde", "dependencies"),
        ("keeper-logfile", "keeper-testkit", "dev-dependencies"),
        ("keeper-sync", "keeper-logfile", "dependencies"),
    ]:
        crate(name, dependency, kind)
        run(f"allowed {name} {kind} {dependency} GREEN", "check-module-edges.py", env=env)
        crate(name)
    # DF/AD-2 through a port: an implementation reaching legacy transitively.
    crate("keeper-port", "keeper-sync")
    run("port legacy GREEN", "check-module-edges.py", env=env)
    crate("keeper-scratch", "keeper-port")
    run("implementation transitive legacy RED", "check-module-edges.py",
        "keeper-scratch (implementation) reaches legacy keeper-sync", env)
    crate("keeper-port")
    run("implementation transitive legacy reverted GREEN", "check-module-edges.py", env=env)
    crate("keeper-scratch")
    crate("keeper-scratch-api", "bridge")
    crate("bridge", "tokio")
    run("transitive contract tokio RED", "check-module-edges.py", "tokio", env)
    crate("bridge", "serde")
    run("transitive contract serde GREEN", "check-module-edges.py", env=env)
    crate("keeper-scratch-api")
    crate("bridge", "keeper-provider")
    crate("keeper-core", "bridge")
    run("transitive legacy provider RED", "check-module-edges.py", "keeper-provider", env)
    crate("keeper-core")
    run("transitive legacy reverted GREEN", "check-module-edges.py", env=env)
    # A real cargo parse error must remain an error, including its diagnostic.
    (root / "Cargo.toml").write_text("[invalid\n")
    run("cargo failure RED", "check-module-edges.py", "error: unclosed table, expected `]`", env)

with tempfile.TemporaryDirectory(prefix="keeper-sync-retired-") as temporary:
    root = Path(temporary)
    wf = root / "wf"
    wf.mkdir()
    clean_workflow = "jobs:\n  cli:\n    steps:\n      - run: cargo build -p keeper-cli\n"
    (wf / "release.yml").write_text(clean_workflow)
    base_members = ["crates/keeper", "crates/keeper-agent", "crates/keeper-core"]

    def write_workspace(members=base_members):
        (root / "Cargo.toml").write_text(
            '[workspace]\nresolver = "2"\nmembers = ' + json.dumps(members) +
            '\nexclude = ["vendor/keeper-sync"]\n')

    def crate(name, deps=None, kind="dependencies", base="crates"):
        path = root / base / name
        path.mkdir(parents=True, exist_ok=True)
        (path / "lib.rs").write_text("")
        text = f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2021"\n[lib]\npath = "lib.rs"\n'
        if deps:
            text += f"[{kind}]\n"
            for dep in deps:
                dep_name, dep_path = dep if isinstance(dep, tuple) else (dep, f"../{dep}")
                text += f'{dep_name} = {{ path = "{dep_path}" }}\n'
        (path / "Cargo.toml").write_text(text)

    write_workspace()
    for name in ("keeper", "keeper-agent", "keeper-core"):
        crate(name)
    crate("keeper-sync", base="vendor")
    env = dict(os.environ, KEEPER_MODULE_MANIFEST=str(root / "Cargo.toml"),
               KEEPER_WORKFLOWS=str(wf), CARGO_NET_OFFLINE="true",
               CARGO_TERM_COLOR="never")

    run("sync-retired baseline GREEN", "check-sync-retired.py", env=env)

    crate("keeper", [("keeper-sync", "../../vendor/keeper-sync")])
    run("sync-retired keeper normal dep RED", "check-sync-retired.py",
        "keeper links retired keeper-sync", env)
    crate("keeper")
    run("sync-retired keeper normal dep reverted GREEN", "check-sync-retired.py", env=env)

    crate("keeper-agent", [("keeper-sync", "../../vendor/keeper-sync")], kind="dev-dependencies")
    run("sync-retired keeper-agent dev dep RED", "check-sync-retired.py",
        "keeper-agent links retired keeper-sync", env)
    crate("keeper-agent")
    run("sync-retired keeper-agent dev dep reverted GREEN", "check-sync-retired.py", env=env)

    crate("keeper-syncd")
    write_workspace([*base_members, "crates/keeper-syncd"])
    run("sync-retired member keeper-syncd RED", "check-sync-retired.py",
        "retired crate keeper-syncd", env)
    write_workspace()
    shutil.rmtree(root / "crates/keeper-syncd")
    run("sync-retired member keeper-syncd reverted GREEN", "check-sync-retired.py", env=env)

    (root / "crates/keeper-sync").mkdir()
    run("sync-retired stray dir RED", "check-sync-retired.py",
        "crates/keeper-sync exists again", env)
    shutil.rmtree(root / "crates/keeper-sync")
    run("sync-retired stray dir reverted GREEN", "check-sync-retired.py", env=env)

    (wf / "release.yml").write_text(
        "jobs:\n  cli:\n    steps:\n      - run: cargo build --release -p keeper-syncd\n")
    run("sync-retired workflow syncd RED", "check-sync-retired.py",
        "a workflow builds or ships", env)
    (wf / "release.yml").write_text(clean_workflow)
    run("sync-retired workflow syncd reverted GREEN", "check-sync-retired.py", env=env)

    (wf / "release.yml").write_text(
        "jobs:\n  cli:\n    steps:\n      - run: cargo check -p keeper -p keeper-sync\n")
    run("sync-retired workflow sync RED", "check-sync-retired.py",
        "a workflow builds or ships", env)
    (wf / "release.yml").write_text(clean_workflow)
    run("sync-retired workflow sync reverted GREEN", "check-sync-retired.py", env=env)

print("module guard on-disk acceptance tests passed")
