#!/usr/bin/env python3
"""On-disk self-tests for scripts/check-companion-not-shipped.py, with a made-up archive."""
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "check-companion-not-shipped.py"
THEIRS = b"a file only T3 Code's archive holds\n"
OURS = b"a file of keeper\n"
CODE = b"the machine code of a program of theirs"


def check(pin_dir: Path, *arguments: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *arguments],
        env=dict(os.environ, KEEPER_COMPANION_PIN_DIR=str(pin_dir)),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )


def expect(result: subprocess.CompletedProcess, code: int, text: str, label: str) -> None:
    assert result.returncode == code, f"{label}: exit {result.returncode}, not {code}:\n{result.stdout}"
    assert text in result.stdout, f"{label}: no {text!r} in:\n{result.stdout}"


def mac_program(code: bytes, signature: bytes) -> bytes:
    """A 64-bit Mach-O file: __TEXT with __cstring and __text, and a signature behind them."""
    start = 32 + 72 + 2 * 80 + 16

    def section(name: bytes, size: int, offset: int) -> bytes:
        return struct.pack("<16s16sQQI", name, b"__TEXT", 0, size, offset).ljust(80, b"\0")

    strings = b"a string of the program\0"
    segment = struct.pack("<II16sQQQQIIII", 0x19, 72 + 2 * 80, b"__TEXT", 0, 0, 0, 0, 5, 5, 2, 0)
    segment += section(b"__cstring", len(strings), start)
    segment += section(b"__text", len(code), start + len(strings))
    end = start + len(strings) + len(code)
    # LC_CODE_SIGNATURE, which signing again rewrites with the signature itself.
    signed = struct.pack("<IIII", 0x1D, 16, end, len(signature))
    head = struct.pack("<IIIIIIII", 0xFEEDFACF, 0x0100000C, 0, 2, 2, len(segment + signed), 0, 0)
    return head + segment + signed + strings + code + signature


def program(code: bytes, loader: bytes) -> bytes:
    """A 64-bit ELF file with the sections .text and .interp."""
    names = b"\0.text\0.interp\0.shstrtab\0"
    contents = ((b".interp", loader), (b".text", code), (b".shstrtab", names))
    offset = 64
    table = struct.pack("<IIQQQQ", 0, 0, 0, 0, 0, 0).ljust(64, b"\0")
    for name, content in contents:
        entry = struct.pack("<IIQQQQ", names.index(name + b"\0"), 1, 0, 0, offset, len(content))
        table += entry.ljust(64, b"\0")
        offset += len(content)
    head = b"\x7fELF\x02\x01".ljust(0x28, b"\0") + struct.pack("<Q", offset)
    head = head.ljust(0x3A, b"\0") + struct.pack("<HHH", 64, len(contents) + 1, len(contents))
    return head + b"".join(content for _, content in contents) + table


def tar_of(files: dict[str, bytes], mode: str = "w:gz") -> bytes:
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode=mode) as archive:
        for name, content in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(content)
            archive.addfile(info, io.BytesIO(content))
    return out.getvalue()


