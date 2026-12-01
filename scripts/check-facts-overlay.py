#!/usr/bin/env python3
"""Keep keeper-cli's `test-facts-overlay` out of every release build (story 122.6).

The feature lets `keeper-cli files` read `KEEPER_FACTS_OVERLAY`'s overlay of
`syncular/files-facts.json`, a test-only data file. Nothing that ships may turn
it on. Refused:

- keeper-cli enabling it by default, or through another of its own features;
- any workspace manifest enabling it on a normal or build dependency of
  keeper-cli (`features = ["test-facts-overlay"]`), in `[workspace.dependencies]`,
  or from its own `[features]` (`keeper-cli/test-facts-overlay`); a
  dev-dependency may enable it, a test build is not a release;
- a release surface (the release workflow, `scripts/release-*.sh`,
  `scripts/build-*.sh`, `scripts/install-*.sh`, the app's `tauri*.conf.json`)
  or a repository cargo configuration (`.cargo/config.toml` or `.cargo/config`
  at the root, in `src-tauri/` or in a crate, whose `rustflags` or `[alias]`
  every build there reads) naming the feature or building with `--all-features`.

The guard proves itself on planted cases before it reads the repository.
Set `KEEPER_FACTS_OVERLAY_ROOT` to check another tree.
"""
import os
from pathlib import Path
import re
import sys
import tempfile
import tomllib

ROOT = Path(os.environ.get("KEEPER_FACTS_OVERLAY_ROOT", Path(__file__).resolve().parents[1]))
FEATURE = "test-facts-overlay"
CLI = "keeper-cli"
NORMAL_TABLES = ("dependencies", "build-dependencies")
ENABLER = re.compile(rf"^{re.escape(CLI)}\??/{re.escape(FEATURE)}$")
RELEASE_TEXT = re.compile(rf"{re.escape(FEATURE)}|--all-features")


def default_closure(features):
    seen, todo = set(), list(features.get("default", []))
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        todo.extend(features.get(name, []))
    return seen


def dependency_tables(doc):
    """The normal and build dependency tables of a manifest, target-specific ones included."""
    for table in NORMAL_TABLES:
        yield table, doc.get(table, {})
    for target, spec in doc.get("target", {}).items():
        for table in NORMAL_TABLES:
            yield f"target.{target}.{table}", spec.get(table, {})


def manifest_violations(label, doc):
    found = []
    package = doc.get("package", {}).get("name")
    features = doc.get("features", {})
    if package == CLI:
        if FEATURE in default_closure(features):
            found.append(f"{label}: keeper-cli enables {FEATURE} by default")
        implied = sorted(name for name, values in features.items()
                         if name != FEATURE and FEATURE in values)
        if implied:
            found.append(f"{label}: keeper-cli features imply {FEATURE}: {implied}")
    for table, deps in dependency_tables(doc):
        dep = deps.get(CLI)
        if isinstance(dep, dict) and FEATURE in dep.get("features", []):
            found.append(f"{label}: [{table}] keeper-cli enables {FEATURE}")
    workspace_dep = doc.get("workspace", {}).get("dependencies", {}).get(CLI)
    if isinstance(workspace_dep, dict) and FEATURE in workspace_dep.get("features", []):
        found.append(f"{label}: [workspace.dependencies] keeper-cli enables {FEATURE}")
    enablers = sorted(name for name, values in features.items()
                      if any(ENABLER.match(value) for value in values))
    if enablers:
        found.append(f"{label}: features enable keeper-cli/{FEATURE}: {enablers}")
    return found


def release_violations(label, text):
    return [f"{label}:{number}: {line.strip()}"
            for number, line in enumerate(text.splitlines(), 1)
            if RELEASE_TEXT.search(line)]


def manifests(root):
    tauri = root / "src-tauri"
    paths = [tauri / "Cargo.toml"] + sorted(tauri.glob("crates/*/Cargo.toml"))
    return [path for path in paths if path.is_file()]


def release_surfaces(root):
    paths = [root / ".github" / "workflows" / "release.yml"]
    for pattern in ("release-*.sh", "build-*.sh", "install-*.sh"):
        paths.extend(sorted((root / "scripts").glob(pattern)))
    paths.extend(sorted((root / "src-tauri" / "crates" / "keeper").glob("tauri*.conf.json")))
    for base in [root, root / "src-tauri", *sorted((root / "src-tauri" / "crates").glob("*"))]:
        paths.extend(base / ".cargo" / name for name in ("config.toml", "config"))
    return [path for path in paths if path.is_file()]


