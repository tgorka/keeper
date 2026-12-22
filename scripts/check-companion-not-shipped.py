#!/usr/bin/env python3
"""No file of T3 Code's server is in a keeper artefact (CO/AD-11, companion 3.1).

keeper's companion connects to T3 Code, a separate program whose release
archive holds parts keeper may not redistribute. keeper pins that archive
(nix/companion/t3.json) and never ships a file of it.

    scripts/check-companion-not-shipped.py                  the tracked files of this repository
    scripts/check-companion-not-shipped.py <artefact>...    a file, a folder, a tar or a zip

An artefact fails when it holds, at any depth of nested archives, a file whose
content is in nix/companion/t3-files.txt. Of a 64-bit program or library, for
Linux (ELF) or macOS (Mach-O), its machine code is enough: packaging for Nix
rewrites where such a file finds its libraries, and signing for a Mac adds a
signature, and both leave the code as it was.

Exit 0: clean. 1: a file of T3 Code was found, and is named. 2: the check
could not be made. That is also the answer to an archive this script cannot
open, a .dmg or a .zst for one: check what it was made from.

    scripts/check-companion-not-shipped.py --write-list <t3 archive>...

writes nix/companion/t3-files.txt (scripts/pin-companion.sh runs it). Files
that keeper's own npm packages also hold byte for byte are not T3's (both ship
pdf.js) and are left out, so it needs `bun install` first.
"""
import bz2
from contextlib import contextmanager
import gzip
import hashlib
import json
import lzma
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[1]
# The folder of the pin and the list; the self-test names its own.
PIN_DIR = Path(os.environ.get("KEEPER_COMPANION_PIN_DIR", ROOT / "nix" / "companion"))
PIN = PIN_DIR / "t3.json"
LIST = PIN_DIR / "t3-files.txt"

# 64 bits of the SHA-256: a chance match is out of reach, and the list stays small.
DIGITS = 16
CHUNK = 1 << 20
SHOWN = 20
LC_SEGMENT_64 = 0x19

COMPRESSED = ((b"\x1f\x8b", gzip.open), (b"\xfd7zXZ\x00", lzma.open), (b"BZh", bz2.open))
# (offset, magic) of the archives this script cannot open.
CLOSED = {
    "a zstd file": (0, b"\x28\xb5\x2f\xfd"),
    "a 7z archive": (0, b"7z\xbc\xaf\x27\x1c"),
    "an ar archive": (0, b"!<arch>\n"),
    "a squashfs image": (0, b"hsqs"),
    "an AppImage": (8, b"AI\x02"),
}


class CannotCheck(Exception):
    pass


def digest(stream, size: int = -1) -> str:
    """The listed form of the hash of the next `size` bytes, or of all that is left."""
    sha = hashlib.sha256()
    while size and (chunk := stream.read(CHUNK if size < 0 else min(CHUNK, size))):
        sha.update(chunk)
        size -= len(chunk) if size > 0 else 0
    return sha.hexdigest()[:DIGITS]


def machine_code(stream) -> "str | None":
    """The listed hash of the machine code of a 64-bit ELF or Mach-O file."""
    stream.seek(0)
    head = stream.read(64)
    if len(head) == 64 and head.startswith(b"\x7fELF\x02\x01"):
        place = elf_text(stream, head)
    elif len(head) >= 32 and head.startswith(b"\xcf\xfa\xed\xfe"):
        place = macho_text(stream, head)
    else:
        return None
    if place is None or place[1] == 0:
        return None
    stream.seek(place[0])
    return digest(stream, place[1])


def elf_text(stream, head: bytes) -> "tuple[int, int] | None":
    """Offset and size of the .text section."""
    table = struct.unpack_from("<Q", head, 0x28)[0]
    size, count, names = struct.unpack_from("<HHH", head, 0x3A)
    sections = []
    for index in range(count):
        stream.seek(table + index * size)
        # name, type, flags, address, offset, size
        sections.append(struct.unpack("<IIQQQQ", stream.read(40)))
    if names >= len(sections):
        return None
    for name, _, _, _, offset, length in sections:
        stream.seek(sections[names][4] + name)
        if stream.read(6) == b".text\0":
            return offset, length
    return None


def macho_text(stream, head: bytes) -> "tuple[int, int] | None":
    """Offset and size of the __text section of the __TEXT segment."""
    count, size = struct.unpack_from("<II", head, 16)
    stream.seek(32)
    commands = stream.read(size)
    at = 0
    for _ in range(count):
        command, length = struct.unpack_from("<II", commands, at)
        if command == LC_SEGMENT_64:
            for index in range(struct.unpack_from("<I", commands, at + 64)[0]):
                # section and segment name, address, size, offset
                name, segment, _, extent, offset = struct.unpack_from(
                    "<16s16sQQI", commands, at + 72 + index * 80
                )
                if name.rstrip(b"\0") == b"__text" and segment.rstrip(b"\0") == b"__TEXT":
                    return offset, extent
        if length < 8:
            break
        at += length
    return None


def fingerprints(stream) -> set[str]:
    stream.seek(0)
    return {digest(stream), machine_code(stream)} - {None}


