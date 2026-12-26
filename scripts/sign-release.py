#!/usr/bin/env -S python3 -I
# SPDX-License-Identifier: Apache-2.0
"""The owner's yes to a macOS release: sign what lies in its draft, and publish it.

  scripts/sign-release.py key        the updater's public key, for tauri.conf.json
  scripts/sign-release.py try        signs a line of text, to see that signing works here
  scripts/sign-release.py v0.15.0    shows the release, asks, signs, publishes

Installed apps update themselves into whatever is signed with one key, usually by the next
morning. So whoever builds a release cannot sign it: `scripts/release-macos.sh` leaves the app
in a draft, unsigned, and this script is run by the owner, on Linux or on a Mac, from a checkout
of their own that nobody else writes to.

The private key is an SSH key (Ed25519) in the owner's 1Password. It never leaves it: 1Password's
SSH agent signs. An update's signature is minisign's, which is two plain Ed25519 signatures, and
those are what an SSH agent gives. So 1Password asks exactly TWICE for a release, if it is set to
ask every time (Settings, Developer, SSH agent, "Ask for approval": every time; the default asks
once for each app and then lets every program in it sign for hours).

What this cannot do:
  - 1Password's question does not say what is signed. A third question, or one while this script
    is not running, is somebody else's: refuse it.
  - The app names its own commit and key. Nobody has checked that it was built from that commit, nor
    that it checks updates with that key alone: both are looked for as text, which catches a wrong
    build and not a dishonest one. Only a second build from the commit could.
  - A signature once made cannot be recalled, also when this script deletes it again.
  - Only the app that updates itself is signed: neither the dmg nor keeper-cli, and nothing keeps
    whoever may change releases from offering apps an older signed one again.
  - A program running as the same user can change `gh`, `op` or the agent's settings. Sign from an
    account in which no agent has a shell, when there is one.

Only Python's standard library, `gh` signed in as the owner, and for the key before this one
(a minisign secret key kept as text) `op`.
"""

import argparse
import base64
import contextlib
import datetime
import gzip
import hashlib
import io
import json
import os
import pathlib
import plistlib
import re
import signal
import socket
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import zlib

# What installed apps up to v0.14.x check with.
OLD_PUBLIC = (
    "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEY3M0U0OEZGNDMzNThDREYKUldUZmpEVkQvMGcrOXc0dkcxbTdFRnpyeWNLTVlVYTJBcm5FQ0lwTVUrMWZlVytpLzIyOS96K1kK"
)
# The last release from the time of that key. Only the new key says what the owner has seen, so changes
# are counted from here until a release is signed with it.
OLD_LAST = "ba95900320f358f8f6269e820a492452bbd9caad"  # v0.14.3
# GitHub may need a moment to tell what it has just done: seconds between two looks.
AGAIN = 3
# Seconds after which a question to GitHub has failed, and a file on its way or a question to the owner.
SHORT, LONG = 120, 1800
# Faster than this no person has answered a question.
QUICK = 0.4
REPO = os.environ.get("KEEPER_RELEASE_REPO", "tgorka/keeper")
# Larger than any release of the app, unpacked.
LIMIT = 2 << 30
# How every updater key begins, as the app carries it.
KEY_LINE = base64.b64encode(b"untrusted comment:")
TAG = r"v\d+\.\d+\.\d+"
CONF = "src-tauri/crates/keeper/tauri.conf.json"
KEY_NAME = os.environ.get("KEEPER_UPDATER_KEY", "keeper-updater")
OLD_KEY = os.environ.get("KEEPER_UPDATER_OLD_KEY", "op://Private/keeper-updater-signing-key")
AGENTS = (
    "~/.1password/agent.sock",
    "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock",
)


class Stop(Exception):
    pass


# What a question to GitHub can end in.
NO_ANSWER = (Stop, OSError, ValueError, LookupError, TypeError)


def plain(text):
    """Nothing from outside may move the cursor, hide a line or turn it round."""
    return "".join(c if c == "\n" or c.isprintable() else "?" for c in str(text))


def say(text=""):
    # A terminal that was closed must not end the work that puts a draft back.
    with contextlib.suppress(OSError):
        print(plain(text), flush=True)