def all_violations(root):
    found = []
    for path in manifests(root):
        label = str(path.relative_to(root))
        found.extend(manifest_violations(label, tomllib.loads(path.read_text(encoding="utf-8"))))
    for path in release_surfaces(root):
        found.extend(release_violations(str(path.relative_to(root)),
                                         path.read_text(encoding="utf-8")))
    return found


CLI_MANIFEST = f'[package]\nname = "keeper-cli"\n\n[features]\n{FEATURE} = []\n'
SELF_TEST = [
    ("cli default", CLI_MANIFEST + f'default = ["{FEATURE}"]\n', None),
    ("cli default through another feature",
     CLI_MANIFEST + f'default = ["extra"]\nextra = ["{FEATURE}"]\n', None),
    ("cli feature implying it", CLI_MANIFEST + f'extra = ["{FEATURE}"]\n', None),
    ("dependency", f'[package]\nname = "keeper"\n\n[dependencies]\n'
     f'keeper-cli = {{ path = "../keeper-cli", features = ["{FEATURE}"] }}\n', None),
    ("target dependency", f'[package]\nname = "keeper"\n\n[target.\'cfg(unix)\'.dependencies]\n'
     f'keeper-cli = {{ path = "../keeper-cli", features = ["{FEATURE}"] }}\n', None),
    ("build dependency", f'[package]\nname = "keeper"\n\n[build-dependencies]\n'
     f'keeper-cli = {{ path = "../keeper-cli", features = ["{FEATURE}"] }}\n', None),
    ("workspace dependency", f'[workspace.dependencies]\n'
     f'keeper-cli = {{ path = "crates/keeper-cli", features = ["{FEATURE}"] }}\n', None),
    ("feature enabler", f'[package]\nname = "keeper"\n\n[features]\nfull = ["keeper-cli/{FEATURE}"]\n',
     None),
    ("weak feature enabler",
     f'[package]\nname = "keeper"\n\n[features]\nfull = ["keeper-cli?/{FEATURE}"]\n', None),
    ("release build with the feature", None, f"cargo build -p keeper-cli --features {FEATURE}\n"),
    ("release build with every feature", None, "cargo build --release --all-features\n"),
    ("cargo config rustflags", None,
     f'[build]\nrustflags = ["--cfg", \'feature="{FEATURE}"\']\n'),
    ("cargo config target rustflags", None,
     f'[target.x86_64-unknown-linux-gnu]\nrustflags = ["--cfg", \'feature="{FEATURE}"\']\n'),
    ("cargo config alias", None,
     f'[alias]\ncli = "build --release -p keeper-cli --features keeper-cli/{FEATURE}"\n'),
]
ALLOWED = [
    ("cli declaring it", CLI_MANIFEST, None),
    ("dev-dependency", f'[package]\nname = "keeper"\n\n[dev-dependencies]\n'
     f'keeper-cli = {{ path = "../keeper-cli", features = ["{FEATURE}"] }}\n', None),
    ("release build", None, "cargo build --release -p keeper-cli\n"),
    ("cargo config", None, '[env]\nTS_RS_EXPORT_DIR = { value = "src/lib/ipc/gen", relative = true }\n'
     '[alias]\ncli = "run -p keeper-cli --"\n'),
]


def judge(manifest, release):
    if manifest is not None:
        return manifest_violations("planted", tomllib.loads(manifest))
    return release_violations("planted", release)


def self_test():
    for label, manifest, release in SELF_TEST:
        if not judge(manifest, release):
            raise SystemExit(f"{FEATURE} guard self-test not caught: {label}")
    for label, manifest, release in ALLOWED:
        if judge(manifest, release):
            raise SystemExit(f"{FEATURE} guard self-test refused an allowed case: {label}")
    # The files the guard reads: a cargo configuration planted in each place
    # cargo reads one from is found in a tree.
    for where in (".", "src-tauri", "src-tauri/crates/keeper-cli"):
        for name in ("config.toml", "config"):
            with tempfile.TemporaryDirectory() as tree:
                config = Path(tree, where, ".cargo", name)
                config.parent.mkdir(parents=True)
                config.write_text(f'[build]\nrustflags = ["--cfg", \'feature="{FEATURE}"\']\n',
                                  encoding="utf-8")
                if not all_violations(Path(tree)):
                    raise SystemExit(f"{FEATURE} guard self-test not caught: {where}/.cargo/{name}")


def main():
    self_test()
    found = all_violations(ROOT)
    if found:
        print(f"{FEATURE} reaches a release build:", file=sys.stderr)
        for line in found:
            print(f"  {line}", file=sys.stderr)
        return 1
    print(f"{FEATURE}: no release manifest or surface enables it")
    return 0


if __name__ == "__main__":
    sys.exit(main())
