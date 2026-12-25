#!/usr/bin/env python3
"""Self-tests for scripts/check-a2ui-api-lean.py over fixture trees."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/check-a2ui-api-lean.py"

LEAN = """keeper-a2ui-api v0.13.1 (/repo/src-tauri/crates/keeper-a2ui-api)
serde v1.0.228
serde_derive v1.0.228 (proc-macro)
serde_json v1.0.145
ts-rs v12.0.1
ts-rs-macros v12.0.1 (proc-macro)
"""

# One crate of every banned family, as cargo tree prints it.
BANNED = [
    "futures-core v0.3.31",
    "tokio v1.48.0",
    "tokio-macros v2.6.0 (proc-macro)",
    "rusqlite v0.41.0",
    "libsqlite3-sys v0.35.0",
    "loro v1.21.1",
    "loro-internal v1.21.1",
    "syncular-client v0.97.0",
    "tauri v2.9.0",
    "tauri-plugin-opener v2.5.0",
    "keeper-runtime-api v0.13.1 (/repo/src-tauri/crates/keeper-runtime-api)",
    "schemars v1.2.1",
    "schemars_derive v1.2.1 (proc-macro)",
    "reqwest v0.13.1",
    "hyper v1.7.0",
    "hyper-util v0.1.17",
    "ureq v3.1.0",
    "gix v0.75.0",
    "gix-hash v0.20.0",
    "matrix-sdk v0.19.0",
    "matrix-sdk-base v0.19.0",
    "keeper-core v0.13.1 (/repo/src-tauri/crates/keeper-core)",
    "keeper-notes v0.13.1 (/repo/src-tauri/crates/keeper-notes)",
    "keeper-agents v0.13.1 (/repo/src-tauri/crates/keeper-agents)",
    "keeper-sync v0.13.1 (/repo/src-tauri/crates/keeper-sync)",
    "keeper-agent v0.13.1 (/repo/src-tauri/crates/keeper-agent)",
    "async-std v1.13.0",
    "smol v2.0.2",
    # Underscore and digit suffixes are of the family too.
    "tokio_util2 v0.1.0",
    "futures_lite v2.6.0",
    "loro_internal v1.21.1",
    "syncular_client v0.97.0",
    "tauri-plugin-fs2 v2.0.0",
    "hyper_util v0.1.17",
    "gix_hash2 v0.20.0",
    "matrix-sdk-crypto2 v0.19.0",
    "schemars-derive2 v1.2.1",
    "async-std_macros v1.0.0",
]


def run(tree):
    with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False) as handle:
        handle.write(tree)
        path = handle.name
    try:
        env = dict(os.environ, KEEPER_A2UI_API_TREE=path)
        return subprocess.run([sys.executable, str(SCRIPT)], env=env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    finally:
        os.unlink(path)


def main():
    green = run(LEAN)
    assert green.returncode == 0, green.stdout
    assert "check:a2ui-api-lean passed" in green.stdout, green.stdout
    for line in BANNED:
        name = line.split(" v", 1)[0]
        red = run(LEAN + line + "\n")
        assert red.returncode != 0, f"{name} passed:\n{red.stdout}"
        assert f"resolves {name} (" in red.stdout, f"{name} not named:\n{red.stdout}"
        assert "passed" not in red.stdout, red.stdout
    both = run(LEAN + BANNED[1] + "\n" + BANNED[11] + "\n")
    assert "resolves schemars, tokio (" in both.stdout, both.stdout
    # Look-alikes of a banned family pass: only whole crate names are matched.
    alike = run(
        LEAN
        + "tokioish v0.1.0\nkeeper-core-adapter v0.13.1\nhyperlocal v0.9.0\n"
        + "smol_str v0.3.2\nasync-trait v0.1.89\nfutures2 v0.1.0\n"
    )
    assert alike.returncode == 0, alike.stdout
    # A tree without the crate is a broken run, never a pass.
    empty = run("serde v1.0.228\n")
    assert empty.returncode != 0 and "passed" not in empty.stdout, empty.stdout
    print("check:a2ui-api-lean self-tests passed")


if __name__ == "__main__":
    main()
