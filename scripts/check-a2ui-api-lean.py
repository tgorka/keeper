#!/usr/bin/env python3
"""A2UI/AD-1, INV-8 (E01-REQ-02): keeper-a2ui-api's default build is a lean contract.

Its default features resolve no async runtime (tokio, async-std, smol, futures), storage, CRDT,
Syncular, Tauri, network or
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
# A family is its name and every `-` or `_` suffix of lowercase letters and
# digits (`tokio_util2`, `tauri-plugin-fs`); a look-alike (`tokioish`,
# `smol_str`) is another crate.
SUFFIX = r"([_-][a-z0-9]+)*"
BANNED = re.compile(
    rf"futures{SUFFIX}|tokio{SUFFIX}|async-std{SUFFIX}|smol|rusqlite|libsqlite3-sys"
    rf"|loro{SUFFIX}|syncular{SUFFIX}|tauri{SUFFIX}|keeper-runtime-api|schemars{SUFFIX}"
    rf"|reqwest|hyper{SUFFIX}|ureq|gix{SUFFIX}|matrix-sdk{SUFFIX}"
    r"|keeper-core|keeper-notes|keeper-agents|keeper-recordings|keeper-sessions|keeper-sync|keeper-agent"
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
