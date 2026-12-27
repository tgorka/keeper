#!/usr/bin/env python3
"""The vendored libsqlite3-sys is the published one but for its one changed line (D-118).

Nobody else watches it: `cargo deny` does not look at a copy. The check holds
every file of `tools/libsqlite3-sys` against `PUBLISHED.sha256`, the sums of the
published package, and that list against the sum below. Where Cargo has the
package itself in its cache, the list is made anew from it and compared.
The lock may hold one SQLCipher alone: 4.21, the one with today's SQLite.

KEEPER_SQLCIPHER_ROOT names another tree, for the self-test; KEEPER_SQLCIPHER_CRATE
the package.
"""
import hashlib
import os
from pathlib import Path
import sys
import tarfile
import tomllib

ROOT = Path(os.environ.get("KEEPER_SQLCIPHER_ROOT", Path(__file__).resolve().parents[1]))
COPY = ROOT / "tools/libsqlite3-sys"
SUMS = "PUBLISHED.sha256"
# keeper's own files in the copy, and what it leaves out of the package.
ADDED = {"VENDORED.md", SUMS}
LEFT_OUT = {"Cargo.lock"}

VERSION = "0.39.1"
PACKAGE = f"libsqlite3-sys-{VERSION}"
PACKAGE_SUM = "14a5f01b87b92705d07b433c06f96cbc764637d81a0bffb5734ce17cf0f9a2b3"
SUMS_SUM = "d61c16bf1001f8a1d3d86e2b191d17728fa9d5ea549b02d1a591cdd9d3e023b3"

CHANGED = "Cargo.toml"
PUBLISHED_LINE = b'[build-dependencies.sqlcipher-src]\nversion = "=419.0.6"\n'
OUR_LINE = b'[build-dependencies.sqlcipher-src]\nversion = "=421.0.0"\n'

SQLCIPHER = "421.0.0+sqlcipher-4.21.0-sqlite-3.54.1-libtomcrypt-1.18.2"
SQLCIPHER_SUM = "dbcf02307df45f68565e0dcba007c21db0973d911f1fd5956b24a2cea3f3f899"


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def cached_package() -> Path | None:
    named = os.environ.get("KEEPER_SQLCIPHER_CRATE")
    if named is not None:
        return Path(named) if named else None
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    return next(iter(sorted(home.glob(f"registry/cache/*/{PACKAGE}.crate"))), None)


def package_sums(package: Path) -> dict[str, str]:
    with tarfile.open(package) as tar:
        files = {}
        for member in tar.getmembers():
            if member.isfile():
                name = member.name.removeprefix(f"{PACKAGE}/")
                files[name] = sha256(tar.extractfile(member).read())
    return {name: sum_ for name, sum_ in files.items() if name not in LEFT_OUT}


def check_copy(errors: list[str]) -> str:
    listed = (COPY / SUMS).read_bytes()
    if sha256(listed) != SUMS_SUM:
        errors.append(f"{SUMS} is not the list this script knows")
    published = {}
    for line in listed.decode().splitlines():
        sum_, name = line.split("  ", 1)
        published[name] = sum_

    package, source = cached_package(), "the list"
    if package is not None:
        if sha256(package.read_bytes()) != PACKAGE_SUM:
            errors.append(f"{package.name} is not the published package")
        elif package_sums(package) != published:
            errors.append(f"{SUMS} does not list what the published package holds")
        else:
            source = "the list and the package itself"

    found = {str(path.relative_to(COPY)) for path in COPY.rglob("*") if path.is_file()}
    for name in sorted(found - set(published) - ADDED):
        errors.append(f"{name} is not in the published package")
    for name in sorted(set(published) - found):
        errors.append(f"{name} of the published package is missing")
    for name in sorted(found & set(published)):
        data = (COPY / name).read_bytes()
        if name == CHANGED:
            if data.count(OUR_LINE) != 1:
                errors.append(f"{name} does not ask for sqlcipher-src =421.0.0")
            data = data.replace(OUR_LINE, PUBLISHED_LINE)
        if sha256(data) != published[name]:
            errors.append(f"{name} differs from the published package")
    return source


def check_use(errors: list[str]) -> None:
    manifest = tomllib.loads((ROOT / "src-tauri/Cargo.toml").read_text(encoding="utf-8"))
    patch = manifest.get("patch", {}).get("crates-io", {}).get("libsqlite3-sys")
    if patch != {"path": "../tools/libsqlite3-sys"}:
        errors.append("src-tauri/Cargo.toml does not take libsqlite3-sys from the copy")
    lock = tomllib.loads((ROOT / "src-tauri/Cargo.lock").read_text(encoding="utf-8"))
    packages = {}
    for package in lock["package"]:
        packages.setdefault(package["name"], []).append(package)
    # Cargo falls back to the published crate, with a warning alone, once
    # somebody asks for a version the copy does not satisfy.
    bindings = [(p["version"], p.get("source")) for p in packages.get("libsqlite3-sys", [])]
    if bindings != [(VERSION, None)]:
        errors.append(f"the lock takes libsqlite3-sys from elsewhere: {bindings}")
    ciphers = [(p["version"], p.get("checksum")) for p in packages.get("sqlcipher-src", [])]
    if ciphers != [(SQLCIPHER, SQLCIPHER_SUM)]:
        errors.append(f"the lock holds another SQLCipher than 4.21.0: {ciphers}")


def main() -> int:
    errors: list[str] = []
    source = check_copy(errors)
    check_use(errors)
    for error in errors:
        print(f"check:sqlcipher-pin: {error}", file=sys.stderr)
    if errors:
        return 1
    print(f"check:sqlcipher-pin: libsqlite3-sys {VERSION} as published but for one line ({source}); SQLCipher 4.21.0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
