#!/usr/bin/env python3
"""Guard against relinking, restoring, or shipping retired git-sync crates.

Checks workspace cargo metadata (including dev-dependencies), the crates
directory for recreated sources, and GitHub workflow files for build or
release references to keeper-sync or keeper-syncd.

KEEPER_MODULE_MANIFEST / KEEPER_WORKFLOWS select isolated acceptance fixtures.
Cargo diagnostics pass through and a failed command can never print 'passed'.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = Path(os.environ.get("KEEPER_MODULE_MANIFEST", ROOT / "src-tauri/Cargo.toml"))
WORKFLOWS = Path(os.environ.get("KEEPER_WORKFLOWS", ROOT / ".github/workflows"))
RETIRED = ("keeper-sync", "keeper-syncd")
WORKFLOW_PATTERN = re.compile(r"\bkeeper-syncd\b|-p\s+keeper-sync\b")


def cargo(*args):
    result = subprocess.run(["cargo", *args, "--manifest-path", str(MANIFEST)],
                            text=True, stdout=subprocess.PIPE)
    if result.returncode:
        raise SystemExit(result.returncode)
    return result.stdout


metadata = json.loads(cargo("metadata", "--format-version", "1", "--all-features"))
retired_set = set(RETIRED)
pkg_names = {pkg["id"]: pkg["name"] for pkg in metadata["packages"]}
retired_ids = {pkg["id"]: pkg["name"] for pkg in metadata["packages"] if pkg["name"] in retired_set}

errors = []

for pkg in metadata["packages"]:
    if pkg["name"] in retired_set:
        errors.append(f"retired crate {pkg['name']} is in the workspace graph (121.4: git sync ended)")

for node in (metadata.get("resolve") or {}).get("nodes", []):
    dependent = pkg_names.get(node["id"], node["id"])
    dep_ids = {dep["pkg"] for dep in node.get("deps", [])} | set(node.get("dependencies", []))
    for dep_id in sorted(dep_ids):
        if dep_id in retired_ids:
            errors.append(f"{dependent} links retired {retired_ids[dep_id]}")

for name in RETIRED:
    crate_dir = MANIFEST.parent / "crates" / name
    if crate_dir.exists() or crate_dir.is_symlink():
        errors.append(f"src-tauri/crates/{name} exists again")

if WORKFLOWS.is_dir():
    workflow_files = sorted(
        p for p in WORKFLOWS.rglob("*")
        if p.is_file() and p.suffix in {".yml", ".yaml"}
    )
    for workflow in workflow_files:
        for lineno, line in enumerate(workflow.read_text().splitlines(), 1):
            match = WORKFLOW_PATTERN.search(line)
            if match:
                errors.append(f"{workflow}:{lineno}: a workflow builds or ships {match.group(0)}")

if errors:
    for error in errors:
        print(error, file=sys.stderr)
    raise SystemExit(1)

print("sync-retired guard passed")
