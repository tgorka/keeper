# The keeper of the key on a real systemd and a real logind (D-118, AD-12): a
# NixOS VM test over `keeperd` and keeper-key's example `stand_in`, which takes
# keeperd's place, because keeperd itself does not ask for its key yet.
#
# alice logs in on tty1 and lingers, as people who run keeper for days do. Every
# key is made up in the VM.
#
# Run, with the two programs built for x86_64 Linux in one folder:
#   nix build --impure -L --no-link --file nix/tests/key-keeper.nix \
#     --argstr programs <absolute folder>
# or build `.driver` and run `bin/nixos-test-driver` where the build has no KVM.
{
  programs,
}:
let
  # keeper's own nixpkgs pin (flake.lock), as nix/tests/daemon.nix.
  locked = (builtins.fromJSON (builtins.readFile ../../flake.lock)).nodes.nixpkgs.locked;
  pkgs = import (builtins.fetchTree locked) { system = "x86_64-linux"; };

  binaries = pkgs.stdenv.mkDerivation {
    name = "keeper-key-trial";
    src = builtins.path {
      path = programs;
      name = "programs";
    };
    nativeBuildInputs = [ pkgs.autoPatchelfHook ];
    buildInputs = [
      pkgs.stdenv.cc.cc.lib
      pkgs.dbus
      pkgs.openssl
      pkgs.zlib
    ];
    dontConfigure = true;
    dontBuild = true;
    installPhase = "install -Dm755 -t $out/bin keeperd stand_in";
  };

  data = "/home/alice/.local/share/dev.tgorka.keeper";
  entry = "/home/alice/entry";

  # A wrapper script like makeWrapper's, starting the real keeperd.
  wrapper = pkgs.writeShellScript "wrap-keeperd" ''
    exec /home/alice/bin/keeperd "$@"
  '';

  # The shipped unit, starting a program that can be installed anew.
  holderUnit = pkgs.writeText "keeper-key.service" (
    builtins.replaceStrings [ "/usr/bin/keeperd" ] [ "/home/alice/bin/keeperd" ] (
      builtins.readFile ../../deploy/linux/keeper-key.service
    )
  );
  # The same unit starting a wrapper script, as a package that wraps keeperd does.
  wrappedHolderUnit = pkgs.writeText "keeper-key-wrapped.service" (
    builtins.replaceStrings [ "/usr/bin/keeperd" ] [ "/home/alice/bin/wrap-keeperd" ] (
      builtins.readFile ../../deploy/linux/keeper-key.service
    )
  );
  keeperdUnit = pkgs.writeText "keeperd.service" ''
    [Unit]
    Description=The stand-in for keeperd
    After=keeper-key.service
    StartLimitIntervalSec=0
    [Service]
    ExecStart=/home/alice/bin/stand_in keeperd ${data} ${entry}
    Restart=always
    RestartSec=300ms
  '';

  # A program that puts itself into keeperd's control group first.
  intruder = pkgs.writeShellScript "intruder" ''
    group=$(systemctl --user show -P ControlGroup keeperd.service)
    echo $$ > "/sys/fs/cgroup$group/cgroup.procs" || exit 9
    grep -q keeperd.service /proc/self/cgroup || exit 8
    exec /home/alice/bin/stand_in keeperd ${data} ${entry}
  '';

  # Looks for bytes given in hexadecimal on its standard input, in every form
  # they could be written in, on the raw disk and in every file in memory.
  search = pkgs.writers.writePython3 "search" { doCheck = false; } ''
    import base64, os, sys

    keys = [bytes.fromhex(line) for line in sys.stdin.read().split()]
    forms = []
    for key in keys:
        forms += [key, key.hex().encode(), key.hex().upper().encode()]
        forms += [base64.b64encode(key)[:42], base64.urlsafe_b64encode(key)[:42]]
        forms.append(", ".join(str(byte) for byte in key).encode())
    longest = max(len(form) for form in forms)
    found = []


    def look(name, file):
        rest = b""
        while piece := file.read(1 << 24):
            piece = rest + piece
            found.extend(name for form in forms if form in piece)
            rest = piece[-longest:]


    with open("/dev/vda", "rb") as disk:
        look("the disk", disk)
    for top in ("/run", "/tmp", "/dev/shm"):
        for folder, _, names in os.walk(top):
            for name in names:
                path = os.path.join(folder, name)
                if os.path.isfile(path) and not os.path.islink(path):
                    try:
                        with open(path, "rb") as file:
                            look(path, file)
                    except OSError:
                        pass
    print("found in", sorted(set(found)) if found else "nothing")
  '';