def zip_of(files: dict[str, bytes]) -> bytes:
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, content in files.items():
            archive.writestr(name, content)
    return out.getvalue()


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-companion-not-shipped-") as temporary:
        tree = Path(temporary)
        pin = tree / "pin"
        pin.mkdir()
        (pin / "t3.json").write_text(json.dumps({"version": "9.9.9"}))
        hashes = [hashlib.sha256(content).hexdigest()[:16] for content in (THEIRS, CODE)]
        (pin / "t3-files.txt").write_text("\n".join(["# T3 Code 9.9.9: a list", *hashes, ""]))

        def artefact(name: str, content: bytes) -> str:
            path = tree / "out" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
            return str(path)

        clean = {"keeper/bin/keeper": OURS, "keeper/empty": b""}
        dirty = {**clean, "keeper/share/x.js": THEIRS}

        for name, content in (
            ("clean.tar.gz", tar_of(clean)),
            ("clean.tar.xz", tar_of(clean, "w:xz")),
            ("clean.apk", zip_of(clean)),
            ("keeper-cli", program(b"the machine code of keeper", b"/lib64/ld-linux-x86-64.so.2")),
            ("keeper-mac", mac_program(b"the machine code of keeper", b"keeper's signature")),
        ):
            expect(check(pin, artefact(name, content)), 0, "no file of T3 Code", name)

        for name, content, member in (
            ("x.js", THEIRS, "x.js is a file of T3 Code"),
            ("x.js.gz", gzip.compress(THEIRS), "x.js.gz is a file"),
            ("dirty.tar", tar_of(dirty, "w:"), "dirty.tar/keeper/share/x.js"),
            ("dirty.tar.gz", tar_of(dirty), "dirty.tar.gz/keeper/share/x.js"),
            ("dirty.tar.xz", tar_of(dirty, "w:xz"), "dirty.tar.xz/keeper/share/x.js"),
            ("dirty.apk", zip_of(dirty), "dirty.apk/keeper/share/x.js"),
            (
                "nested.tar.gz",
                tar_of({"assets/inner.zip": zip_of({"deep.tar.gz": tar_of(dirty)})}),
                "nested.tar.gz/assets/inner.zip/deep.tar.gz/keeper/share/x.js",
            ),
            # As the Nix package leaves it: another loader path, the same code.
            (
                "patched.tar.gz",
                tar_of({"bin/t3": program(CODE, b"/nix/store/x-glibc/lib/ld-linux-x86-64.so.2")}),
                "patched.tar.gz/bin/t3 is a file",
            ),
            # As a keeper bundle would carry it: signed again, the same code.
            (
                "keeper.app.tar.gz",
                tar_of({"keeper.app/Contents/MacOS/rg": mac_program(CODE, b"keeper's signature")}),
                "keeper.app.tar.gz/keeper.app/Contents/MacOS/rg is a file",
            ),
        ):
            expect(check(pin, artefact(name, content)), 1, member, name)

        # A folder: every file of it, and one dirty file among clean artefacts is enough.
        folder = tree / "keeper.app" / "Contents"
        folder.mkdir(parents=True)
        (folder / "keeper").write_bytes(OURS)
        expect(check(pin, str(folder.parent)), 0, "(1 files)", "clean folder")
        (folder / "Resources").mkdir()
        (folder / "Resources" / "x.js").write_bytes(THEIRS)
        clean_too = artefact("clean.tar.gz", tar_of(clean))
        expect(check(pin, clean_too, str(folder.parent)), 1, "Resources/x.js", "dirty folder")

        # Nothing that was not looked at passes.
        (tree / "nothing").mkdir()
        zstd = b"\x28\xb5\x2f\xfd" + THEIRS
        cut_zip = bytearray(zip_of({"big": bytes(range(256)) * 400}))
        cut_zip[60:200] = b"\xff" * 140
        for label, argument in (
            ("missing", str(tree / "missing")),
            ("empty folder", str(tree / "nothing")),
            ("a .dmg", artefact("keeper.dmg", OURS)),
            ("a .dmg inside", artefact("with-dmg.tar.gz", tar_of({"keeper.dmg": OURS}))),
            ("a zstd file", artefact("keeper.tar.zst", zstd)),
            ("a zstd file inside", artefact("with-zst.apk", zip_of({"assets/x.zst": zstd}))),
            ("an ar archive", artefact("keeper.deb", b"!<arch>\n" + THEIRS)),
            ("a cut archive", artefact("cut.tar.gz", tar_of({"big": os.urandom(200_000)})[:90_000])),
            ("a cut Mac program", artefact("cut-mac", mac_program(CODE, b"")[:40])),
            ("a damaged zip", artefact("damaged.zip", bytes(cut_zip))),
        ):
            expect(check(pin, argument), 2, "could not be made", label)

        # The list belongs to the pinned version.
        (pin / "t3.json").write_text(json.dumps({"version": "9.9.10"}))
        expect(check(pin, clean_too), 2, "scripts/pin-companion.sh", "a stale list")

    # The committed pin: complete, over https, and with its own list.
    pinned = json.loads((ROOT / "nix/companion/t3.json").read_text(encoding="utf-8"))
    assert set(pinned) == {"version", "orchestrationProtocolVersion", "archives"}, pinned.keys()
    assert isinstance(pinned["orchestrationProtocolVersion"], int)
    for system in ("x86_64-linux", "aarch64-darwin"):
        archive = pinned["archives"][system]
        assert re.fullmatch(
            rf"https://github\.com/pingdotgg/t3code/releases/download/v{re.escape(pinned['version'])}/\S+",
            archive["url"],
        ), archive
        assert re.fullmatch(r"sha256-[A-Za-z0-9+/]{43}=", archive["hash"]), archive
    expect(check(ROOT / "nix/companion"), 0, "no file of T3 Code in the repository", "the repository")
    print("check-companion-not-shipped: self-tests passed")


if __name__ == "__main__":
    main()
