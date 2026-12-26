#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""scripts/sign-release.py: signatures by a real SSH agent, judged by the real minisign when it is
here, and a whole release against a stand-in for `gh`. No key of ours and no network."""

import base64
import contextlib
import gzip
import hashlib
import importlib.util
import io
import json
import os
import pathlib
import plistlib
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import unittest

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("sign_release", HERE / "sign-release.py")
s = importlib.util.module_from_spec(spec)
spec.loader.exec_module(s)

REAL = (s.run, s.Agent, s.OLD_PUBLIC, s.OLD_LAST)
LAST = "aa" * 20
WHEN = 1798246923  # 2026-12-26T01:02:03Z
SHA = "0123456789abcdef0123456789abcdef01234567"
NAME = "keeper_0.15.0_aarch64.app.tar.gz"


class WithAgent(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.TemporaryDirectory(prefix="sign-")
        cls.tmp = pathlib.Path(cls.dir.name)
        for name in ("keeper-updater", "another"):
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", cls.tmp / name], check=True)
        sock = str(cls.tmp / "agent")
        cls.addClassCleanup(cls.dir.cleanup)
        cls.proc = subprocess.Popen(["ssh-agent", "-D", "-a", sock], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        cls.addClassCleanup(lambda: (cls.proc.terminate(), cls.proc.wait()))
        for _ in range(200):
            if os.path.exists(sock):
                break
            time.sleep(0.02)
        for name in ("another", "keeper-updater"):
            subprocess.run(["ssh-add", "-q", cls.tmp / name], env={**os.environ, "SSH_AUTH_SOCK": sock}, check=True)
        cls.agent = s.Agent(sock)
        cls.public = cls.agent.named("keeper-updater")


def minisign_says(folder, public_line, sig_text, payload):
    pub, sig = folder / "judge.pub", folder / "judge.minisig"
    pub.write_text(base64.b64decode(public_line).decode())
    sig.write_text(base64.b64decode(sig_text).decode())
    return subprocess.run(["minisign", "-Vm", payload, "-x", sig, "-p", pub], capture_output=True).returncode == 0


class Signatures(WithAgent):
    def sign(self, payload, public=None, sign=None, kid=None):
        public = public or self.public
        kid = kid or s.key_id(public)
        return s.signature(sign or self.agent.signer(public), kid, public, s.digests(payload)[1], "timestamp:1\tfile:x")

    def test_the_agents_signature_is_minisigns(self):
        payload = self.tmp / "payload"
        payload.write_bytes(os.urandom(3 << 20))
        text = self.sign(payload)
        self.assertEqual(s.read_public(s.public_line(self.public)), (s.key_id(self.public), self.public))
        if shutil.which("minisign"):
            self.assertTrue(minisign_says(self.tmp, s.public_line(self.public), text, payload))
            payload.write_bytes(payload.read_bytes()[:-1] + b"x")
            self.assertFalse(minisign_says(self.tmp, s.public_line(self.public), text, payload))

    def test_a_signature_by_another_key_never_leaves(self):
        payload = self.tmp / "payload"
        payload.write_bytes(b"x")
        other = self.agent.signer(self.agent.named("another"))
        with self.assertRaisesRegex(s.Stop, "does not fit"):
            self.sign(payload, sign=other)

    def test_an_agent_without_the_key_or_with_two(self):
        with self.assertRaisesRegex(s.Stop, "offers 0 keys"):
            self.agent.named("nobody")
        with self.assertRaisesRegex(s.Stop, "did not sign"):
            self.agent.signer(b"\1" * 32)(b"x")
        two = s.Agent(self.agent.path)
        two.keys = lambda: {b"1": "x", b"2": "x"}
        with self.assertRaisesRegex(s.Stop, "offers 2 keys"):
            two.named("x")

    def test_an_answer_that_breaks_off_is_none(self):
        class Says(s.Agent):
            def _ask(self, body):
                return self.answer
        agent = Says(self.agent.path)
        for answer, words in ((b"\x05", "does not list"), (b"\x0c" + struct.pack(">I", 1) + struct.pack(">I", 9) + b"short", "breaks off")):
            agent.answer = answer
            with self.assertRaisesRegex(s.Stop, words):
                agent.keys()
        with tempfile.TemporaryDirectory() as tmp, socket.socket(socket.AF_UNIX) as door:
            door.bind(f"{tmp}/a")
            door.listen()

            def hang_up():
                with door.accept()[0] as one:
                    one.recv(99)
            threading.Thread(target=hang_up, daemon=True).start()
            with self.assertRaisesRegex(s.Stop, "hung up"):
                s.Agent(f"{tmp}/a").keys()

    def test_a_key_of_another_form_is_none(self):
        def text(raw):
            return base64.b64encode(b"c\n" + base64.b64encode(raw) + b"\n").decode()
        for raw in (b"Ed" + bytes(39), b"XX" + bytes(40)):
            with self.assertRaisesRegex(s.Stop, "public key cannot be read"):
                s.read_public(text(raw))
        with self.assertRaisesRegex(s.Stop, "not a minisign secret key"):
            s.old_signer(text(b"EdXXB2" + bytes(152)), "pw", b"", b"")

    def test_both_signatures_are_checked(self):
        real, asks = self.agent.signer(self.public), []
        payload = self.tmp / "both"
        payload.write_bytes(b"x")
        with self.assertRaisesRegex(s.Stop, "does not fit"):
            self.sign(payload, sign=lambda m: asks.append(m) or (real(m) if len(asks) == 1 else bytes(64)))

    def test_verify_is_strict(self):
        sign, message = self.agent.signer(self.public), b"m"
        good = sign(message)
        self.assertTrue(s.verify(self.public, message, good))
        for bad in (good[:-1], good + b"\0", bytes(64), good[:32] + (int.from_bytes(good[32:], "little") + s.L).to_bytes(32, "little")):
            self.assertFalse(s.verify(self.public, message, bad))
        self.assertFalse(s.verify(self.public, b"n", good))
        # RFC 8032, 7.1, test 2
        pub = bytes.fromhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
        sig = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )
        self.assertTrue(s.verify(pub, b"\x72", sig))

    @unittest.skipUnless(shutil.which("minisign"), "minisign makes the old kind of key")
    def test_a_key_kept_as_text_signs_the_last_release_of_its_time(self):
        line, secret = old_pair(self.tmp)
        kid, public = s.read_public(line)
        payload = self.tmp / "payload"
        payload.write_bytes(b"the last one")
        text = self.sign(payload, public, s.old_signer(secret, "pw", kid, public), kid)
        self.assertTrue(minisign_says(self.tmp, line, text, payload))
        with self.assertRaisesRegex(s.Stop, "wrong password"):
            s.old_signer(secret, "no", kid, public)
        with self.assertRaisesRegex(s.Stop, "not the one installed apps know"):
            s.old_signer(secret, "pw", kid, self.public)

    def test_an_answer_no_person_gave_is_no_yes(self):
        with self.assertRaisesRegex(s.Stop, "did not ask you"):
            s.asked(self.agent.signer(self.public))(b"x")
        self.assertEqual(s.asked(lambda m: time.sleep(s.QUICK + 0.05) or m)(b"x"), b"x")

    def test_nothing_hangs_for_ever(self):
        gh = self.tmp / "bin" / "gh"
        gh.parent.mkdir()
        gh.write_text("#!/bin/sh\nexec sleep 9\n")
        gh.chmod(0o755)
        before = os.environ["PATH"], s.SHORT, s.LONG
        self.addCleanup(lambda: (os.environ.update(PATH=before[0]), setattr(s, "SHORT", before[1]), setattr(s, "LONG", before[2])))
        os.environ["PATH"] = f"{gh.parent}:{before[0]}"
        for short, long, args in ((0.1, 99, ("gh", "api", "x")), (99, 0.1, ("gh", "release", "upload"))):
            s.SHORT, s.LONG = short, long
            with self.assertRaisesRegex(s.Stop, "no end within 0.1 seconds"):
                s.run(*args)

    def test_the_agent_must_sign_with_the_kind_of_key_asked_for(self):
        class Odd(s.Agent):
            def _ask(self, body):
                return b"\x0e" + s._text(s._text(b"ssh-rsa") + s._text(b"\0" * 64))
        with self.assertRaisesRegex(s.Stop, "another kind of key"):
            Odd(self.agent.path).signer(self.public)(b"x")

    def test_the_fingerprint_is_ssh_keygens(self):
        said = subprocess.run(["ssh-keygen", "-lf", self.tmp / "keeper-updater.pub"], capture_output=True, text=True).stdout
        self.assertIn(f" {s.fingerprint(self.public)} ", said)

    def test_nothing_from_outside_steers_the_terminal(self):
        with contextlib.redirect_stdout(io.StringIO()) as said:
            s.say("a\x1b[8m")
        self.assertEqual(said.getvalue(), "a?[8m\n")
        self.assertEqual(s.plain("a\x1b[8m\u202eb\r\x9bc\nd\t"), "a?[8m?b??c\nd?")

    def test_a_question_needs_a_terminal(self):
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(s.Stop, "needs a terminal"):
            s.ask_at_terminal("?")


def old_pair(folder):
    pub, sec = folder / "old.pub", folder / "old.key"
    subprocess.run(["minisign", "-G", "-f", "-p", pub, "-s", sec], input=b"pw\npw\n", capture_output=True, check=True)
    return tuple(base64.b64encode(f.read_bytes()).decode() for f in (pub, sec))


class Terminal(io.StringIO):
    closed_by_owner = False

    def write(self, text):
        if self.closed_by_owner:
            raise OSError(5, "Input/output error")
        return super().write(text)


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


class Release(WithAgent):
    """`gh` is a stand-in that keeps the draft in memory and writes down what is asked of it."""

    def setUp(self):
        self.asked, self.done, self.calls = [], [], []
        self.draft, self.status, self.latest, self.title = True, "ahead", "v0.14.3", "release 0.15.0\n\nx"
        self.mine = s.public_line(self.public)
        self.confs = {LAST: ("0.14.3", self.mine), SHA: ("0.15.0", self.mine)}
        self.baked_in, s.OLD_LAST = self.mine, LAST
        self.assets = {NAME: self.app(), "keeper_0.15.0_aarch64.dmg": b"dmg"}
        self.last = self.signed_last(self.agent.signer(self.public), (s.key_id(self.public), self.public))
        s.run, s.OLD_PUBLIC = self.gh, s.public_line(self.agent.named("another"))
        agent = self.agent
        s.Agent = lambda: agent
        s.QUICK, s.AGAIN, self.swap, self.more, self.untold = 0, 0, {}, [], ()
        self.addCleanup(self.put_back)

    def put_back(self):
        s.run, s.Agent, s.OLD_PUBLIC, s.OLD_LAST = REAL
        s.QUICK, s.AGAIN = 0.4, 3

    def signed_last(self, sign, key, version="0.14.3", commit=f"\tcommit:{LAST}"):
        comment = f"timestamp:1\tfile:{s.payload_name(version)}{commit}"
        return s.signature(sign, *key, hashlib.blake2b(b"", digest_size=64).digest(), comment)

    def app(self, version="0.15.0", commit=SHA, extra=None, more=(), links=(), without=None, runs=False):
        out = io.BytesIO()
        with tarfile.open(fileobj=out, mode="w:gz") as t:
            files = {
                "keeper.app/Contents/Info.plist": plistlib.dumps(
                    {"CFBundleShortVersionString": version, "CFBundleExecutable": "keeper"}
                ),
                "keeper.app/Contents/MacOS/keeper": b"\0binary commit=" + commit[:12].encode() + b"\0" + self.baked_in.encode() + b"\0",
                **(extra or {}),
            }
            files.pop(without, None)
            for name, data in [*files.items(), *more]:
                info = tarfile.TarInfo(name)
                info.mode = 0o755 if runs and "MacOS" in name else 0o644
                info.size = len(data)
                t.addfile(info, io.BytesIO(data))
            for name, kind, target in links:
                info = tarfile.TarInfo(name)
                info.type, info.linkname = kind, target
                t.addfile(info)
        return out.getvalue()

    def names(self, tar):
        with tarfile.open(fileobj=io.BytesIO(tar)) as t:
            return t.getnames()

    def gh(self, *a):
        self.calls.append(a)
        if a[0] == "op":
            return {"credential": self.secret, "password": "pw"}[a[3].rsplit("/", 1)[1]]
        if a[1] == "api":
            path = a[2].removeprefix(f"repos/{s.REPO}/")
            if path.startswith("contents/"):
                version, key = self.confs[path.split("ref=")[1]]
                conf = {"version": version, "plugins": {"updater": {"pubkey": key}}}
                return json.dumps({"content": base64.b64encode(json.dumps(conf).encode()).decode()})
            return json.dumps({
                f"commits/{self.latest}": {"sha": LAST},
                "commits/v0.15.0": {"sha": SHA, "commit": {"message": self.title, "committer": {"date": "2026-12-26T01:02:03Z"}}},
                f"compare/{SHA}...main": {"status": self.status},
                "releases/latest": {"tag_name": self.latest},
                "releases?per_page=100": [
                    {"draft": draft, "tag_name": tag, "assets": [
                        {"name": n, "state": "uploaded", "digest": None if n in self.untold else f"sha256:{sha(d)}"} for n, d in assets.items()
                    ]}
                    for draft, tag, assets in [*self.more, (self.draft, "v0.15.0", self.assets), (False, "v0.14.3", {})]
                ],
                f"compare/{LAST}...{SHA}": {"total_commits": 7},
            }[path])
        flags = dict(zip(a[4:], a[5:]))
        if a[2] == "delete-asset":
            if a[4] not in self.assets:
                raise s.Stop("asset not found")
            self.assets.pop(a[4])
        if a[2] == "download" and a[3] == self.latest:
            manifest = {"platforms": {"darwin-aarch64": {"signature": self.last}}}
            pathlib.Path(flags["--dir"], "latest.json").write_text(json.dumps(manifest))
            return ""
        if a[2] == "download":
            for name, data in self.assets.items():
                if flags.get("--pattern", name) == name:
                    pathlib.Path(flags["--dir"], name).write_bytes(data)
            return ""
        if a[2] == "upload":
            for f in a[6:-1]:
                self.assets[pathlib.Path(f).name] = pathlib.Path(f).read_bytes()
            self.assets.update(self.swap)
            self.swap = {}
        if a[2] == "edit":
            self.draft = False
        self.done.append(a[2])
        return ""

    def go(self, answer="0.15.0", tag="v0.15.0", stops=None):
        said = io.StringIO()
        real, s.say = s.say, lambda t="": said.write(t + "\n")
        try:
            with self.assertRaisesRegex(s.Stop, stops) if stops else contextlib.nullcontext():
                s.release(tag, lambda _q: self.asked.append(said.getvalue()) or answer)
        finally:
            s.say = real
        return said.getvalue()

    def test_shows_first_then_signs_and_publishes(self):
        built = hashlib.sha256(self.assets[NAME]).hexdigest()
        self.go()
        shown = self.asked[0]
        for word in ("keeper 0.15.0, after v0.14.3", SHA, "release 0.15.0", f"7 commits: https://github.com/{s.REPO}/compare/{LAST}...{SHA}",
                     f"{built}  {NAME}  (in the draft)", f"{hashlib.sha256(self.assets[NAME]).hexdigest()}  {NAME}  (packed anew", s.fingerprint(self.public), "nobody has checked", "exactly twice",
                     "MISSING  keeper-cli-x86_64-unknown-linux-gnu", "MISSING  keeper-0.15.0-x86_64-linux.tar.gz.sha256"):
            self.assertIn(word, shown)
        self.assertNotIn("NEW KEY", shown)
        self.assertEqual(self.done, ["upload", "edit"])
        self.assertEqual([c for c in self.calls if "edit" in c], [("gh", "release", "edit", "v0.15.0", "--repo", s.REPO, "--draft=false", "--latest")])
        manifest = json.loads(self.assets["latest.json"])
        self.assertEqual(manifest["version"], "0.15.0")
        entry = manifest["platforms"]["darwin-aarch64"]
        self.assertEqual(entry["url"], f"https://github.com/{s.REPO}/releases/download/v0.15.0/{NAME}")
        self.assertEqual(entry["signature"], self.assets[f"{NAME}.sig"].decode())
        # The next release reads from here, and believes, what this one was.
        _, comment = s.signed_comment(entry["signature"], [(s.key_id(self.public), self.public)])
        self.assertTrue(comment.endswith(f"\tfile:{NAME}\tcommit:{SHA}"), comment)
        if shutil.which("minisign"):
            payload = self.tmp / "p"
            payload.write_bytes(self.assets[NAME])
            self.assertTrue(minisign_says(self.tmp, self.mine, entry["signature"], payload))

    def test_any_other_answer_signs_nothing(self):
        for answer in ("", "yes", "v0.15.0", "0.14.3"):
            with self.assertRaisesRegex(s.Stop, "nothing was signed"):
                self.go(answer)
        self.assertEqual(self.done, [])

    def test_a_signature_without_a_question_uploads_nothing(self):
        s.QUICK = 0.4
        with self.assertRaisesRegex(s.Stop, "did not ask you"):
            self.go()
        self.assertEqual(self.done, [])

    def refused(self, words, change):
        with self.subTest(words):
            self.setUp()
            change()
            with self.assertRaisesRegex(s.Stop, words):
                self.go()
            self.assertEqual((self.asked, self.done), ([], []))

    def test_stops_before_it_asks(self):
        def off(**change):
            return lambda: [setattr(self, k, v) for k, v in change.items()]
        self.refused("published already", off(draft=False))
        self.refused("not on main", off(status="diverged"))
        self.refused("the draft has no", lambda: self.assets.pop(NAME))
        self.refused("tree of v0.15.0 says version 0.14.9", lambda: self.confs.update({SHA: ("0.14.9", self.mine)}))
        for tag in ("0.15.0", "v0.15", "v0.15.0-rc1", "--help", "v0.15.0\n"):
            with self.assertRaisesRegex(s.Stop, "no release tag"):
                self.go(tag=tag)

    def test_the_last_release_is_the_one_a_known_key_signed(self):
        key, sign = (s.key_id(self.public), self.public), self.agent.signer(self.public)

        def last(tag, *a, **k):
            def change():
                self.latest, self.last = tag, self.signed_last(*a, **k)
            return change
        self.refused("not newer", last("v0.15.0", sign, key, "0.15.0"))
        self.refused("not newer", last("v0.15.1", sign, key, "0.15.1"))
        self.refused("which is no release of the app", last("web-1", sign, key))
        # Published by somebody else: another key, or an older signature under a newer name.
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "third", "-f", f"{tmp}/k"], check=True)
            subprocess.run(["ssh-add", "-q", f"{tmp}/k"], env={**os.environ, "SSH_AUTH_SOCK": self.agent.path}, check=True)
        third = self.agent.named("third")
        self.refused("not signed with a key of yours", last("v0.14.4", self.agent.signer(third), (s.key_id(third), third), "0.14.4"))
        self.refused("that of another file", last("v0.14.4", sign, key))
        self.refused("check with a key that is not yours", lambda: self.confs.update({LAST: ("0.14.3", s.public_line(third))}))
        # Whatever a signature by the old key claims, changes are counted from v0.14.3.
        self.setUp()
        old = self.agent.named("another")
        self.confs["b" * 40] = ("0.14.9", self.mine)
        for commit in ("", f"\tcommit:{'b' * 40}"):
            self.latest = "v0.14.9"
            self.last = self.signed_last(self.agent.signer(old), (s.key_id(old), old), "0.14.9", commit)
            self.draft, self.done, self.asked = True, [], []
            self.go()
            self.assertIn(f"compare/{LAST}...{SHA}", self.asked[0])
            self.assertIn("signed with the old key", self.asked[0])

    def test_a_release_cannot_teach_apps_somebody_elses_key(self):
        other = self.agent.named("another")
        self.refused("a key that is not yours", lambda: self.confs.update({SHA: ("0.15.0", s.public_line(other))}))
        def line(text):
            return base64.b64encode(text.encode()).decode()
        ours, theirs = (base64.b64encode(b"Ed" + s.key_id(self.public) + k).decode() for k in (self.public, other))
        for odd in (
            line(f"x\n{theirs}\n"),  # the same id with other bytes behind it
            line(f"\n{theirs}\n{ours}\n"),  # Python and minisign-verify count its lines differently
            line(f"untrusted comment: another word\n{ours}\n"),
            self.mine + "\n",
        ):
            self.refused("a key that is not yours", lambda odd=odd: self.confs.update({SHA: ("0.15.0", odd)}))

        def baked(text):
            def change():
                self.baked_in = text
                self.assets[NAME] = self.app()
            return change
        # The tree shows one key and a second configuration builds another one in.
        for text in ("", s.public_line(other), self.mine + "\0" + s.public_line(other)):
            self.refused("another key than its tree says", baked(text))

    def test_only_one_app_can_be_read_from_the_payload(self):
        def payload(**k):
            return lambda: self.assets.update({NAME: self.app(**k)})
        evil = b"x"
        self.refused("says version 0.14.4", payload(version="0.14.4"))
        self.refused("does not name the tag's commit", payload(commit="f" * 40))
        self.refused("changed tree", payload(extra={"keeper.app/Contents/MacOS/keeper": SHA[:12].encode() + b"-dirty"}))
        for name in ("other", "keeper.appX/Contents/MacOS/keeper", "keeper.app/../x", "/keeper.app/x", "keeper.app//x", "./keeper.app/x"):
            self.refused("something beside keeper.app", payload(extra={name: evil}))
        self.refused("twice", payload(more=[("keeper.app/Contents/MacOS/keeper", evil)]))
        self.refused("twice", payload(more=[("keeper.app/Contents/macos/Keeper", evil)]))
        self.refused("no plain file", payload(links=[("keeper.app/x", tarfile.LNKTYPE, "keeper.app/Contents/Info.plist")]))
        long = SHA[:12] + "f" * 28 + "-dirty"
        self.refused("changed tree", payload(extra={"keeper.app/Contents/MacOS/keeper": long.encode()}))
        for target in ("/tmp", "../../tmp", "", "."):
            self.refused("leads out of it", payload(links=[("keeper.app/x", tarfile.SYMTYPE, target)]))
        self.refused("something that is no folder", payload(links=[("keeper.app/x", tarfile.SYMTYPE, "Contents")], more=[("keeper.app/x/y", evil)]))
        self.refused("odd characters", payload(extra={"keeper.app/a\nb": evil}))
        for name in ("keeper.app/\u00e9", "keeper.app/Contents/MacOS/\u03aa\u0301"):
            self.refused("odd characters", payload(extra={name: evil}))
        self.refused("odd characters", payload(links=[("keeper.app/x", tarfile.SYMTYPE, "a\nb")]))
        self.refused("something that is no folder", payload(extra={"keeper.app/f": evil, "keeper.app/f/g": evil}))
        self.refused("has no keeper.app/Contents/Info.plist", lambda: self.assets.update({NAME: self.app(
            without="keeper.app/Contents/Info.plist", links=[("keeper.app/Contents/Info.plist", tarfile.SYMTYPE, "x")])}))
        self.refused("breaks off", lambda: self.assets.update({NAME: self.app()[:-9]}))
        self.refused("larger than any release", lambda: setattr(s, "LIMIT", 100))
        s.LIMIT = 2 << 30
        self.refused("the payload has no", lambda: self.assets.update({NAME: self.app(without="keeper.app/Contents/MacOS/keeper")}))

    def test_what_is_signed_was_packed_here_whatever_the_archive_hid(self):
        """Archives that Python and the updater's Rust read differently, from three readings of this
        script: each made Rust install another program than the one that was checked."""
        evil = b"EVIL" * 200
        main = "keeper.app/Contents/MacOS/keeper"

        def head(name, kind, body=b"", said=None):
            info = tarfile.TarInfo(name)
            info.type, info.size = kind, len(body) if said is None else said
            return info.tobuf(tarfile.USTAR_FORMAT) + body + b"\0" * (-len(body) % 512)

        def pax(**k):
            out = b""
            for key, value in k.items():
                rest = f" {key}={value}\n".encode()
                n = len(rest) + 2
                out += str(n if len(str(n)) == 2 else n + 1).encode() + rest
            return out
        evil_file, good = head(main, tarfile.REGTYPE, evil), gzip.decompress(self.app())
        body = good.rstrip(b"\0") + b"\0" * (-len(good.rstrip(b"\0")) % 512)
        zz = head("keeper.app/zz", tarfile.REGTYPE, evil)

        def broken(at, said):
            """A second program with a header that Python gives up at; its checksum is right for Rust."""
            raw = bytearray(evil_file)
            raw[at : at + len(said)] = said
            raw[148:156] = b" " * 8
            raw[148:156] = f"{sum(raw[:512]):06o}\0 ".encode()
            return bytes(raw)
        newline = b"SCHILY.xattr.a=x\n99 path=" + main.encode() + b"\n"
        newline = str(len(newline) + 3).encode() + b" " + newline
        tricks = {
            "a folder with a size": head("keeper.app/d", tarfile.DIRTYPE, b"", len(evil_file)) + evil_file + good,
            "a header for all files": head("g", b"g", pax(path="keeper.app/y")) + good,
            "a name given twice": head("x", b"x", pax(path="keeper.app/zz") + pax(path=main)) + zz + good,
            "a size given again": head("x", b"x", pax(size="0")) + evil_file + good,
            "a name behind a newline": head("x", b"x", newline) + zz + good,
            "a bad mode": body + broken(100, b"zzzzzzz") + b"\0" * 1024,
            "a bad time": body + broken(136, b"zzzzzzz") + b"\0" * 1024,
            "a bad device": body + broken(329, b"zzzzzzz") + b"\0" * 1024,
            "more after the end": good + evil_file + b"\0" * 1024,
        }
        packed = {f"{n}, in one stream": gzip.compress(t) for n, t in tricks.items()}
        packed["a second stream"] = self.app() + gzip.compress(evil_file)
        packed["a byte behind the stream"] = self.app() + b"\0"
        for trick, archive in packed.items():
            with self.subTest(trick):
                self.setUp()
                self.assets[NAME] = archive
                try:
                    self.go()
                except s.Stop:
                    self.assertEqual((self.asked, self.done), ([], []))
                    continue
                out = gzip.decompress(self.assets[NAME])
                self.assertNotEqual(self.assets[NAME], archive)
                with tarfile.open(fileobj=io.BytesIO(out)) as t:
                    self.assertIn(SHA[:12].encode(), t.extractfile(main).read())
                    # Every header is one this script wrote: a name, one kind of number, nothing extra.
                    for m in t:
                        self.assertEqual((m.pax_headers, m.uid, m.gid, m.mtime, m.uname), ({}, 0, 0, WHEN, ""))
                        if m.isreg() and m.name != "keeper.app/zz":
                            self.assertNotIn(b"EVIL", t.extractfile(m).read())
                self.assertEqual(out.count(b"ustar\x0000"), len(self.names(out)))

    def test_an_ordinary_app_comes_out_as_it_went_in(self):
        long = "keeper.app/Contents/Resources/" + "n" * 120 + "/a b=c.json"
        self.assets[NAME] = self.app(extra={long: b"{}"}, links=[("keeper.app/Contents/Current", tarfile.SYMTYPE, "MacOS")], runs=True)

        def files(raw):
            with tarfile.open(fileobj=io.BytesIO(raw)) as t:
                return [(m.name, m.type, m.linkname, bool(m.mode & 0o100), t.extractfile(m).read() if m.isreg() else b"") for m in t]
        before = files(self.assets[NAME])
        self.go()
        self.assertEqual(files(self.assets[NAME]), before)
        # Packed again it is the same, byte for byte: a second run signs what the first would have.
        once, self.draft, self.asked = self.assets[NAME], True, []
        self.go()
        self.assertEqual(self.assets[NAME], once)

    def breaks(self, gh, error=s.Stop, words=""):
        """A release with another `gh`; what it said."""
        s.run = gh
        with contextlib.redirect_stdout(io.StringIO()) as said, self.assertRaisesRegex(error, words):
            s.release("v0.15.0", lambda _q: "0.15.0")
        return said.getvalue()

    def signed_left(self):
        return {f"{NAME}.sig", "latest.json"} & set(self.assets)

    def test_a_draft_changed_while_the_owner_looked_is_not_published(self):
        for name in (NAME, "keeper_0.15.0_aarch64.dmg", "latest.json", "one-more"):
            with self.subTest(name):
                self.setUp()
                self.swap = {name: b"swapped"}
                said = self.breaks(self.gh, words=f"changed while you were looking: {name}")
                self.assertNotIn("edit", self.done)
                self.assertFalse(self.signed_left())
                # A newer build that came meanwhile is not written over with the old one, and that is said.
                newer = name == NAME
                self.assertEqual(self.assets[NAME] == b"swapped", newer)
                self.assertEqual("not known to be the one you looked at" in said, newer)

    def test_a_tag_moved_while_the_owner_looked_is_not_published(self):
        def gh(*a):
            out = self.gh(*a)
            return out.replace(SHA, "f" * 40) if "upload" in self.done and "commits/" in a[2] else out
        self.breaks(gh, words="was moved to another commit")
        self.assertFalse(self.signed_left())
        self.assertNotIn("edit", self.done)

    def test_a_break_before_the_yes_is_whole_puts_the_draft_back(self):
        def lost(*a):  # as gh does it: the old file is deleted before the new one is there
            if a[2] == "upload" and not self.broke:
                self.broke = True
                self.assets.pop(NAME)
                self.assets["latest.json"] = b"{}"
                raise KeyboardInterrupt
            return self.gh(*a)

        def later(*a):
            if a[2] == "download" and self.done == ["upload"]:
                raise s.Stop("no network")
            out = self.gh(*a)
            if a[2] == "delete-asset":  # done, but its words cannot be read
                b"\xff".decode()
            return out
        for gh, error in ((lost, KeyboardInterrupt), (later, s.Stop)):
            with self.subTest(gh.__name__):
                self.setUp()
                self.broke, built = False, self.assets[NAME]
                said = self.breaks(gh, error)
                self.assertFalse(self.signed_left())
                self.assertEqual(self.assets[NAME], built)
                self.assertRegex(said, f"Putting the draft back. If this does not end and it is a draft still, delete {NAME}.sig and latest.json there")
                self.assertNotRegex(said, "LEFT|gone|not known|PUBLIC")

    def test_what_cannot_be_put_back_is_said(self):
        def broken(*names, lost=False, untold=()):
            """`gh` breaks after the upload, and what is named here never works again."""
            self.setUp()
            self.untold = untold

            def gh(*a):
                if "upload" in self.done and (any(n in a for n in names) or a[2] == "download"):
                    raise s.Stop("no network")
                out = self.gh(*a)
                if lost and a[2] == "upload":
                    self.assets.pop(NAME)
                return out
            return self.breaks(gh)
        # The second is deleted though the first could not be.
        self.assertIn(f"LEFT in the draft, signed: {NAME}.sig. ", broken(f"{NAME}.sig"))
        self.assertEqual(self.signed_left(), {f"{NAME}.sig"})
        said = broken("upload", lost=True)
        self.assertRegex(said, "gone from the draft: scripts/release-macos.sh v0.15.0")
        self.assertNotIn("LEFT", said)
        self.assertIn("What GitHub holds now is not known", broken("delete-asset", f"repos/{s.REPO}/releases?per_page=100"))
        # Not known what is there: nothing is written over.
        self.assertEqual(self.done, ["upload"])
        # GitHub tells no checksum of the app: it may be a newer one.
        self.assertIn("not known to be the one you looked at", broken(untold=(NAME,)))
        self.assertEqual(self.done, ["upload", "delete-asset", "delete-asset"])

    def test_a_second_draft_of_the_tag_is_cleaned_or_named(self):
        self.more = [(True, "v0.15.0", {})]
        self.breaks(self.gh, words="GitHub has 2 releases of v0.15.0")
        self.assertEqual(self.done, [])

        def gh(*a):
            out = self.gh(*a)
            if a[2] == "upload" and not self.more:
                self.more = [(True, "v0.15.0", {"latest.json": b"x"})]
                self.assets["note.txt"] = b"x"
            return out
        self.setUp()
        said = self.breaks(gh)
        self.assertIn("GitHub has 2 releases of v0.15.0. Delete the one that is not yours", said)
        self.assertIn("LEFT in the draft, signed: latest.json.", said)
        self.assertNotIn("gone", said)

    def test_a_signature_of_an_earlier_start_is_named(self):
        self.go("no", stops="nothing was signed")
        self.assertNotIn("LEFT", self.asked[-1])
        self.assets["latest.json"] = b"x"
        self.go("no", stops="nothing was signed")
        words = "LEFT in the draft, signed in an earlier start: latest.json. If this one does not publish, delete"
        self.assertIn(words, self.asked[-1])
        # Also when this one stops before it asks: the app went away with that start, a second draft is
        # there, 1Password does not run or does not offer the key.
        self.more = [(True, "v0.15.0", {})]
        self.assertIn(words, self.breaks(self.gh, words="GitHub has 2 releases"))
        self.more = []
        app = self.assets.pop(NAME)
        self.assertIn(words, self.breaks(self.gh, words="the draft has no"))
        self.assets[NAME] = app

        def gone():
            raise s.Stop("1Password's SSH agent is not here")
        s.Agent = gone
        self.assertIn(words, self.breaks(self.gh, words="is not here"))
        # A release that is public has its signature by right.
        self.setUp()
        self.assets["latest.json"], self.draft = b"x", False
        self.assertNotIn("LEFT", self.breaks(self.gh, words="published already"))

    def test_a_public_release_loses_nothing(self):
        def meanwhile(*a):
            out = self.gh(*a)
            if a[2] == "upload":
                self.assets["note.txt"], self.draft = b"x", False
                self.assets.pop(NAME)
            return out
        said = self.breaks(meanwhile, words="changed while you were looking")
        self.assertRegex(said, f"IT IS PUBLIC[^\n]*\n  {NAME} is missing; note.txt is new\n")
        self.assertEqual(self.done, ["upload"])
        self.assertEqual(len(self.signed_left()), 2)

        # Published while the owner was reading, with the very same files: nothing is written over them.
        def read(_q):
            self.draft = False
            return "0.15.0"
        self.setUp()
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(s.Stop, "published already"):
            s.release("v0.15.0", read)
        self.assertEqual(self.done, [])

        # Published between two steps of the clean-up, or GitHub does not answer: what is there stays.
        def between(*a):
            out = self.gh(*a)
            if a[2] == "upload":
                self.assets["note.txt"] = b"x"
            self.draft = self.draft and a[2] != "delete-asset"
            return out

        def silent(*a):
            if "upload" in self.done and "per_page" in a[2]:
                raise s.Stop("HTTP 502")
            if a[2] == "upload":
                self.assets["note.txt"] = b"x"
            return self.gh(*a)
        for gh, done, words in (
            (between, ["upload", "delete-asset"], f"IT IS PUBLIC[^\n]*\n  {NAME}.sig is missing; note.txt is new"),
            (silent, ["upload"], f"not known. Look: if it is a draft, delete {NAME}.sig and latest.json there"),
        ):
            with self.subTest(gh.__name__):
                self.setUp()
                self.assertRegex(self.breaks(gh, words="changed while you were looking"), words)
                self.assertEqual(self.done, done)
                self.assertIn("latest.json", self.assets)

        # Approved, and the last step breaks or GitHub shows it late: nothing is taken, whatever is told.
        def fails(*a):
            if a[2] == "edit":
                raise KeyboardInterrupt
            return self.gh(*a)

        def slow(*a):
            return "" if a[2] == "edit" else self.gh(*a)
        for gh, error, words in ((fails, KeyboardInterrupt, ""), (slow, s.Stop, "accepted it, but shows a draft still")):
            with self.subTest(gh.__name__):
                self.setUp()
                said = self.breaks(gh, error, words)
                self.assertRegex(said, "It may be public already. Look: .* If it is a draft still, start again.")
                self.assertNotIn("published:", said)
                self.assertEqual((self.done, len(self.signed_left())), (["upload"], 2))

    def test_published_is_said_of_what_was_looked_at(self):
        def shows(change, looks=99):
            """What GitHub tells after publishing is `change`d, for so many looks."""
            self.setUp()
            self.looks = looks

            def gh(*a):
                if not self.draft and a[1] == "api" and "per_page" in a[2] and self.looks:
                    self.looks -= 1
                    before = dict(self.assets)
                    change()
                    try:
                        return self.gh(*a)
                    finally:
                        self.assets = before
                return self.gh(*a)
            return gh
        for change, words in (
            (lambda: self.assets.update({NAME: b"x"}), f"{NAME} is another one"),
            (lambda: self.assets.update({"x": b"x"}), "x is new"),
            (lambda: self.assets.pop("latest.json"), "latest.json is missing"),
        ):
            self.assertNotIn("published:", self.breaks(shows(change), words=f"IT IS PUBLIC, and not what you looked at: {words}"))
            # A moment later it is right: no alarm.
            s.run = shows(change, looks=2)
            self.assertIn("published:", self.go())
        self.setUp()
        self.untold = (NAME,)
        self.assertIn(f"no checksum of {NAME}: not compared", self.go())

        def no_answer(looks):
            def fail():
                raise s.Stop("HTTP 502")
            return shows(fail, looks)
        s.run = no_answer(2)
        self.assertIn("published:", self.go())
        self.breaks(no_answer(3), words="accepted it, but does not show it: HTTP 502")

    def test_a_closed_terminal_and_a_second_break_put_the_draft_back(self):
        argv, ask = sys.argv, s.ask_at_terminal
        self.addCleanup(lambda: (setattr(sys, "argv", argv), setattr(s, "ask_at_terminal", ask)))
        sys.argv, s.ask_at_terminal = ["sign-release.py", "v0.15.0"], lambda _q: "0.15.0"
        # Ignored by the test itself: without the script's own handler nothing would end the release.
        for n, own in ((signal.SIGHUP, signal.SIG_IGN), (signal.SIGTERM, signal.SIG_IGN), (signal.SIGINT, signal.default_int_handler)):
            self.addCleanup(signal.signal, n, signal.signal(n, own))
        for first in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
            with self.subTest(first):
                self.setUp()
                built = self.assets[NAME]

                def gh(*a):
                    out = self.gh(*a)
                    if a[2] == "upload" and len(self.done) == 1:
                        terminal.closed_by_owner = True
                        signal.raise_signal(first)
                    if a[2] == "delete-asset":
                        for again in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
                            signal.raise_signal(again)
                        # The real `gh` starts with what this script ignores.
                        child = subprocess.run(["sh", "-c", "kill -INT $$; kill -HUP $$; echo alive"], capture_output=True, text=True)
                        self.assertEqual(child.stdout, "alive\n")
                    return out
                s.run, terminal = gh, Terminal()
                with contextlib.redirect_stdout(terminal), self.assertRaises(KeyboardInterrupt):
                    s.main()
                self.assertFalse(self.signed_left())
                self.assertEqual(self.assets[NAME], built)
        self.assertEqual(signal.getsignal(signal.SIGINT), signal.default_int_handler)

    def test_the_trial_claims_no_more_than_it_knows(self):
        argv = sys.argv
        self.addCleanup(setattr, sys, "argv", argv)
        sys.argv = ["sign-release.py", "try"]
        for n in (signal.SIGHUP, signal.SIGTERM):
            self.addCleanup(signal.signal, n, signal.getsignal(n))
        with contextlib.redirect_stdout(io.StringIO()) as said:
            s.main()
        self.assertRegex(said.getvalue(), "Signing works here, if 1Password asked you exactly twice just now. If not, stop")

    def test_an_interrupted_script_says_so(self):
        with tempfile.TemporaryDirectory() as tmp, socket.socket(socket.AF_UNIX) as silent:
            silent.bind(f"{tmp}/a")
            silent.listen()
            script = subprocess.Popen(
                [sys.executable, "-I", HERE / "sign-release.py", "key"],
                env={**os.environ, "KEEPER_SIGN_AGENT": f"{tmp}/a"}, stderr=subprocess.PIPE, text=True)
            with silent.accept()[0]:
                script.send_signal(signal.SIGTERM)
                self.assertEqual((script.communicate(timeout=20)[1], script.returncode), ("STOP: interrupted\n", 1))

    def test_a_draft_changed_before_the_yes_is_not_even_signed(self):
        def answer(_q):
            self.assets["keeper_0.15.0_aarch64.dmg"] = b"swapped"
            return "0.15.0"
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(s.Stop, "changed while you were looking"):
            s.release("v0.15.0", answer)
        self.assertEqual(self.done, [])

    def test_a_title_cannot_hide_what_comes_after_it(self):
        self.title = "release 0.15.0\x1b[8m\u202e"
        self.go()
        self.assertIn("release 0.15.0?[8m?", s.plain(self.asked[0]))
        self.title = ""
        self.setUp()
        self.title = ""
        self.go()

    @unittest.skipUnless(shutil.which("minisign"), "minisign makes the old kind of key")
    def test_the_release_that_teaches_the_new_key_is_signed_with_the_old_one(self):
        line, self.secret = old_pair(self.tmp)
        old = s.read_public(line)
        s.OLD_PUBLIC, self.confs[LAST] = line, ("0.14.3", line)
        self.last = self.signed_last(s.old_signer(self.secret, "pw", *old), old, commit="")
        self.go()
        self.assertIn(f"NEW KEY  from this release on they check with {s.fingerprint(self.public)}", self.asked[0])
        self.assertIn("the old one, which installed apps know", self.asked[0])
        self.assertNotIn("exactly twice", self.asked[0])
        text = self.assets[f"{NAME}.sig"].decode()
        self.assertEqual(s.signed_comment(text, [old])[0], old)
        self.assertEqual([c[3] for c in self.calls if c[0] == "op"], [f"{s.OLD_KEY}/credential", f"{s.OLD_KEY}/password"])
        # A Python without scrypt could not open it: said before anybody is asked.
        self.draft, self.asked, scrypt = True, [], hashlib.scrypt
        try:
            del hashlib.scrypt
            with self.assertRaisesRegex(s.Stop, "no scrypt"):
                self.go()
        finally:
            hashlib.scrypt = scrypt
        self.assertEqual(self.asked, [])
        # The next one is signed by the agent, though the old key is still known.
        self.confs[LAST] = ("0.15.0", self.mine)
        self.assertEqual(s.read_public(self.mine)[1], self.public)


if __name__ == "__main__":
    unittest.main()