in
pkgs.testers.runNixOSTest {
  name = "keeper-key";

  nodes.machine = {
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      password = "made up";
    };
    programs.fuse.enable = true;
    environment.systemPackages = [
      pkgs.procps
      pkgs.gocryptfs
      pkgs.fuse3
      pkgs.python3
    ];
    virtualisation.memorySize = 1536;
  };

  testScript = ''
    import re
    import shlex
    import time

    AS = "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 HOME=/home/alice "

    def user(command):
        return machine.succeed(AS + command).strip()

    def user_sh(script):
        return machine.succeed(AS + "sh -c " + shlex.quote(script)).strip()

    def shows(unit, what):
        return user(f"systemctl --user show -P {what} {unit}")

    def main(unit):
        return int(shows(unit, "MainPID"))

    def journal(unit="keeperd.service"):
        return machine.succeed(
            f"journalctl _SYSTEMD_USER_UNIT={unit} --no-pager -o cat"
        )

    def until(what, condition, within=30):
        end = time.time() + within
        while time.time() < end:
            if found := condition():
                return found
            time.sleep(0.2)
        print(journal(), journal("keeper-key.service"))
        raise Exception(f"not within {within} s: {what}")

    def invocation(unit="keeperd.service"):
        return shows(unit, "InvocationID")

    def since_start():
        """What the present keeperd invocation said."""
        inv = invocation("keeperd.service")
        if not inv or main("keeperd.service") == 0:
            return ""
        said = machine.succeed(
            f"journalctl _SYSTEMD_USER_UNIT=keeperd.service _SYSTEMD_INVOCATION_ID={inv} --no-pager -o cat"
        )
        return said.rsplit("started\n", 1)[-1] if "started\n" in said else ""

    def is_open():
        said = since_start()
        opened = re.findall(r"deadline: BootNs\((\d+)\)", said)
        proof = re.findall(r"^proof (\w+)$", said, re.M)
        return (opened[-1], proof[-1]) if opened and proof else None

    def is_locked():
        return "heard State(Locked)" in since_start()

    def person_unlocks():
        before = journal().count("unlocked: ")
        machine.succeed(f"kill -USR1 {main('keeperd.service')}")
        until("the unlock", lambda: journal().count("unlocked: ") > before)
        return "true" in journal().rsplit("unlocked: ", 1)[-1]

    def login():
        machine.wait_until_tty_matches("1", r"login:\s*$")
        machine.send_chars("alice\n")
        machine.wait_until_tty_matches("1", r"Password:\s*$")
        machine.send_chars("made up\n")
        machine.wait_until_succeeds(
            "loginctl list-sessions --no-legend | grep -w tty1", timeout=60
        )

    def install(program):
        user(f"cp ${binaries}/bin/{program} /home/alice/bin/new")
        user(f"mv -f /home/alice/bin/new /home/alice/bin/{program}")

    def set_keeperd_build(build):
        if build is None:
            user("systemctl --user unset-environment STAND_IN_BUILD")
        else:
            user(f"systemctl --user set-environment STAND_IN_BUILD={build}")

    def write_wrapper():
        user("install -m 755 ${wrapper} /home/alice/bin/wrap-new")
        user("mv -f /home/alice/bin/wrap-new /home/alice/bin/wrap-keeperd")

    def exe(pid):
        return machine.succeed(f"readlink /proc/{pid}/exe").strip()

    machine.wait_for_unit("multi-user.target")
    machine.succeed("loginctl enable-linger alice")
    login()

    user("mkdir -p /home/alice/bin /home/alice/.config/systemd/user")
    for program in ("keeperd", "stand_in"):
        install(program)
    user("cp ${holderUnit} /home/alice/.config/systemd/user/keeper-key.service")
    user("cp ${keeperdUnit} /home/alice/.config/systemd/user/keeperd.service")
    user("/home/alice/bin/stand_in make ${data} ${entry}")
    root = [user("/home/alice/bin/stand_in root ${data} ${entry}")]
    user("systemctl --user daemon-reload")
    print(user("systemd-analyze --user verify /home/alice/.config/systemd/user/keeper-key.service"))

    with subtest("it starts without a key, and leaves no dumps"):
        user("systemctl --user start keeper-key.service")
        holder = main("keeper-key.service")
        assert shows("keeper-key.service", "StatusText") == "locked"
        limits = machine.succeed(f"grep -i core /proc/{holder}/limits")
        assert re.search(r"size\s+0\s+0", limits), limits
        looks = ("ls /proc/{0}/fd", "head -c 1 /proc/{0}/environ", "head -c 1 /proc/{0}/maps")
        for look in looks:
            machine.fail(AS + look.format(holder))
        group = shows("keeper-key.service", "ControlGroup")
        swap = machine.succeed(f"cat /sys/fs/cgroup{group}/memory.swap.max").strip()
        assert swap == "0", swap
        user("systemctl --user start keeperd.service")
        until("locked", is_locked)
        for look in looks:
            user(look.format(main("keeperd.service")))

    with subtest("01, 03: keeperd is killed and installed anew, and gets its key"):
        assert person_unlocks()
        open_state = until("open", is_open)
        for _ in range(3):
            before = main("keeperd.service")
            before_inv = invocation("keeperd.service")
            machine.succeed(f"kill -9 {before}")
            until(
                "another keeperd",
                lambda: main("keeperd.service") not in (0, before)
                and invocation("keeperd.service") not in ("", before_inv),
            )
            assert until("open again", is_open) == open_state
        install("stand_in")
        user("systemctl --user restart keeperd.service")
        assert until("open after the install", is_open) == open_state
        assert main("keeper-key.service") == holder

    with subtest("02: other processes of the same user are refused"):
        def refused_so_far():
            return journal("keeper-key.service").count("not the unit's main process")
        before = refused_so_far()
        code, said = machine.execute(AS + "/home/alice/bin/stand_in keeperd ${data} ${entry} 2>&1")
        print(said)
        assert "heard" not in said and "ended" in said, said
        code, said = machine.execute(
            AS + "systemd-run --user --wait --pipe --quiet ${intruder} 2>&1"
        )
        print(said)
        assert "heard" not in said and "ended" in said, said
        assert refused_so_far() >= before + 2
        assert until("still open", is_open) == open_state

    with subtest("logind and the user's bus restart in the middle of the work"):
        machine.succeed("systemctl restart systemd-logind.service")
        time.sleep(8)
        user("systemctl --user restart dbus.service || systemctl --user restart dbus-broker.service")
        before_inv = invocation("keeperd.service")
        user("systemctl --user kill -s KILL keeperd.service")
        until("restarted keeperd", lambda: invocation("keeperd.service") not in ("", before_inv))
        assert until("open again", is_open) == open_state
        time.sleep(8)
        assert main("keeper-key.service") == holder

    with subtest("06: a newer holder waits for the next full lock"):
        install("keeperd")
        assert exe(holder).endswith("(deleted)")
        set_keeperd_build("newer")
        user("systemctl --user restart keeperd.service")
        assert until("open", is_open) == open_state
        time.sleep(3)
        assert main("keeper-key.service") == holder, "it still keeps the key"
        assert "the key stays here until the next full lock" in journal("keeper-key.service")
        # Clear the override for the next keeperd after full lock; the running one still speaks "newer".
        set_keeperd_build(None)
        machine.succeed(f"kill -USR2 {main('keeperd.service')}")
        until("the full lock", lambda: main("keeper-key.service") not in (0, holder))
        said = journal()
        order = [
            said.rindex(word)
            for word in ("heard State(Closing", "heard State(Shutting", "closed every store", "locked at once: Locked")
        ]
        assert order == sorted(order), order
        holder = main("keeper-key.service")
        assert exe(holder) == "/home/alice/bin/keeperd"
        until("locked", is_locked)
        assert shows("keeper-key.service", "ActiveState") == "active"

        # Without a key there is nothing to protect: renews once for one finding,
        # and RuntimeDirectoryPreserve=restart keeps the note across exit 75.
        set_keeperd_build("v2")
        user("systemctl --user restart keeperd.service")
        until("the newer one", lambda: main("keeper-key.service") not in (0, holder))
        holder = main("keeper-key.service")
        until(
            "the note remembered",
            lambda: "there was room made for it before" in journal("keeper-key.service"),
        )
        note = user("cat /run/user/1000/keeper-key/renewed-for")
        assert "dev -> v2, /home/alice/bin/keeperd" in note, note
        user("systemctl --user restart keeperd.service")
        until("locked", is_locked)
        time.sleep(4)
        assert main("keeper-key.service") == holder, "once, and not for ever"

        # A wrapper script as ExecStart: same build never renews; another build
        # renews at most once per finding until the wrapper file itself changes.
        write_wrapper()
        user("systemctl --user stop keeperd.service keeper-key.service")
        user("install -m 644 ${wrappedHolderUnit} /home/alice/.config/systemd/user/keeper-key.service")
        user("systemctl --user daemon-reload")
        set_keeperd_build(None)
        user("systemctl --user start keeper-key.service")
        holder = main("keeper-key.service")
        assert exe(holder) == "/home/alice/bin/keeperd"
        assert "/home/alice/bin/wrap-keeperd" in shows("keeper-key.service", "ExecStart")
        user("systemctl --user start keeperd.service")
        until("locked", is_locked)
        for _ in range(3):
            user("systemctl --user restart keeperd.service")
            until("locked", is_locked)
        time.sleep(3)
        assert main("keeper-key.service") == holder, "same build through a wrapper"

        stayed_before = journal("keeper-key.service").count("there was room made for it before")
        set_keeperd_build("v3")
        user("systemctl --user restart keeperd.service")
        until("wrapper renews once", lambda: main("keeper-key.service") not in (0, holder))
        holder = main("keeper-key.service")
        until(
            "wrapper stays after one renewal",
            lambda: journal("keeper-key.service").count("there was room made for it before") > stayed_before,
        )
        note = user("cat /run/user/1000/keeper-key/renewed-for")
        assert "dev -> v3, /home/alice/bin/wrap-keeperd" in note, note
        stayed_once = journal("keeper-key.service").count("there was room made for it before")
        for _ in range(2):
            user("systemctl --user restart keeperd.service")
            until("locked", is_locked)
        time.sleep(4)
        assert main("keeper-key.service") == holder, "wrapper does not loop"
        assert journal("keeper-key.service").count("there was room made for it before") == stayed_once, "logged once"

        # Updating the wrapper file (new inode) is a new finding: renews once more.
        write_wrapper()
        user("systemctl --user restart keeperd.service")
        until("wrapper updated renews once", lambda: main("keeper-key.service") not in (0, holder))
        holder = main("keeper-key.service")
        until(
            "wrapper stays after update",
            lambda: journal("keeper-key.service").count("there was room made for it before") > stayed_once,
        )
        time.sleep(3)
        assert main("keeper-key.service") == holder

        # Restore direct ExecStart and matching build for the remaining subtests.
        set_keeperd_build(None)
        user("systemctl --user stop keeperd.service keeper-key.service")
        user("install -m 644 ${holderUnit} /home/alice/.config/systemd/user/keeper-key.service")
        user("systemctl --user daemon-reload")
        user("systemctl --user start keeper-key.service")
        holder = main("keeper-key.service")
        user("systemctl --user start keeperd.service")
        until("locked", is_locked)

    with subtest("04, 05: the holder is killed: locked at once, and it stays away"):
        assert person_unlocks()
        until("open", is_open)
        for signal in ("KILL", "ABRT"):
            before = journal().count("locked at once: Line")
            began = time.time()
            machine.succeed(f"kill -{signal} {main('keeper-key.service')}")
            until("the lock", lambda: journal().count("locked at once: Line") > before)
            print(f"locked within {time.time() - began:.2f} s of the signal")
            time.sleep(4)
            assert shows("keeper-key.service", "ActiveState") == "failed"
            user("systemctl --user reset-failed keeper-key.service")
            user("systemctl --user start keeper-key.service")
            until("locked", is_locked)
            assert person_unlocks()
            until("open", is_open)
        # A program that may leave a dump does, so there would have been one.
        user("sh -c 'sleep 100 & sleep 1; kill -ABRT $!; wait' || true")
        machine.wait_until_succeeds("coredumpctl list | grep -w coreutils", timeout=30)
        dumps = machine.succeed("coredumpctl list --no-pager")
        print(dumps)
        assert "/home/alice/bin/keeperd" not in dumps, dumps

    with subtest("07: a logout locks on both vanished and closing sessions while alice lingers"):
        # First, a clean logout with no leftover process: the session vanishes
        # completely (logind UnknownObject) while user@1000.service stays active.
        open_state = until("open", is_open)
        holder = main("keeper-key.service")
        machine.send_chars("exit\n")
        until("the full lock on vanished session", lambda: main("keeper-key.service") not in (0, holder), 60)
        until("session vanished", lambda: "tty1" not in machine.succeed("loginctl list-sessions --no-legend"))
        machine.succeed("systemctl is-active user@1000.service")
        assert "Closing { reason: Logout" in journal()
        until("locked", is_locked)
        assert not person_unlocks()
        assert "there is no login session" in journal()
        assert shows("keeper-key.service", "StatusText") == "locked"

        # Log back in, unlock, then log out leaving a background process so the
        # session stays in State=closing instead of vanishing.
        login()
        assert person_unlocks()
        open_state = until("open again", is_open)
        holder = main("keeper-key.service")
        machine.send_chars("nohup sleep 100000 > /dev/null 2>&1 & disown; exit\n")
        until("the full lock on closing session", lambda: main("keeper-key.service") not in (0, holder), 60)
        print(machine.succeed("loginctl list-sessions; loginctl user-status alice | head -20"))
        assert "closing" in machine.succeed(
            "for s in $(loginctl list-sessions --no-legend | awk '{print $1}'); do loginctl show-session -P State $s; done"
        )
        machine.succeed("systemctl is-active user@1000.service")
        assert "Closing { reason: Logout" in journal()
        until("locked", is_locked)
        # Nobody sits there, so no key is taken.
        assert not person_unlocks()
        assert journal().count("there is no login session") >= 2
        assert shows("keeper-key.service", "StatusText") == "locked"

    with subtest("2.2 — closed bare folder, non-empty/empty refusal, non-dumpable gocryptfs, and inode stability"):
        import base64

        login()
        mount = "/home/alice/keeper"
        cipher = "/home/alice/keeper.cipher"
        user(f"/home/alice/bin/stand_in make-folder ${data} ${entry} {mount} {cipher}")
        pass_b64 = user("/home/alice/bin/stand_in folder-pass ${data} ${entry}")
        pass_raw = base64.urlsafe_b64decode(pass_b64 + "=" * (-len(pass_b64) % 4))
        assert len(pass_raw) == 32
        root.append(pass_raw.hex())

        user("systemctl --user restart keeper-key.service")
        user("systemctl --user restart keeperd.service")
        until("locked with folder", is_locked)

        # E02-REQ-10: closed bare folder refuses search, stat, write, mkdir (EACCES, never ENOENT).
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        for cmd in (
            f"ls {mount}",
            f"stat {mount}/drive-a/note.md",
            f"touch {mount}/stray.txt",
            f"mkdir -p {mount}/sub/nested",
        ):
            code, out = machine.execute(AS + f"{cmd} 2>&1")
            assert code != 0, (cmd, out)
            assert "Permission denied" in out, (cmd, out)
            assert "No such file or directory" not in out, (cmd, out)

        # E02-REQ-11: file laid into bare folder stops the mount and is untouched.
        user_sh(f"chmod 700 {mount} && echo precious > {mount}/stray.txt && chmod 000 {mount}")
        assert not person_unlocks()
        assert "unexpected files" in journal(), journal()
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        assert user_sh(f"chmod 700 {mount} && cat {mount}/stray.txt && rm {mount}/stray.txt && chmod 000 {mount}") == "precious"

        # Missing `.keeper-closed` sentinel (empty `{}` bare folder) also refuses mount.
        user_sh(f"chmod 700 {mount} && mv {mount}/.keeper-closed /home/alice/saved-sentinel && chmod 000 {mount}")
        assert not person_unlocks()
        assert "sentinel" in journal(), journal()
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        user_sh(f"chmod 700 {mount} && mv /home/alice/saved-sentinel {mount}/.keeper-closed && chmod 000 {mount}")

        # E02-REQ-08, 09: unlock opens ~/keeper, gocryptfs is non-dumpable + core 0,
        # and survives keeperd kill with identical inodes and birth times.
        holder = main("keeper-key.service")
        assert person_unlocks()
        open_state = until("open with folder", is_open)
        assert mount in machine.succeed("cat /proc/self/mountinfo")
        gf = int(machine.succeed("pgrep -u alice -f '/gocryptfs'").strip().splitlines()[0])
        assert machine.succeed("stat -c %a /run/user/1000/keeper-key/gocryptfs").strip() == "111"
        assert machine.succeed(f"stat -c '%u:%g' /proc/{gf}/mem").strip() == "0:0"
        limits = machine.succeed(f"grep -i core /proc/{gf}/limits")
        assert re.search(r"size\s+0\s+0", limits), limits
        for look in ("ls /proc/{0}/fd", "head -c 1 /proc/{0}/environ", "head -c 1 /proc/{0}/maps"):
            code, out = machine.execute(AS + look.format(gf) + " 2>&1")
            assert code != 0, (look, out)
            assert "Permission denied" in out, (look, out)

        user_sh(f"mkdir -p {mount}/drive-a && printf 'hello-2.2\\n' > {mount}/drive-a/hello.md")
        ident_before = user(f"stat -c '%i|%W' {mount}/drive-a/hello.md")
        before = main("keeperd.service")
        before_inv = invocation("keeperd.service")
        machine.succeed(f"kill -9 {before}")
        until(
            "keeperd back with folder open",
            lambda: main("keeperd.service") not in (0, before)
            and invocation("keeperd.service") not in ("", before_inv),
        )
        assert until("open again with folder", is_open) == open_state
        assert main("keeper-key.service") == holder
        assert int(machine.succeed("pgrep -u alice -f '/gocryptfs'").strip().splitlines()[0]) == gf
        assert user(f"stat -c '%i|%W' {mount}/drive-a/hello.md") == ident_before

    with subtest("2.2 — clean full lock, half-copy refusal, and busy holder lazy unmount"):
        # Clean full lock -> pair::stop (Sealed), unmount, mode 0000.
        holder = main("keeper-key.service")
        machine.succeed(f"kill -USR2 {main('keeperd.service')}")
        until("full lock with folder", lambda: main("keeper-key.service") not in (0, holder))
        until("locked after full lock", is_locked)
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        machine.fail(AS + f"ls {mount}")

        # Snapshot day-1 ("yesterday") halves.
        user_sh("rm -rf /home/alice/snap1 /home/alice/snap2 && mkdir -p /home/alice/snap1 /home/alice/snap2")
        user_sh(f"cp -a ${data}/protection/pair.kseal /home/alice/snap1/pair.kseal && cp -a {cipher} /home/alice/snap1/cipher")

        # Session 2 -> clean full lock -> snapshot day-2 ("today") halves.
        assert person_unlocks()
        until("open day 2", is_open)
        user_sh(f"printf 'day2\\n' > {mount}/drive-a/day2.md")
        holder = main("keeper-key.service")
        machine.succeed(f"kill -USR2 {main('keeperd.service')}")
        until("full lock day 2", lambda: main("keeper-key.service") not in (0, holder))
        until("locked day 2", is_locked)
        user_sh(f"cp -a ${data}/protection/pair.kseal /home/alice/snap2/pair.kseal && cp -a {cipher} /home/alice/snap2/cipher")

        # E02-REQ-13: yesterday's folder + today's data directory -> FolderOlder!
        user_sh(f"rm -rf {cipher} && cp -a /home/alice/snap1/cipher {cipher}")
        assert not person_unlocks()
        assert "closed folder is older than the data directory" in journal(), journal()
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"

        # E02-REQ-13: today's folder + yesterday's data directory -> DirectoryOlder!
        user_sh(f"rm -rf {cipher} && cp -a /home/alice/snap2/cipher {cipher}")
        user_sh("cp -a /home/alice/snap1/pair.kseal ${data}/protection/pair.kseal")
        assert not person_unlocks()
        assert "data directory is older than the closed folder" in journal(), journal()
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"

        # Restore today's pair -> opens cleanly again.
        user_sh("cp -a /home/alice/snap2/pair.kseal ${data}/protection/pair.kseal")
        user_sh("rm -rf /home/alice/snap1 /home/alice/snap2")
        assert person_unlocks()
        until("open restored", is_open)

        # Busy holder at full lock (cwd + open fd + mmap per AD-24): logged,
        # lazily unmounted, gocryptfs ended, 0000 restored.
        busy_code = (
            f"import mmap, pathlib, time; "
            f"f = open('{mount}/drive-a/hello.md', 'rb'); "
            f"m = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ); "
            f"pathlib.Path('/home/alice/busy-ready').write_text('ready'); "
            f"time.sleep(120)"
        )
        user_sh("rm -f /home/alice/busy-ready")
        user(
            f"systemd-run --user --unit=busy-holder.service "
            f"-p WorkingDirectory={mount}/drive-a "
            f"-- python3 -c " + shlex.quote(busy_code)
        )
        until("busy holder mapped", lambda: machine.execute("test -f /home/alice/busy-ready")[0] == 0)
        holder = main("keeper-key.service")
        machine.succeed(f"kill -USR2 {main('keeperd.service')}")
        until("busy full lock", lambda: main("keeper-key.service") not in (0, holder), 45)
        until("locked after busy", is_locked)
        kk_log = journal("keeper-key.service")
        assert "holder kept closed folder busy" in kk_log, kk_log
        for kind in ("WorkingDir", "OpenFile", "MemoryMapped"):
            assert f"kind={kind}" in kk_log, (kind, kk_log)
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        machine.execute(AS + "systemctl --user stop busy-holder.service")
        user_sh("rm -f /home/alice/busy-ready")

    with subtest("2.2 — mid-session gocryptfs SIGABRT leaves no core dump, locks cleanly, and recovers"):
        assert person_unlocks()
        until("open before gf crash", is_open)
        holder = main("keeper-key.service")
        gf = int(machine.succeed("pgrep -u alice -f '/gocryptfs'").strip().splitlines()[0])
        # Send SIGABRT (not SIGKILL) to prove dumpable=0 + RLIMIT_CORE=0 keeps
        # systemd-coredump from writing any core dump for gocryptfs!
        machine.succeed(f"kill -ABRT {gf}")
        until("full lock on folder death", lambda: main("keeper-key.service") not in (0, holder), 45)
        assert "Closing { reason: FolderLost" in journal(), journal()
        until("locked after folder death", is_locked)
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        dumps = machine.succeed("coredumpctl list --no-pager")
        assert "coreutils" in dumps, dumps
        assert "gocryptfs" not in dumps, dumps

        # Direct signal-6 (SIGABRT) proof on the exact staged `0111` gocryptfs
        # binary under the same `RLIMIT_CORE = (0, 0)` inherited from
        # `keeper-key` (`leave_no_dumps()` + `LimitCORE=0`): `keeper-key` runs
        # gocryptfs with `GOTRACEBACK=none` (Go turns SIGABRT into exit 2).
        # Re-running the staged `0111` binary with `RLIMIT_CORE=(0, 0)` and
        # `GOTRACEBACK=crash` kills it by actual signal 6 (rc == -6) and proves
        # zero corefile is written (no `present` dump in `coredumpctl` and no
        # file in `/var/lib/systemd/coredump`, unlike `coreutils`).
        sig6_py = (
            "import os, resource, shutil, signal, subprocess, tempfile, time; "
            "resource.setrlimit(resource.RLIMIT_CORE, (0, 0)); "
            "d = tempfile.mkdtemp(prefix='gf-sig6-'); "
            "p = subprocess.Popen(['/run/user/1000/keeper-key/gocryptfs', '-init', d], "
            "stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, "
            "env={'GOTRACEBACK': 'crash'}); "
            "time.sleep(0.4); "
            "os.kill(p.pid, signal.SIGABRT); "
            "rc = p.wait(); "
            "shutil.rmtree(d, ignore_errors=True); "
            "print(f'rc={rc}')"
        )
        sig6_out = user("python3 -c " + shlex.quote(sig6_py))
        assert sig6_out == "rc=-6", f"expected signal 6 (SIGABRT, rc=-6), got {sig6_out!r}"
        time.sleep(1)
        dumps = machine.succeed("coredumpctl list --no-pager")
        print(dumps)
        assert "coreutils" in dumps and "present" in dumps, dumps
        gf_dumps = [ln for ln in dumps.splitlines() if "gocryptfs" in ln]
        assert all("present" not in ln.split() for ln in gf_dumps), dumps
        corefiles = machine.succeed("ls /var/lib/systemd/coredump/ 2>/dev/null || true")
        assert "coreutils" in corefiles, corefiles
        assert "gocryptfs" not in corefiles, corefiles

        # Next unlock recovers cleanly from the unclean stop.
        assert person_unlocks()
        until("open after folder death recovery", is_open)
        assert user(f"cat {mount}/drive-a/hello.md") == "hello-2.2"

    with subtest("2.2 — Q-9 longname durability across real power cut and AD-5 orphan detection"):
        # Flush prior test setup to disk so the crash tests ONLY `fsync` + `flush_ciphertext`
        # on the newly created `drive-cut/sub` and >175-byte longname below.
        machine.succeed("sync")
        long_name = "long-" + ("x" * 190) + ".md"
        write_code = "\n".join([
            "import os",
            f"d = {mount + '/drive-cut/sub'!r}",
            "os.makedirs(d, exist_ok=True)",
            f"for fn, body in [('note.md', b'survived-cut\\n'), ({long_name!r}, b'longname-survived\\n')]:",
            "    fd = os.open(os.path.join(d, fn), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)",
            "    os.write(fd, body)",
            "    os.fsync(fd)",
            "    os.close(fd)",
            "dfd = os.open(d, os.O_RDONLY)",
            "os.fsync(dfd)",
            "os.close(dfd)",
        ])
        user("python3 -c " + shlex.quote(write_code))
        # Flush ciphertext metadata (`gocryptfs.diriv`, `*.name`, dirs) through keeper-key (`Q-9`).
        for rel in ("drive-cut/sub", f"drive-cut/sub/{long_name}"):
            before_flush = journal().count(f"flushed {rel}: ok")
            user_sh(f"printf '%s' '{rel}' > ${data}/stand-in-flush")
            machine.succeed(f"kill -HUP {main('keeperd.service')}")
            until(f"flush {rel}", lambda r=rel, b=before_flush: journal().count(f"flushed {r}: ok") > b)

        # Real ungraceful power cut (QEMU killed immediately without sync or unmount!).
        machine.crash()
        machine.start()
        machine.wait_for_unit("multi-user.target")
        login()

        # Before keeper-key starts: bare folder is ALREADY mode 0000 (`EACCES`) on disk!
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        code, out = machine.execute(AS + f"ls {mount} 2>&1")
        assert code != 0 and "Permission denied" in out, out

        user("systemctl --user start keeper-key.service")
        user("systemctl --user start keeperd.service")
        until("locked after power cut", is_locked)
        assert person_unlocks()
        until("open after power cut", is_open)

        # Both synced file and >175-byte longname survived the power cut and appear in listings!
        listing = user(f"ls -1 {mount}/drive-cut/sub").splitlines()
        assert "note.md" in listing, listing
        assert long_name in listing, listing
        assert user(f"cat {mount}/drive-cut/sub/note.md") == "survived-cut"
        assert user(f"cat {mount}/drive-cut/sub/{long_name}") == "longname-survived"

        # AD-5 orphan detection: SIGKILL keeper-key (unclean stop; ExecStopPost --clean clears
        # dead mount & locks 0000), truncate the `.name` sidecar to 10 non-empty bytes (corrupt
        # non-empty sidecar!), restart & unlock -> keeper-key detects the orphan via DecryptPath
        # and holds deletions on `drive-cut`.
        machine.succeed(f"kill -9 {main('keeper-key.service')}")
        until("failed after kill", lambda: shows("keeper-key.service", "ActiveState") == "failed")
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        sidecar = user(f"find {cipher} -name 'gocryptfs.longname.*.name'").splitlines()[0]
        user_sh(f"chmod 600 {shlex.quote(sidecar)} && truncate -s 10 {shlex.quote(sidecar)} && chmod 400 {shlex.quote(sidecar)}")

        user("systemctl --user reset-failed keeper-key.service")
        user("systemctl --user start keeper-key.service")
        until("locked before orphan unlock", is_locked)
        assert person_unlocks()
        until("open with orphan detected", is_open)
        until("orphans reported", lambda: "orphans: drive-cut" in since_start())

        # B2: a clean full lock + reopen WITHOUT repairing the corrupt sidecar
        # MUST still report `orphans: drive-cut` (orphan holds never vanish on clean stop!).
        holder = main("keeper-key.service")
        machine.succeed(f"kill -USR2 {main('keeperd.service')}")
        until("clean full lock with unresolved orphan", lambda: main("keeper-key.service") not in (0, holder))
        until("locked with unresolved orphan", is_locked)
        assert person_unlocks()
        until("reopened with unresolved orphan", is_open)
        until("orphans still reported after clean stop", lambda: "orphans: drive-cut" in since_start())

    with subtest("INV-3: no byte of a key on the disk, in a log or in a file in memory"):
        machine.succeed("journalctl --sync; journalctl --flush; sync")
        said = machine.succeed("${search} <<< '" + "\n".join(root) + "'").strip()
        assert said == "found in nothing", said
        # The search does find what is there.
        there = user("cat ${data}/protection/envelope | od -An -v -tx1 -N 46 | tr -d ' \\n'")
        said = machine.succeed("${search} <<< '" + there + "'").strip()
        assert "the disk" in said, said

    with subtest("it stops as it is told"):
        user("systemctl --user stop keeper-key.service")
        assert shows("keeper-key.service", "Result") == "success"
        assert mount not in machine.succeed("cat /proc/self/mountinfo")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
        assert not machine.succeed("ls ${data}/wire").strip()
        # B5: `--clean` exits non-zero when the bare folder is damaged (missing sentinel).
        user_sh(f"chmod 700 {mount} && mv {mount}/.keeper-closed /home/alice/saved-s && chmod 000 {mount}")
        code, _ = machine.execute(AS + "/home/alice/bin/keeperd --keep-key --clean --data-dir ${data}")
        assert code != 0, "expected --clean to fail on damaged bare folder"
        user_sh(f"chmod 700 {mount} && mv /home/alice/saved-s {mount}/.keeper-closed && chmod 000 {mount}")
        user("/home/alice/bin/keeperd --keep-key --clean --data-dir ${data}")
        assert machine.succeed(f"stat -c %a {mount}").strip() == "0"
  '';
}
