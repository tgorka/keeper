#!/usr/bin/env python3
"""On-disk self-tests for scripts/check-sqlcipher-pin.py: each change is refused."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/check-sqlcipher-pin.py"
COPY = "tools/libsqlite3-sys"


def run(tree: Path, package: str | None = "") -> tuple[bool, str]:
    env = dict(os.environ, KEEPER_SQLCIPHER_ROOT=str(tree))
    env.pop("KEEPER_SQLCIPHER_CRATE", None)
    if package is not None:
        env["KEEPER_SQLCIPHER_CRATE"] = package
    result = subprocess.run([sys.executable, str(SCRIPT)], env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return result.returncode == 0, result.stdout


def swap(path: Path, old: str, new: str) -> None:
    text = path.read_text(encoding="utf-8")
    assert old in text, f"{path} has no {old!r}"
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def crate_from_registry(tree: Path) -> None:
    swap(tree / "src-tauri/Cargo.lock", 'name = "libsqlite3-sys"\nversion = "0.39.1"\n',
         'name = "libsqlite3-sys"\nversion = "0.39.1"\n'
         'source = "registry+https://github.com/rust-lang/crates.io-index"\n')


CASES = [
    ("a turned byte in the C code", "sqlite3/sqlite3.c differs",
     lambda t: swap(t / COPY / "sqlite3/sqlite3.c", "SQLite", "SQLitE")),
    ("a second change in the manifest", "Cargo.toml differs",
     lambda t: swap(t / COPY / "Cargo.toml", 'rust-version', '# rust-version')),
    ("the version upstream pins", "does not ask for sqlcipher-src =421.0.0",
     lambda t: swap(t / COPY / "Cargo.toml", "=421.0.0", "=419.0.6")),
    ("a file more", "extra.rs is not in the published package",
     lambda t: (t / COPY / "src/extra.rs").write_text("")),
    ("a file less", "build.rs of the published package is missing",
     lambda t: (t / COPY / "build.rs").unlink()),
    ("a list made to fit", "is not the list this script knows",
     lambda t: swap(t / COPY / "PUBLISHED.sha256", "LICENSE", "LICENCE")),
    ("no patch", "does not take libsqlite3-sys from the copy",
     lambda t: swap(t / "src-tauri/Cargo.toml",
                    'libsqlite3-sys = { path = "../tools/libsqlite3-sys" }\n', "")),
    ("the published crate in the lock", "takes libsqlite3-sys from elsewhere", crate_from_registry),
    ("SQLCipher 4.19 in the lock", "another SQLCipher than 4.21.0",
     lambda t: swap(t / "src-tauri/Cargo.lock", "421.0.0+sqlcipher-4.21.0-sqlite-3.54.1",
                    "419.0.6+sqlcipher-4.19.0-sqlite-3.53.4")),
]


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-sqlcipher-pin-") as temporary:
        whole = Path(temporary) / "whole"
        shutil.copytree(ROOT / COPY, whole / COPY)
        (whole / "src-tauri").mkdir()
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copy(ROOT / "src-tauri" / name, whole / "src-tauri" / name)
        for package in ("", None):
            ok, said = run(whole, package)
            assert ok, f"the tree as it is was refused:\n{said}"
        for at, (label, expected, change) in enumerate(CASES):
            tree = Path(temporary) / str(at)
            shutil.copytree(whole, tree)
            change(tree)
            ok, said = run(tree)
            assert not ok, f"{label} passed"
            assert expected in said, f"{label}: no {expected!r} in:\n{said}"
            shutil.rmtree(tree)
        other = Path(temporary) / "libsqlite3-sys-0.39.1.crate"
        other.write_bytes(b"another package")
        ok, said = run(whole, str(other))
        assert not ok and "is not the published package" in said, said
    print(f"check-sqlcipher-pin-test: {len(CASES) + 1} changes refused, the tree as it is accepted")


if __name__ == "__main__":
    main()
