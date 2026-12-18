#!/usr/bin/env python3
"""A2UI/AD-1, INV-8 (E01-REQ-02): keeper-a2ui-api's default build is a lean contract.

Its default features resolve no async runtime, storage, CRDT, Syncular, Tauri, network or
legacy crate, and none of the catalogue's crates (keeper-runtime-api, schemars), which only its
`catalogue` feature links. The check reads `cargo tree -p keeper-a2ui-api -e normal,build
--target all --prefix none` and names every offending crate.

KEEPER_A2UI_API_TREE names a file holding such a tree instead (scripts/check-a2ui-api-lean-test.py).
A failed cargo command never prints 'passed'.
"""
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
BANNED = re.compile(
    r"futures(-[a-z]+)*|tokio(-[a-z]+)*|rusqlite|libsqlite3-sys|loro(-[a-z0-9]+)*"
    r"|syncular-[a-z0-9-]+|tauri(-[a-z]+)*|keeper-runtime-api|schemars(_derive)?"
    r"|reqwest|hyper(-[a-z]+)*|ureq|gix(-[a-z0-9-]+)*|matrix-sdk(-[a-z]+)*"
    r"|keeper-core|keeper-sync|keeper-agent"
)


def tree():
    fixture = os.environ.get("KEEPER_A2UI_API_TREE")
    if fixture:
        return Path(fixture).read_text(encoding="utf-8")
    result = subprocess.run(
        ["cargo", "tree", "--manifest-path", str(ROOT / "src-tauri/Cargo.toml"),
         "-p", "keeper-a2ui-api", "-e", "normal,build", "--target", "all", "--prefix", "none"],
        text=True, stdout=subprocess.PIPE,
    )
    if result.returncode:
        raise SystemExit(f"check:a2ui-api-lean: cargo tree failed ({result.returncode})")
    return result.stdout


def offenders(text):
    found = set()
    for line in text.splitlines():
        match = re.match(r"^(\S+) v\S+", line)
        if match and BANNED.fullmatch(match.group(1)):
            found.add(match.group(1))
    return sorted(found)


def main():
    text = tree()
    if not re.search(r"^keeper-a2ui-api v", text, re.M):
        raise SystemExit("check:a2ui-api-lean: the tree does not hold keeper-a2ui-api")
    if bad := offenders(text):
        raise SystemExit(
            "check:a2ui-api-lean: keeper-a2ui-api's default build resolves "
            f"{', '.join(bad)} (A2UI/AD-1, INV-8)"
        )
    print("check:a2ui-api-lean passed")


if __name__ == "__main__":
    main()
