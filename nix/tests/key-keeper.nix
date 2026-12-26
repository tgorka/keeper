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
    environment.systemPackages = [ pkgs.procps ];
    virtualisation.memorySize = 1536;
  };

  testScript = ''
    import re
    import time

    AS = "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 HOME=/home/alice "

    def user(command):
        return machine.succeed(AS + command).strip()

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
        assert not machine.succeed("ls ${data}/wire").strip()
  '';
}