def members(name: str, stream):
    """(name, stream) of each file inside an archive; nothing for any other file."""
    stream.seek(0)
    head = stream.read(512)
    stream.seek(0)
    for kind, (offset, magic) in CLOSED.items():
        if head[offset:].startswith(magic):
            raise CannotCheck(f"{name} is {kind}, which this script cannot open")
    if name.endswith(".dmg"):
        raise CannotCheck(f"{name}: a .dmg cannot be read; check the .app it was made from")
    if head.startswith(b"PK\x03\x04"):
        with zipfile.ZipFile(stream) as archive:
            for info in archive.infolist():
                if not info.is_dir():
                    with archive.open(info) as member:
                        yield f"{name}/{info.filename}", member
        return
    for magic, opener in COMPRESSED:
        if head.startswith(magic):
            with opener(stream) as inner:
                yield name, inner
            return
    if head[257:262] == b"ustar":
        with tarfile.open(fileobj=stream, mode="r:") as archive:
            for info in archive:
                if info.isfile():
                    yield f"{name}/{info.name}", archive.extractfile(info)


@contextmanager
def copy_of(stream):
    """A member of an archive as a file of its own: read more than once, its own stream starts over."""
    with tempfile.TemporaryFile() as copy:
        shutil.copyfileobj(stream, copy, CHUNK)
        yield copy


def scan(name: str, stream, listed: frozenset[str], found: list[str]) -> int:
    """Look at one file and at every file inside it; answers how many files that was."""
    if fingerprints(stream) & listed:
        found.append(name)
        return 1
    count = 1
    for member, inner in members(name, stream):
        with copy_of(inner) as copy:
            count += scan(member, copy, listed, found)
    return count


def files_of(artefact: Path) -> list[Path]:
    if artefact.is_dir():
        files = [p for p in sorted(artefact.rglob("*")) if p.is_file() and not p.is_symlink()]
        if not files:
            raise CannotCheck(f"{artefact} holds no file")
        return files
    if not artefact.is_file():
        raise CannotCheck(f"{artefact} does not exist")
    return [artefact]


def tracked_files() -> list[Path]:
    out = subprocess.run(
        ["git", "-C", str(ROOT), "ls-files", "-z"], check=True, stdout=subprocess.PIPE
    ).stdout
    paths = [ROOT / os.fsdecode(name) for name in out.split(b"\0") if name]
    return [p for p in paths if p.is_file() and not p.is_symlink()]


def heading(version: str) -> str:
    return f"# T3 Code {version}: "


def read_list() -> frozenset[str]:
    version = json.loads(PIN.read_text(encoding="utf-8"))["version"]
    lines = LIST.read_text(encoding="utf-8").splitlines()
    if not lines or not lines[0].startswith(heading(version)):
        raise CannotCheck(
            f"{LIST.name} is not the list of the pinned {version}: run scripts/pin-companion.sh"
        )
    listed = frozenset(line for line in lines if not line.startswith("#"))
    if not listed:
        raise CannotCheck(f"{LIST.name} lists no file")
    return listed


def write_list(archives: list[Path]) -> None:
    packages = ROOT / "node_modules"
    if not packages.is_dir():
        raise CannotCheck("node_modules is missing: run `bun install` first")
    keepers = set()
    for path in packages.rglob("*"):
        if path.is_file() and not path.is_symlink():
            with path.open("rb") as stream:
                keepers |= fingerprints(stream)
    listed = set()
    for archive in archives:
        with tarfile.open(archive) as tar:
            for info in tar:
                if info.isfile() and info.size:
                    with copy_of(tar.extractfile(info)) as copy:
                        listed |= fingerprints(copy)
    listed -= keepers
    version = json.loads(PIN.read_text(encoding="utf-8"))["version"]
    LIST.write_text(
        f"{heading(version)}the first {DIGITS} hex digits of the SHA-256 of each file in the\n"
        "# archives of t3.json, and of the machine code of each program. Written\n"
        "# by scripts/pin-companion.sh; read by scripts/check-companion-not-shipped.py.\n"
        + "\n".join(sorted(listed))
        + "\n",
        encoding="utf-8",
    )
    print(f"{LIST.name}: {len(listed)} hashes of T3 Code {version}")


def main(arguments: list[str]) -> int:
    if arguments[:1] == ["--write-list"]:
        if not arguments[1:]:
            raise CannotCheck("--write-list needs the archives")
        write_list([Path(a) for a in arguments[1:]])
        return 0
    listed = read_list()
    files = [f for a in arguments for f in files_of(Path(a))] if arguments else tracked_files()
    found: list[str] = []
    count = 0
    for path in files:
        with path.open("rb") as stream:
            count += scan(str(path), stream, listed, found)
    for name in found[:SHOWN]:
        print(f"error: {name} is a file of T3 Code", file=sys.stderr)
    if len(found) > SHOWN:
        print(f"error: and {len(found) - SHOWN} more", file=sys.stderr)
    if found:
        print(
            "keeper never redistributes T3 Code (docs/companion.md): take these files out.",
            file=sys.stderr,
        )
        return 1
    print(f"no file of T3 Code in {', '.join(arguments) or 'the repository'} ({count} files)")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (
        CannotCheck,
        OSError,
        EOFError,
        struct.error,
        tarfile.TarError,
        zipfile.BadZipFile,
        zlib.error,
        lzma.LZMAError,
    ) as error:
        print(f"error: the check could not be made: {error}", file=sys.stderr)
        sys.exit(2)
