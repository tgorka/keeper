#!/usr/bin/env python3
"""On-disk acceptance tests. --ci runs the complete scripts/check-crate-graph.sh
suite on full-workspace cases and check-module-edges.py --all on boundary cases.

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


def run(
    label,
    guard,
    expected=None,
    env=None,
    scripts_dir=SCRIPTS,
    cwd=ROOT,
    extra_args=(),
    *,
    ci_full_suite=False,
    ci_all_rules=False,
):
    if ARGS.ci and ci_full_suite:
        command = ["bash", str(scripts_dir / "check-crate-graph.sh")]
    elif ARGS.ci and ci_all_rules:
        command = [sys.executable, str(scripts_dir / guard), "--all"]
    else:
        command = [sys.executable, str(scripts_dir / guard), *extra_args]
    result = subprocess.run(command, cwd=cwd, env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    print(f"=== {label}: exit {result.returncode} ===\n{result.stdout}", flush=True)
    if expected is None:
        assert result.returncode == 0, label
    else:
        needles = (expected,) if isinstance(expected, str) else tuple(expected)
        assert result.returncode != 0, f"{label}: expected failure, got 0"
        for needle in needles:
            assert needle in result.stdout, f"{label}: missing {needle!r} in:\n{result.stdout}"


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
        scripts_dir=temp_scripts, cwd=temp_root, ci_full_suite=True)

    lib.write_bytes(original)
    scratch.unlink(missing_ok=True)
    run("core module reverted GREEN", "check-core-frozen.py",
        scripts_dir=temp_scripts, cwd=temp_root, ci_full_suite=True)

    directory.mkdir()
    run("core bare directory RED", "check-core-frozen.py", "scratch",
        scripts_dir=temp_scripts, cwd=temp_root, ci_full_suite=True)

    directory.rmdir()
    run("core directory reverted GREEN", "check-core-frozen.py",
        scripts_dir=temp_scripts, cwd=temp_root, ci_full_suite=True)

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

# Consolidated crate boundary rules (all 20 rules over real Cargo metadata + fallback).
with tempfile.TemporaryDirectory(prefix="keeper-boundary-rules-") as temporary:
    root = Path(temporary)
    member_roles = {
        "keeper": "composition-root",
        "keeper-core": "legacy",
        "keeper-notes": "legacy",
        "keeper-agents": "legacy",
        "keeper-recordings": "legacy",
        "keeper-sessions": "legacy",
        "keeper-document": "legacy",
        "keeper-oidc": "legacy",
        "keeper-telemetry": "legacy",
        "keeper-hq-client": "legacy",
        "keeper-recorder": "legacy",
        "keeper-agent": "legacy",
        "keeper-core-adapter": "adapter",
        "keeper-cli": "composition-root",
        "keeper-daemon": "composition-root",
        "keeperd": "composition-root",
        "keeper-web-host": "composition-root",
        "keeper-ported": "legacy",
        "keeper-paths": "path-leaf",
        "keeper-llm": "legacy",
        "keeper-nse": "legacy",
        "keeper-graph-protocol": "contract",
        "keeper-jobs-api": "contract",
        "keeper-wire": "transport",
        "keeper-a2ui-api": "contract",
    }
    vendor_crates = {
        "tauri-runtime": "0.1.0",
        "matrix-sdk-base": "0.1.0",
        "flate2": "0.1.0",
        "gix-hash": "0.1.0",
        "tokio-util": "0.1.0",
        "blake3": "0.1.0",
        "tokio": "0.1.0",
        "rusqlite": "0.1.0",
        "wry": "0.1.0",
        "gstreamer": "0.1.0",
        "reqwest": "0.1.0",
        "futures-core": "0.1.0",
        "gtk": "0.1.0",
        "ort": "0.1.0",
        "rmcp": "0.1.0",
        "webkit2gtk": "0.1.0",
        "keeper-vault": "0.1.0",
        "keeper-migrate": "0.1.0",
    }
    (root / "Cargo.toml").write_text(
        '[workspace]\nresolver = "2"\nmembers = ' + json.dumps(list(member_roles)) +
        '\nexclude = ["vendor"]\n'
    )
    roles_file = root / "roles.json"
    roles_file.write_text(json.dumps(member_roles))
    env = dict(os.environ, KEEPER_MODULE_MANIFEST=str(root / "Cargo.toml"),
               KEEPER_MODULE_ROLES=str(roles_file), CARGO_NET_OFFLINE="true",
               CARGO_TERM_COLOR="never")

    def write_vendor(dir_name, pkg_name=None, version="0.1.0", deps=()):
        path = root / "vendor" / dir_name
        path.mkdir(parents=True, exist_ok=True)
        (path / "lib.rs").write_text("")
        lines = [
            f'[package]\nname = "{pkg_name or dir_name}"\nversion = "{version}"\n'
            'edition = "2021"\n[lib]\npath = "lib.rs"\n'
        ]
        if deps:
            lines.append("[dependencies]\n")
            for dep_name, rel_path in deps:
                lines.append(f'{dep_name} = {{ path = "{rel_path}" }}\n')
        (path / "Cargo.toml").write_text("".join(lines))

    for vname, ver in vendor_crates.items():
        write_vendor(vname, vname, ver)
    # Give sqlite-v1 a child dep so `cargo tree` emits ` (*)` when multiple members depend on it.
    write_vendor("sqlite-leaf", "sqlite-leaf", "0.1.0")
    write_vendor("sqlite-v1", "libsqlite3-sys", "0.1.0", deps=[("sqlite-leaf", "../sqlite-leaf")])
    write_vendor("sqlite-v2", "libsqlite3-sys", "0.2.0")

    def write_member(name, sections=None, features=None):
        """`sections`: list of (table_header, [(dep_name, rel_path, optional), ...])."""
        path = root / name
        path.mkdir(exist_ok=True)
        (path / "lib.rs").write_text("")
        lines = [
            f'[package]\nname = "{name}"\nversion = "0.0.0"\nedition = "2021"\n',
            '[lib]\npath = "lib.rs"\n',
        ]
        for header, entries in (sections or []):
            lines.append(f"[{header}]\n")
            for dep_name, rel_path, optional in entries:
                opt = ", optional = true" if optional else ""
                lines.append(f'{dep_name} = {{ path = "{rel_path}"{opt} }}\n')
        if features:
            lines.append("[features]\n")
            for fname, fvals in features.items():
                lines.append(f"{fname} = {json.dumps(fvals)}\n")
        (path / "Cargo.toml").write_text("".join(lines))

    def reset_baseline():
        for m in member_roles:
            write_member(m)
        # Baseline satisfies daemon-lean (keeper embeds keeper-daemon on mobile) and one-sqlite (1).
        write_member("keeper", [("dependencies", [("keeper-daemon", "../keeper-daemon", False)])])
        write_member("keeper-core", [("dependencies", [("libsqlite3-sys", "../vendor/sqlite-v1", False)])])

    reset_baseline()

    # Unknown rule must fail closed.
    run("unknown rule RED", "check-module-edges.py", "unknown rule", env=env,
        extra_args=("--rule", "not-a-real-rule"))

    # Full single-pass `--all` must pass on the clean fixture workspace.
    run("boundary rules baseline --all GREEN", "check-module-edges.py", env=env,
        extra_args=("--all",))

    # Verify every single one of the 20 rules catches injected violations with its exact rule name.
    rule_cases = [
        ("core-tauri-free", "keeper-notes", "dependencies", "tauri-runtime", "../vendor/tauri-runtime"),
        ("core-matrix-free", "keeper-daemon", "dependencies", "matrix-sdk-base", "../vendor/matrix-sdk-base"),
        ("core-modular-free", "keeper-core", "dependencies", "flate2", "../vendor/flate2"),
        ("core-sync-free", "keeper-core", "dependencies", "gix-hash", "../vendor/gix-hash"),
        ("notes-lean", "keeper-notes", "dependencies", "keeper-recordings", "../keeper-recordings"),
        ("notes-lean", "keeper-notes", "dependencies", "tokio-util", "../vendor/tokio-util"),
        ("agents-lean", "keeper-agents", "dependencies", "keeper-recordings", "../keeper-recordings"),
        ("agents-lean", "keeper-agents", "dependencies", "blake3", "../vendor/blake3"),
        ("ported-pure", "keeper-ported", "dependencies", "tokio", "../vendor/tokio"),
        ("paths-pure", "keeper-paths", "dependencies", "tokio", "../vendor/tokio"),
        ("llm-lean", "keeper-llm", "dependencies", "rusqlite", "../vendor/rusqlite"),
        ("agent-tauri-free", "keeper-agent", "dependencies", "wry", "../vendor/wry"),
        ("nse-lean", "keeper-nse", "dependencies", "gstreamer", "../vendor/gstreamer"),
        ("graph-protocol-lean", "keeper-graph-protocol", "dependencies", "reqwest", "../vendor/reqwest"),
        ("jobs-api-lean", "keeper-jobs-api", "dependencies", "futures-core", "../vendor/futures-core"),
        ("android-graph", "keeper", 'target.\'cfg(target_os = "android")\'.dependencies', "ort", "../vendor/ort"),
        ("ios-graph", "keeper", 'target.\'cfg(target_os = "ios")\'.dependencies', "keeper-wire", "../keeper-wire"),
        ("app-mcp-free", "keeper", "dependencies", "rmcp", "../vendor/rmcp"),
        ("daemon-lean", "keeper-web-host", "dependencies", "rusqlite", "../vendor/rusqlite"),
        ("daemon-lean", "keeperd", "dependencies", "webkit2gtk", "../vendor/webkit2gtk"),
        ("daemon-lean", "keeper-daemon", "dependencies", "keeper-wire", "../keeper-wire"),
        ("vault-free", "keeper-cli", "dependencies", "keeper-vault", "../vendor/keeper-vault"),
        ("vault-free", "keeper-nse", "dependencies", "keeper-vault", "../vendor/keeper-vault"),
        # A program of its own that no other rule names together with the vault.
        ("vault-free", "keeper-web-host", "dependencies", "keeper-vault", "../vendor/keeper-vault"),
        ("vault-free", "keeper-cli", "dependencies", "keeper-migrate", "../vendor/keeper-migrate"),
        ("vault-free", "keeper-nse", "dependencies", "keeper-migrate", "../vendor/keeper-migrate"),
        ("vault-free", "keeper-web-host", "dependencies", "keeper-migrate", "../vendor/keeper-migrate"),
        ("cli-a2ui-free", "keeper-cli", "dependencies", "keeper-a2ui-api", "../keeper-a2ui-api"),
    ]

    for rule, pkg, table, dep, rel_path in rule_cases:
        base_sections = []
        if pkg == "keeper":
            base_sections.append(("dependencies", [("keeper-daemon", "../keeper-daemon", False)]))
        if pkg == "keeper-core":
            base_sections.append(("dependencies", [("libsqlite3-sys", "../vendor/sqlite-v1", False)]))
        # Merge into same table if table == "dependencies" and base already has one.
        if base_sections and base_sections[0][0] == table:
            base_sections[0] = (table, [*base_sections[0][1], (dep, rel_path, False)])
        else:
            base_sections.append((table, [(dep, rel_path, False)]))
        write_member(pkg, base_sections)
        run(f"rule {rule} ({pkg} -> {dep}) RED", "check-module-edges.py",
            (f"check:{rule}", dep), env=env, extra_args=("--rule", rule), ci_all_rules=True)
        reset_baseline()
        run(f"rule {rule} ({pkg} -> {dep}) reverted GREEN", "check-module-edges.py",
            env=env, extra_args=("--rule", rule), ci_all_rules=True)

    # daemon-lean: mobile app must embed keeper-daemon (desktop-only keeper-daemon must fail).
    write_member("keeper", [
        ('target.\'cfg(not(target_os = "android"))\'.dependencies',
         [("keeper-daemon", "../keeper-daemon", False)]),
    ])
    run("rule daemon-lean (missing android keeper-daemon) RED", "check-module-edges.py",
        ("check:daemon-lean", "keeper-daemon"), env=env, extra_args=("--rule", "daemon-lean"),
        ci_all_rules=True)
    reset_baseline()

    # Regression (HIGH #1): dev-dependency on keeper-daemon keeps non-matching dep_kinds in
    # `cargo metadata --filter-platform aarch64-linux-android`; lower-bound proof must not
    # trust target-gated entries and must fall back to catch the missing Android normal dep.
    write_member("keeper", [
        ("dev-dependencies", [("keeper-daemon", "../keeper-daemon", False)]),
        ('target.\'cfg(not(target_os = "android"))\'.dependencies',
         [("keeper-daemon", "../keeper-daemon", False)]),
    ])
    run("rule daemon-lean (dev-dep + desktop-only keeper-daemon) RED", "check-module-edges.py",
        ("check:daemon-lean", "keeper-daemon"), env=env, extra_args=("--rule", "daemon-lean"),
        ci_all_rules=True)
    reset_baseline()

    # one-sqlite: 0 versions must fail, 2 versions must fail, 1 version must pass.
    write_member("keeper-core")
    run("rule one-sqlite (zero versions) RED", "check-module-edges.py",
        ("check:one-sqlite", "libsqlite3-sys"), env=env, extra_args=("--rule", "one-sqlite"),
        ci_all_rules=True)
    reset_baseline()
    write_member("keeper-daemon", [("dependencies", [("libsqlite3-sys", "../vendor/sqlite-v2", False)])])
    run("rule one-sqlite (two versions) RED", "check-module-edges.py",
        ("check:one-sqlite", "libsqlite3-sys"), env=env, extra_args=("--rule", "one-sqlite"),
        ci_all_rules=True)
    reset_baseline()
    run("rule one-sqlite (one version) GREEN", "check-module-edges.py",
        env=env, extra_args=("--rule", "one-sqlite"), ci_all_rules=True)

    # Regression (HIGH #2): two members depending on the same libsqlite3-sys (emitting ` (*)`)
    # plus an inactive optional feature pulling a 2nd version forces fallback to `cargo tree`,
    # which must strip ` (*)` and still count exactly 1 active instance.
    write_member("keeper-daemon", [("dependencies", [("libsqlite3-sys", "../vendor/sqlite-v1", False)])])
    write_member("keeper-notes",
                 [("dependencies", [("libsqlite3-sys", "../vendor/sqlite-v2", True)])],
                 features={"extra": ["dep:libsqlite3-sys"]})
    run("rule one-sqlite (shared (*) + inactive optional 2nd version) GREEN",
        "check-module-edges.py", env=env, extra_args=("--rule", "one-sqlite"), ci_all_rules=True)
    reset_baseline()

    # Non-false-positive proofs for superset + fallback accuracy:
    # 1. Target-gated desktop crates in keeper must not trip android-graph / ios-graph / daemon-lean.
    write_member("keeper", [
        ("dependencies", [("keeper-daemon", "../keeper-daemon", False)]),
        ('target.\'cfg(not(any(target_os = "android", target_os = "ios")))\'.dependencies',
         [("gtk", "../vendor/gtk", False), ("gstreamer", "../vendor/gstreamer", False)]),
    ])
    write_member("keeper-daemon", [
        ('target.\'cfg(not(any(target_os = "android", target_os = "ios")))\'.dependencies',
         [("keeper-wire", "../keeper-wire", False)]),
    ])
    run("target-gated desktop deps GREEN on android/ios/daemon-lean", "check-module-edges.py",
        env=env, extra_args=("--rule", "android-graph", "--rule", "ios-graph", "--rule", "daemon-lean"))
    reset_baseline()

    # 2. Optional non-default feature in ported-pure must not false-positive despite --all-features superset.
    write_member("keeper-ported",
                 [("dependencies", [("tokio", "../vendor/tokio", True)])],
                 features={"extra": ["dep:tokio"]})
    run("optional non-default feature in ported-pure GREEN", "check-module-edges.py",
        env=env, extra_args=("--rule", "ported-pure"))
    reset_baseline()

    # 3. Allowed first-party deps in notes-lean and agents-lean must pass.
    write_member("keeper-notes", [("dependencies", [("keeper-paths", "../keeper-paths", False)])])
    write_member("keeper-agents", [("dependencies", [("keeper-notes", "../keeper-notes", False)])])
    run("allowed first-party deps in notes-lean & agents-lean GREEN", "check-module-edges.py",
        env=env, extra_args=("--rule", "notes-lean", "--rule", "agents-lean"))
    reset_baseline()

    # Confirm all 20 rules declared by `--list-rules` were exercised above.
    listed = subprocess.check_output(
        [sys.executable, str(SCRIPTS / "check-module-edges.py"), "--list-rules"], text=True
    ).splitlines()
    tested_rules = {r for r, *_ in rule_cases} | {"one-sqlite"}
    assert set(listed) == tested_rules, f"untested rules: {set(listed) - tested_rules}"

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