# ── Ed25519 (RFC 8032), to check every signature here before it goes anywhere ──────────

P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
ROOT = pow(2, (P - 1) // 4, P)


def _add(a, b):
    u, v = (a[1] - a[0]) * (b[1] - b[0]) % P, (a[1] + a[0]) * (b[1] + b[0]) % P
    c, d = 2 * a[3] * b[3] * D % P, 2 * a[2] * b[2] % P
    e, f, g, h = v - u, d - c, d + c, v + u
    return e * f % P, g * h % P, f * g % P, e * h % P


def _mul(n, p):
    q = (0, 1, 1, 0)
    while n:
        if n & 1:
            q = _add(q, p)
        p, n = _add(p, p), n >> 1
    return q


def _point(raw):
    y = int.from_bytes(raw, "little")
    sign, y = y >> 255, y & ((1 << 255) - 1)
    if y >= P:
        return None
    x2 = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(x2, (P + 3) // 8, P)
    if (x * x - x2) % P:
        x = x * ROOT % P
    if (x * x - x2) % P or (x == 0 and sign):
        return None
    x = P - x if x & 1 != sign else x
    return x, y, 1, x * y % P


def _bytes(p):
    z = pow(p[2], P - 2, P)
    x, y = p[0] * z % P, p[1] * z % P
    return (y | (x & 1) << 255).to_bytes(32, "little")


BASE = _point((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))


def _hash(*parts):
    return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little")


def verify(public, message, signature):
    a = _point(public) if len(public) == 32 else None
    r = _point(signature[:32]) if len(signature) == 64 else None
    s = int.from_bytes(signature[32:], "little")
    if a is None or r is None or s >= L:
        return False
    left, right = _mul(s, BASE), _add(r, _mul(_hash(signature[:32], public, message) % L, a))
    return _bytes(left) == _bytes(right)


# ── Who signs ──────────────────────────────────────────────────────────────────────────


def _text(raw):
    return struct.pack(">I", len(raw)) + raw


def _take(raw):
    (n,) = struct.unpack(">I", raw[:4])
    if len(raw) < 4 + n:
        raise Stop("the SSH agent's answer breaks off")
    return raw[4 : 4 + n], raw[4 + n :]


class Agent:
    """1Password's SSH agent. The private key stays there; it asks its owner before it signs."""

    def __init__(self, path=None):
        path = path or os.environ.get("KEEPER_SIGN_AGENT")
        known = [path] if path else [os.path.expanduser(p) for p in AGENTS]
        self.path = next((p for p in known if os.path.exists(p)), None)
        if self.path is None:
            raise Stop(
                "1Password's SSH agent is not here. In 1Password: Settings, Developer, "
                "'Use the SSH agent'"
            )

    def _ask(self, body):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(180)
            s.connect(self.path)
            s.sendall(_text(body))
            raw = b""
            while len(raw) < 4 or len(raw) < 4 + struct.unpack(">I", raw[:4])[0]:
                part = s.recv(65536)
                if not part:
                    raise Stop("the SSH agent hung up: was it refused in 1Password?")
                raw += part
        return raw[4:]

    def keys(self):
        """{public key: name}, of the Ed25519 keys only"""
        raw = self._ask(b"\x0b")
        if raw[:1] != b"\x0c":
            raise Stop("the SSH agent does not list its keys")
        (n,), raw, found = struct.unpack(">I", raw[1:5]), raw[5:], {}
        for _ in range(n):
            blob, raw = _take(raw)
            name, raw = _take(raw)
            kind, rest = _take(blob)
            if kind == b"ssh-ed25519":
                found[_take(rest)[0]] = name.decode(errors="replace")
        return found

    def named(self, name):
        found = [k for k, n in self.keys().items() if n == name]
        if len(found) != 1:
            raise Stop(f"1Password's SSH agent offers {len(found)} keys named {name}, not one")
        return found[0]

    def signer(self, public):
        blob = _text(b"ssh-ed25519") + _text(public)

        def sign(message):
            raw = self._ask(b"\x0d" + _text(blob) + _text(message) + struct.pack(">I", 0))
            if raw[:1] != b"\x0e":
                raise Stop("1Password did not sign: refused, locked, or the key is not offered")
            kind, rest = _take(_take(raw[1:])[0])
            if kind != b"ssh-ed25519":
                raise Stop("the SSH agent signed with another kind of key")
            return _take(rest)[0]

        return sign


def old_signer(secret, password, key_id, public):
    """A minisign secret key kept as text, as `tauri signer generate` makes it. In memory only."""
    raw = base64.b64decode(base64.b64decode(secret).decode().strip().split("\n")[1])
    if len(raw) != 158 or raw[:2] != b"Ed" or raw[2:4] != b"Sc" or raw[4:6] != b"B2":
        raise Stop("the old key is not a minisign secret key")
    salt, box = raw[6:38], raw[54:]
    ops, mem = struct.unpack("<QQ", raw[38:54])
    # libsodium's choice of scrypt's numbers from the two limits (pickparams), r = 8.
    ops = max(ops, 32768)
    if ops < mem // 32:
        log2n, p = next(i for i in range(1, 63) if (1 << i) > ops // 32 // 2), 1
    else:
        log2n = next(i for i in range(1, 63) if (1 << i) > mem // 1024 // 2)
        p = min(ops // 4 // (1 << log2n), 0x3FFFFFFF) // 8
    pad = hashlib.scrypt(password.encode(), salt=salt, n=1 << log2n, r=8, p=p, dklen=len(box), maxmem=(1 << 31) - 2)
    kid, seed, pub, check = _split(bytes(a ^ b for a, b in zip(box, pad)), 8, 32, 32, 32)
    if hashlib.blake2b(b"Ed" + kid + seed + pub, digest_size=32).digest() != check:
        raise Stop("the old key does not open: wrong password")
    if (kid, pub) != (key_id, public):
        raise Stop("the old key is not the one installed apps know")
    h = hashlib.sha512(seed).digest()
    a = int.from_bytes(h[:32], "little") & ((1 << 254) - 8) | (1 << 254)

    def sign(message):
        r = _hash(h[32:], message) % L
        big = _bytes(_mul(r, BASE))
        return big + ((r + _hash(big, public, message) * a) % L).to_bytes(32, "little")

    return sign


def _split(raw, *sizes):
    out, at = [], 0
    for n in sizes:
        out.append(raw[at : at + n])
        at += n
    return out


# ── minisign's form, as Tauri's updater reads it ───────────────────────────────────────


def key_id(public):
    """Minisign keys carry a random id; one made from the key needs no second record."""
    return hashlib.blake2b(public, digest_size=8).digest()


def public_line(public):
    kid = key_id(public)
    text = f"untrusted comment: minisign public key: {kid[::-1].hex().upper()}\n"
    text += base64.b64encode(b"Ed" + kid + public).decode() + "\n"
    return base64.b64encode(text.encode()).decode()


def read_public(line):
    raw = base64.b64decode(base64.b64decode(line).decode().strip().split("\n")[1])
    if len(raw) != 42 or raw[:2] != b"Ed":
        raise Stop("the updater's public key cannot be read")
    return raw[2:10], raw[10:]


def fingerprint(public):
    """As 1Password and ssh-keygen show it."""
    blob = _text(b"ssh-ed25519") + _text(public)
    return "SHA256:" + base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")


def signed_comment(text, known):
    """(the key of `known` that made this `.sig`, its trusted comment). The comment is signed too."""
    lines = base64.b64decode(text).decode().split("\n")
    raw, comment = base64.b64decode(lines[1]), lines[2].removeprefix("trusted comment: ")
    for kid, public in known:
        if raw[2:10] == kid and verify(public, raw[10:] + comment.encode(), base64.b64decode(lines[3])):
            return (kid, public), comment
    raise Stop("the last release is not signed with a key of yours. Somebody else published it")


def signature(sign, kid, public, digest, comment):
    """The text of a `.sig`, checked before it is handed out."""
    first = sign(digest)
    second = sign(first + comment.encode())
    if not verify(public, digest, first) or not verify(public, first + comment.encode(), second):
        raise Stop("the signature does not fit the key: nothing was uploaded")
    lines = [
        "untrusted comment: signature from tauri secret key",
        base64.b64encode(b"ED" + kid + first).decode(),
        f"trusted comment: {comment}",
        base64.b64encode(second).decode(),
    ]
    return base64.b64encode(("\n".join(lines) + "\n").encode()).decode()


# ── The release ────────────────────────────────────────────────────────────────────────


def run(*args):
    limit = SHORT if args[0] == "gh" and not {"upload", "download"} & {*args} else LONG
    try:
        r = subprocess.run(args, capture_output=True, text=True, check=False, timeout=limit)
    except subprocess.TimeoutExpired:
        raise Stop(f"{args[0]} {args[1]}: no end within {limit} seconds") from None
    if r.returncode:
        raise Stop(f"{args[0]} {args[1]}: {r.stderr.strip()[-300:]}")
    return r.stdout


def api(path):
    return json.loads(run("gh", "api", f"repos/{REPO}/{path}"))


def conf_at(ref):
    return json.loads(base64.b64decode(api(f"contents/{CONF}?ref={ref}")["content"]))


def numbers(version):
    return tuple(int(n) for n in version.split("."))


def digests(path):
    sha, blake = hashlib.sha256(), hashlib.blake2b(digest_size=64)
    with open(path, "rb") as f:
        while part := f.read(1 << 20):
            sha.update(part)
            blake.update(part)
    return sha.hexdigest(), blake.digest()


def unpacked(payload, to):
    """One gzip member, and not more than any release of the app has ever held."""
    stream, size = zlib.decompressobj(31), 0
    with open(payload, "rb") as f, open(to, "wb") as out:
        while (part := f.read(1 << 20)) and not stream.eof:
            while part and not stream.eof:
                data = stream.decompress(part, 1 << 20)
                part, size = stream.unconsumed_tail, size + len(data)
                if size > LIMIT:
                    raise Stop("the payload is larger than any release of the app")
                out.write(data)
    if not stream.eof:
        raise Stop("the payload breaks off")


def repacked(payload, version, commit, when, key_line, scratch):
    """The app, looked at and packed anew. Two programs can read two apps from one odd archive, and
    there is no end to the ways. So the archive that was built is only read here, once, and what
    gets signed is one that this script has written itself, from the very files it has looked at."""
    tar, new = pathlib.Path(scratch, "payload.tar"), pathlib.Path(scratch, "new", payload_name(version))
    unpacked(payload, tar)
    new.parent.mkdir()
    seen, no_folders, program = set(), set(), None
    with tarfile.open(tar, "r:") as t:
        members = t.getmembers()
        for m in members:
            parts = m.name.split("/")
            one = m.name.casefold()  # the Mac's disk takes no notice of case
            if parts[0] != "keeper.app" or not {"", ".", ".."}.isdisjoint(parts):
                raise Stop("the payload holds something beside keeper.app")
            if not (m.isreg() or m.isdir() or m.issym()):
                raise Stop(f"the payload holds something that is no plain file: {m.name}")
            if not (m.name + m.linkname).isprintable() or not (m.name + m.linkname).isascii():
                # Letters outside ASCII have more than one spelling for one file on the Mac's disk.
                raise Stop("a name in the payload holds odd characters")
            if one in seen:
                raise Stop(f"the payload holds {m.name} twice")
            seen.add(one)
            if not m.isdir():
                no_folders.add(one)
            if m.issym() and (m.linkname in ("", ".") or m.linkname.startswith("/") or ".." in m.linkname.split("/")):
                raise Stop(f"a link in the payload leads out of it: {m.name}")
        if any(one.startswith(file + "/") for file in no_folders for one in seen):
            raise Stop("the payload puts a file into something that is no folder")
        if "keeper.app/Contents/Info.plist" not in [m.name for m in members if m.isreg()]:
            raise Stop("the payload has no keeper.app/Contents/Info.plist")
        info = plistlib.load(t.extractfile("keeper.app/Contents/Info.plist"))
        main = f"keeper.app/Contents/MacOS/{info['CFBundleExecutable']}"
        with gzip.GzipFile(new, "wb", compresslevel=6, mtime=0) as z, tarfile.open(fileobj=z, mode="w:", format=tarfile.PAX_FORMAT) as out:
            for m in members:
                fresh = tarfile.TarInfo(m.name)
                fresh.type = tarfile.DIRTYPE if m.isdir() else tarfile.SYMTYPE if m.issym() else tarfile.REGTYPE
                fresh.mode = 0o755 if m.isdir() or m.mode & 0o100 else 0o644
                fresh.linkname = m.linkname if m.issym() else ""
                fresh.mtime = when  # the commit's: the same bytes each time, and another date each release
                if not m.isreg():
                    out.addfile(fresh)
                    continue
                data = t.extractfile(m).read()
                fresh.size = len(data)
                out.addfile(fresh, io.BytesIO(data))
                if m.name == main:
                    program = data
    if info["CFBundleShortVersionString"] != version:
        raise Stop(f"the app inside says version {info['CFBundleShortVersionString']}, not {version}")
    if program is None:
        raise Stop(f"the payload has no {main}")
    name = commit[:12].encode()
    if re.search(name + rb"[0-9a-f]*-dirty", program):
        raise Stop("the app inside was built from a changed tree (-dirty)")
    if name not in program:
        raise Stop(f"the app inside does not name the tag's commit {commit[:12]}")
    # Looked for as text: this catches a wrong build, not a dishonest one.
    if not program.count(key_line.encode()) or program.count(key_line.encode()) != program.count(KEY_LINE):
        raise Stop("the app inside checks with another key than its tree says")
    return new


def last_release(mine):
    """(tag, commit, key line): what installed apps run, and the key baked into it that they check
    with. Proven by its signature, for whoever may publish may also call something else the last one."""
    tag = api("releases/latest")["tag_name"]
    if not re.fullmatch(TAG, tag):
        raise Stop(f"the last release at GitHub is called {tag}, which is no release of the app")
    with tempfile.TemporaryDirectory(prefix="keeper-last-") as tmp:
        run("gh", "release", "download", tag, "--repo", REPO, "--pattern", "latest.json", "--dir", tmp)
        manifest = json.loads(pathlib.Path(tmp, "latest.json").read_text())
    old = read_public(OLD_PUBLIC)
    signer, comment = signed_comment(manifest["platforms"]["darwin-aarch64"]["signature"], [mine, old])
    fields = dict(f.split(":", 1) for f in comment.split("\t"))
    if fields.get("file") != payload_name(tag[1:]):
        raise Stop(f"the signature of {tag} is that of another file: {fields.get('file')}")
    commit = fields.get("commit", OLD_LAST)
    baked = conf_at(commit)["plugins"]["updater"]["pubkey"]
    if baked not in (OLD_PUBLIC, public_line(mine[1])):
        raise Stop("installed apps check with a key that is not yours")
    if signer != mine:
        say(f"note: {tag} is signed with the old key. Changes are counted from v0.14.3.")
        commit = OLD_LAST
    return tag, commit, baked


def payload_name(version):
    return f"keeper_{version}_aarch64.app.tar.gz"


def release(tag, ask):
    if not re.fullmatch(TAG, tag):
        raise Stop(f"{tag} is no release tag (v1.2.3)")
    version, name = tag[1:], payload_name(tag[1:])
    # Said first: whatever stops this start, they lie there.
    if left := sorted({f for is_draft, files in releases(tag) if is_draft for f in files} & {f"{name}.sig", "latest.json"}):
        say(f"LEFT in the draft, signed in an earlier start: {', '.join(left)}. If this one does not publish, delete them at GitHub.")
    agent = Agent()
    mine = agent.named(KEY_NAME)
    mine = (key_id(mine), mine)
    there = draft(tag)
    if name not in there:
        raise Stop(f"the draft has no {name}: scripts/release-macos.sh {tag} puts it there")
    commit = api(f"commits/{tag}")
    sha = commit["sha"]
    if api(f"compare/{sha}...main")["status"] not in ("ahead", "identical"):
        raise Stop(f"{tag} names commit {sha[:12]}, which is not on main")
    conf = conf_at(sha)
    if conf["version"] != version:
        raise Stop(f"the tree of {tag} says version {conf['version']}")
    last, last_sha, baked = last_release(mine)
    if numbers(version) <= numbers(last[1:]):
        raise Stop(f"{tag} is not newer than {last}, which is what apps have")
    # Compared as written, letter for letter: two programs can read two keys from one odd line.
    my_line = public_line(mine[1])
    taught = conf["plugins"]["updater"]["pubkey"]
    if taught not in (baked, my_line):
        raise Stop("this release would teach apps a key that is not yours")
    if baked != my_line and not hasattr(hashlib, "scrypt"):
        raise Stop("this Python cannot open the old key (no scrypt). Use Linux, or another Python")

    with tempfile.TemporaryDirectory(prefix="keeper-sign-") as tmp, tempfile.TemporaryDirectory() as scratch:
        say(f"Fetching the draft of {tag}, some hundred megabytes ...")
        run("gh", "release", "download", tag, "--repo", REPO, "--dir", tmp)
        sums = {f.name: digests(f) for f in sorted(pathlib.Path(tmp).iterdir())}
        when = datetime.datetime.fromisoformat(commit["commit"]["committer"]["date"].replace("Z", "+00:00"))
        new = repacked(pathlib.Path(tmp, name), version, sha, int(when.timestamp()), taught, scratch)
        changes = api(f"compare/{last_sha}...{sha}")["total_commits"]
        title = (commit["commit"]["message"].splitlines() or [""])[0]
        say(f"keeper {version}, after {last}")
        say(f"  commit   {sha}")
        say(f"           {title[:90]}")
        say(f"  changes  {changes} commits: https://github.com/{REPO}/compare/{last_sha}...{sha}")
        key = read_public(baked)
        say(f"  key      {fingerprint(key[1])}" + ("" if key == mine else ", the old one, which installed apps know"))
        if taught != baked:
            say(f"  NEW KEY  from this release on they check with {fingerprint(mine[1])}")
            say(f"           Is that the fingerprint 1Password shows at {KEY_NAME} in your own vault? If not, stop.")
        say("  sha256")
        for f, (digest, _) in sums.items():
            say(f"    {digest}  {f}" + ("  (in the draft)" if f == name else ""))
        ready = digests(new)
        say(f"    {ready[0]}  {name}  (packed anew here; this one is signed)")
        others = ("keeper-cli-x86_64-unknown-linux-gnu", f"keeper-{version}-x86_64-linux.tar.gz")
        for f in (o + end for o in others for end in ("", ".sha256")):
            if f not in there:
                say(f"  MISSING  {f}: it cannot be added once this is published")
        say()
        say("The commit is what the app says of itself; nobody has checked that it was built from it.")
        say("Signed and published, it runs on the Macs that update themselves by tomorrow morning.")
        if key == mine:
            say("1Password will ask exactly twice. Refuse a third time.")
        if ask(f"Type {version} to sign and publish it: ") != version:
            raise Stop("nothing was signed")

        say("Fetching it once more, to see that it is the same ...")
        unchanged(tag, sums, scratch)
        sign = asked(agent.signer(mine[1])) if key == mine else old_key(key)
        now = datetime.datetime.now(datetime.timezone.utc)
        comment = f"timestamp:{int(now.timestamp())}\tfile:{name}\tcommit:{sha}"
        text = signature(sign, *key, ready[1], comment)
        manifest = {
            "version": version,
            "notes": f"https://github.com/{REPO}/releases/tag/{tag}",
            "pub_date": now.isoformat(timespec="seconds").replace("+00:00", "Z"),
            "platforms": {
                "darwin-aarch64": {
                    "signature": text,
                    "url": f"https://github.com/{REPO}/releases/download/{tag}/{name}",
                }
            },
        }
        sig, latest = pathlib.Path(scratch, f"{name}.sig"), pathlib.Path(scratch, "latest.json")
        sig.write_text(text)
        latest.write_text(json.dumps(manifest, indent=2) + "\n")
        whole = {**sums, name: ready, sig.name: digests(sig), latest.name: digests(latest)}
        approved = False
        draft(tag)
        try:
            say("Signed. Uploading, then fetching it once more ...")
            run("gh", "release", "upload", tag, "--repo", REPO, str(new), str(sig), str(latest), "--clobber")
            unchanged(tag, whole, scratch)
            if api(f"commits/{tag}")["sha"] != sha:
                raise Stop(f"{tag} was moved to another commit while you were looking")
            # What lies there now is what the owner said yes to. From here on nothing is taken back:
            # it may be public at any moment, and a public release must not lose a file.
            approved = True
            run("gh", "release", "edit", tag, "--repo", REPO, "--draft=false", "--latest")
            published(tag, whole)
        except BaseException:
            if approved:
                say(f"It may be public already. Look: https://github.com/{REPO}/releases. If it is a draft still, start again.")
            else:
                put_back(tag, pathlib.Path(tmp, name), whole, (sig.name, latest.name))
            raise


def releases(tag):
    """[(is it a draft, {file: its sha256, or "" when GitHub tells none})]: one tag can have two."""
    return [
        (r["draft"], {a["name"]: (a.get("digest") or "").removeprefix("sha256:") for a in r["assets"] if a["state"] == "uploaded"})
        for r in api("releases?per_page=100")
        if r["tag_name"] == tag
    ]


def draft(tag):
    """The files of the one draft of this tag."""
    found = releases(tag)
    if len(found) != 1:
        raise Stop(f"GitHub has {len(found)} releases of {tag}, not one draft")
    if not found[0][0]:
        raise Stop(f"{tag} is published already")
    return found[0][1]


def differences(files, whole):
    """What GitHub holds against what the owner looked at."""
    return (
        [f"{n} is missing" for n in sorted(whole.keys() - files)]
        + [f"{n} is new" for n in sorted(files.keys() - whole)]
        + [f"{n} is another one" for n in sorted(files.keys() & whole) if files[n] not in ("", whole[n][0])]
    )


def published(tag, whole):
    """GitHub took it. Does it show what the owner looked at? It may need a moment for that."""
    for again in (AGAIN, AGAIN, 0):
        try:
            public = next((files for is_draft, files in releases(tag) if not is_draft), None)
            wrong = "GitHub accepted it, but shows a draft still" if public is None else "; ".join(differences(public, whole))
        except NO_ANSWER as e:
            wrong = f"GitHub accepted it, but does not show it: {e}"
        if not wrong:
            say(f"published: https://github.com/{REPO}/releases/tag/{tag}")
            if unknown := sorted(n for n, digest in public.items() if not digest):
                say(f"GitHub tells no checksum of {', '.join(unknown)}: not compared after publishing.")
            return
        time.sleep(again)
    raise Stop(wrong if wrong.startswith("GitHub") else f"IT IS PUBLIC, and not what you looked at: {wrong}")


def put_back(tag, built, whole, signed):
    """A signed draft that nobody looked at whole must not lie there for somebody to publish. And `gh`
    deletes a file before it uploads the new one, so a broken upload can have taken the built one."""
    url, name = f"https://github.com/{REPO}/releases", built.name

    def look():
        for again in (AGAIN, AGAIN, 0):
            try:
                return releases(tag)
            except NO_ANSWER:
                time.sleep(again)
        return []

    def change(*args, unless=lambda files: False):
        # Each time anew: somebody can publish it between two steps.
        now = look()
        if now and all(is_draft and not unless(files) for is_draft, files in now):
            with contextlib.suppress(*NO_ANSWER):
                run("gh", "release", *args)

    # One more Ctrl-C or a closing terminal must not end this half way; `gh` inherits those two.
    before = [(n, signal.signal(n, signal.SIG_IGN)) for n in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM)]
    try:
        say(f"Putting the draft back. If this does not end and it is a draft still, delete {' and '.join(signed)} there: {url}")
        for f in signed:
            change("delete-asset", tag, f, "--repo", REPO, "--yes")
        # Only into a gap, or over what this script has put there: a newer build stays.
        change("upload", tag, "--repo", REPO, str(built), "--clobber", unless=lambda files: files.get(name) not in (None, whole[name][0]))
        now = look()
        if not now:
            say(f"What GitHub holds now is not known. Look: if it is a draft, delete {' and '.join(signed)} there: {url}")
        if len(now) > 1:
            say(f"GitHub has {len(now)} releases of {tag}. Delete the one that is not yours, then start again: {url}")
        for is_draft, files in now:
            if not is_draft:
                say(f"IT IS PUBLIC, though something went wrong. Look at once: {url}/tag/{tag}")
                say("  " + ("; ".join(differences(files, whole)) or "its files are those you looked at"))
                continue
            if left := sorted(files.keys() & {*signed}):
                say(f"LEFT in the draft, signed: {', '.join(left)}. Delete them at GitHub before anything else.")
            if name in files and files[name] not in (digests(built)[0], whole[name][0]):
                say("The app in the draft is not known to be the one you looked at. It stays there; the next start shows it.")
            elif name not in files and len(now) == 1:
                say(f"The app is gone from the draft: scripts/release-macos.sh {tag}, then start again.")
    finally:
        for n, handler in before:
            signal.signal(n, handler)


def unchanged(tag, sums, scratch):
    """What goes out is what was looked at: nothing in the draft may have changed meanwhile."""
    with tempfile.TemporaryDirectory(dir=scratch) as again:
        run("gh", "release", "download", tag, "--repo", REPO, "--dir", again)
        now = {f.name: digests(f) for f in pathlib.Path(again).iterdir()}
    changed = sorted(n for n in {*now, *sums} if now.get(n) != sums.get(n))
    if changed:
        raise Stop(
            f"the draft changed while you were looking: {', '.join(changed)}. "
            "If that is a file the Linux build brings later, start again; if you do not know it, ask"
        )


def asked(sign):
    """1Password must have asked its owner: an answer no person can have given stops the release."""

    def slow(message):
        start = time.monotonic()
        done = sign(message)
        if time.monotonic() - start < QUICK:
            raise Stop(
                "1Password signed faster than a person can answer, so it did not ask you for this signature. "
                "Set Settings, Developer, SSH agent, 'Ask for approval' to every time, lock 1Password once, and start again. Nothing was uploaded"
            )
        return done

    return slow


def old_key(baked):
    say("Installed apps know only the old key; 1Password asks for the item that holds it.")
    secret, password = (run("op", "read", "--no-newline", f"{OLD_KEY}/{f}") for f in ("credential", "password"))
    return old_signer(secret, password, *baked)


def ask_at_terminal(question):
    if not (sys.stdin.isatty() and sys.stdout.isatty()):
        raise Stop("this needs a terminal and your own answer")
    return input(question).strip()


def main():
    # A closed terminal is an end like any other: what was begun is put back.
    for name in ("SIGHUP", "SIGTERM"):
        signal.signal(getattr(signal, name), lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", help="key, try, or a tag such as v0.15.0")
    what = parser.parse_args().what
    if what in ("key", "try"):
        agent = Agent()
        public = agent.named(KEY_NAME)
        say(f"{KEY_NAME}: {fingerprint(public)}")
        say("Is that the fingerprint 1Password shows at the item in your own vault? If not, stop here.")
        if what == "try":
            digest = hashlib.blake2b(b"keeper: a trial, no release", digest_size=64).digest()
            signature(asked(agent.signer(public)), key_id(public), public, digest, "a trial")
            # Who was asked, and how often, only the owner has seen.
            say("Signing works here, if 1Password asked you exactly twice just now. If not, stop. Nothing was uploaded.")
        else:
            say("Its public half, for plugins.updater.pubkey (no secret):")
            say(public_line(public))
    else:
        release(what, ask_at_terminal)


if __name__ == "__main__":
    try:
        main()
    except (Stop, KeyboardInterrupt, EOFError) as e:
        print(plain(f"STOP: {str(e) or 'interrupted'}"), file=sys.stderr)
        sys.exit(1)
    except (OSError, ValueError, LookupError, tarfile.TarError, zlib.error) as e:
        print(plain(f"STOP: {type(e).__name__}: {e}"), file=sys.stderr)
        sys.exit(1)
