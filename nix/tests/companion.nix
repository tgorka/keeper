# The companion's server as a systemd user unit (companion 3.1; E03-REQ-03,
# E03-REQ-04, E03-REQ-08): a NixOS VM test over the pinned T3 Code server.
#
# - `nixos` imports keeper's NixOS module with `programs.keeper.companion.enable`;
# - `hm` imports home-manager's NixOS module (fetched here, pinned as in
#   daemon.nix) and keeper's home-manager module with the same option. On it
#   `bob` has the joined package in a profile and enables the unit by hand, as
#   docs/companion.md says.
#
# Everyone's home is new, and the machines have no network but their own. The
# server answers with the pinned version and protocol on 127.0.0.1 only, its
# output is nowhere in the journal, a crash is restarted, and a home that
# another server owns leaves the unit stopped, with one line that says why. It
# does not start where T3 Code has its own service, nor on another T3 Code's home.
#
# keeper itself is a stand-in here: two programs that write down what they are
# told about the companion. What is proved is the server, its unit and how
# together.nix joins them to a keeper; daemon.nix proves keeper's own unit.
#
# Run: scripts/test-linux-companion.sh
let
  # keeper's own nixpkgs pin (flake.lock), so the package is the flake's.
  locked = (builtins.fromJSON (builtins.readFile ../../flake.lock)).nodes.nixpkgs.locked;
  pkgs = import (builtins.fetchTree locked) {
    system = "x86_64-linux";
    config.allowUnfreePredicate =
      pkg:
      builtins.elem (lib.getName pkg) [
        "t3code-server"
        "keeper-with-companion"
      ];
  };
  inherit (pkgs) lib;

  homeManager = builtins.fetchTarball {
    url = "https://github.com/nix-community/home-manager/archive/24e60be4c1e46ad242ef55631be1eabcb5f4065e.tar.gz";
    sha256 = "1xiylfxkjgvpbrjwna8hp0jk6y1pslivr6wr06096hzcn8qag8a1";
  };

  keeper = pkgs.stdenv.mkDerivation {
    pname = "keeper-stand-in";
    version = "0";
    dontUnpack = true;
    installPhase = ''
      mkdir -p $out/bin
      for program in keeper keeperd; do
        printf '#!%s\necho "$KEEPER_COMPANION_CLI"\n' ${pkgs.runtimeShell} >$out/bin/$program
        chmod +x $out/bin/$program
      done
      install -Dm644 ${../../deploy/linux/keeperd.service} $out/lib/systemd/user/keeperd.service
      substituteInPlace $out/lib/systemd/user/keeperd.service \
        --replace-fail "ExecStart=/usr/bin/keeperd" "ExecStart=$out/bin/keeperd"
    '';
    passthru.keeperdUnit = "lib/systemd/user/keeperd.service";
    meta.mainProgram = "keeper";
  };
  companion = pkgs.callPackage ../companion/package.nix { };
  together = companion.withKeeper keeper;
  # What a later pin looks like to systemd and to the modules: another start
  # line. A new description alone restarts nothing under either switch.
  nextCompanion =
    pkgs.runCommand "t3code-server-next"
      {
        meta.mainProgram = "t3";
        passthru.withKeeper = keeper: together.override { companion = nextCompanion; };
      }
      ''
        mkdir -p $out/bin $out/lib/systemd/user
        ln -s ${companion}/bin/t3 $out/bin/t3
        sed -e 's/^Description=.*/Description=the next one/' \
          -e "s|^ExecStart=${companion}/|ExecStart=$out/|" \
          ${companion}/lib/systemd/user/keeper-companion.service \
          >$out/lib/systemd/user/keeper-companion.service
        grep -q "^ExecStart=$out/bin/t3 serve" $out/lib/systemd/user/keeper-companion.service
      '';
  nextTogether = nextCompanion.withKeeper keeper;
  # T3 Code's own service, as far as systemd is concerned.
  theirUnit = pkgs.writeTextDir "share/systemd/user/t3code.service" ''
    [Service]
    ExecStart=${pkgs.coreutils}/bin/sleep infinity
  '';
  self = {
    outPath = ../..;
    packages.x86_64-linux = { inherit keeper companion; };
  };

  # A port of the test's own, through a drop-in as docs/companion.md shows.
  port = 3795;

  machine = {
    # A person who is not logged in: the unit needs no session, no desktop.
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      linger = true;
    };
    environment.systemPackages = [
      pkgs.curl
      pkgs.iproute2
    ];
    virtualisation.memorySize = 3072;
    virtualisation.cores = 2;
  };
in
pkgs.testers.runNixOSTest {
  name = "keeper-companion";

  nodes.nixos = {
    imports = [
      machine
      (import ../module.nix self)
    ];
    programs.keeper = {
      enable = true;
      secretService = false;
      companion.enable = true;
    };
    systemd.user.services.keeper-companion.environment.T3CODE_PORT = toString port;
    specialisation.next.configuration.programs.keeper.companion.package = nextCompanion;
    specialisation.theirs.configuration.systemd.user.services.t3code = {
      wantedBy = [ "default.target" ];
      serviceConfig.ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
    };
    # Someone who has T3 Code's own service in her packages.
    users.users.carol = {
      isNormalUser = true;
      uid = 1002;
      linger = true;
      packages = [ theirUnit ];
    };
    # User managers the unit is not for: root's, and one like GDM's login
    # screen has, whose number is above the system's.
    users.users.root.linger = true;
    users.groups.gdm = { };
    users.users.gdm-greeter = {
      isSystemUser = true;
      uid = 60578;
      group = "gdm";
      home = "/var/lib/gdm-greeter";
      createHome = true;
      linger = true;
    };
  };

  nodes.hm = {
    imports = [
      machine
      "${homeManager}/nixos"
    ];
    users.users.bob = {
      isNormalUser = true;
      uid = 1001;
      linger = true;
    };
    home-manager = {
      useGlobalPkgs = true;
      useUserPackages = true;
      users.alice = {
        imports = [ (import ../home-manager.nix self) ];
        home.stateVersion = "25.11";
        programs.keeper = {
          enable = true;
          companion.enable = true;
        };
        specialisation.next.configuration.programs.keeper.companion.package = nextCompanion;
        xdg.configFile."systemd/user/keeper-companion.service.d/port.conf".text = ''
          [Service]
          Environment=T3CODE_PORT=${toString port}
        '';
      };
    };
    system.extraDependencies = [
      together
      nextTogether
    ];
  };

  testScript =
    { nodes, ... }:
    ''
      import json
      import re

      pin = json.loads("""${builtins.readFile ../companion/t3.json}""")
      unit = "keeper-companion.service"

      def as_user(command, uid=1000, name="alice"):
          return (
              f"runuser -u {name} -- env XDG_RUNTIME_DIR=/run/user/{uid} HOME=/home/{name} "
              f"PATH=/run/current-system/sw/bin {command}"
          )

      def prop(machine, key, **who):
          return machine.succeed(as_user(f"systemctl --user show -p {key} --value {unit}", **who)).strip()

      def sockets(machine, server, **who):
          """The addresses that every process of a unit listens on, TCP and UDP."""
          group = machine.succeed(as_user(f"systemctl --user show -p ControlGroup --value {server}", **who)).strip()
          assert group, f"{server} does not run"
          pids = set(machine.succeed(f"find /sys/fs/cgroup{group} -name cgroup.procs -exec cat {{}} +").split())
          lines = machine.succeed("ss -Hltunp").splitlines()
          return {line.split()[4] for line in lines if pids & set(re.findall(r"pid=(\d+)", line))}

      def serves(machine, port=${toString port}, server=unit, **who):
          address = f"http://127.0.0.1:{port}"
          machine.wait_until_succeeds(f"curl -fsS {address}/.well-known/t3/environment", timeout=180)
          answer = json.loads(machine.succeed(f"curl -fsS {address}/.well-known/t3/environment"))
          assert answer["serverVersion"] == pin["version"], answer
          assert answer["orchestrationProtocolVersion"] == pin["orchestrationProtocolVersion"], answer
          page = machine.succeed(f"curl -fsS {address}/")
          assert "<html" in page, page[:200]
          listening = sockets(machine, server, **who)
          assert f"127.0.0.1:{port}" in listening, listening
          open_to_others = {a for a in listening if not a.startswith(("127.0.0.1:", "[::1]:"))}
          assert not open_to_others, open_to_others

      def printed(machine, uid=1000):
          """The lines the unit's own processes left in the journal, systemd's aside."""
          return machine.succeed(
              f"journalctl -q -o cat --no-pager _SYSTEMD_USER_UNIT={unit} _UID={uid}"
          ).splitlines()

      def refused(machine, because, **who):
          """The unit did not start its server, was not tried again, and said why in one line."""
          # RestartSec is 5: a restart would have come and gone.
          machine.sleep(8)
          state = {key: prop(machine, key, **who) for key in ("ActiveState", "Result", "NRestarts", "MainPID")}
          assert state == {"ActiveState": "inactive", "Result": "exec-condition", "NRestarts": "0", "MainPID": "0"}, state
          said = printed(machine, who.get("uid", 1000))
          assert because in said[-1], said
          return len(said)

      def updated_but_running(machine, switch):
          """An update brings the next unit, and the server stays the one that ran."""
          pid = prop(machine, "MainPID")
          machine.succeed(switch)
          assert prop(machine, "Description") == "the next one", prop(machine, "Description")
          assert prop(machine, "MainPID") == pid, "the update restarted the server"
          machine.succeed(as_user(f"systemctl --user restart {unit}"))
          assert prop(machine, "MainPID") != pid
          serves(machine)

      start_all()

      with subtest("the module: the pinned server, on loopback, before anyone logs in"):
          nixos.wait_for_unit("user@1000.service")
          serves(nixos)
          assert printed(nixos) == [], printed(nixos)
          nixos.succeed("test -f /home/alice/.t3/userdata/server-runtime.json")
          # The home is its owner's alone; what the agents write is not.
          assert nixos.succeed("stat -c %a /home/alice/.t3").strip() == "700"
          mask = nixos.succeed(f"grep Umask /proc/{prop(nixos, 'MainPID')}/status").split()[1]
          assert mask == "0022", mask
          shipped = nixos.succeed("cat ${companion}/lib/systemd/user/keeper-companion.service")
          assert "Environment=T3CODE_PORT=3773\n" in shipped, shipped
          print(nixos.succeed(as_user(f"systemctl --user status --no-pager {unit}")))
          nixos.succeed(as_user(f"systemd-analyze --user verify /etc/systemd/user/{unit}"))

      with subtest("not for root, nor for a login screen"):
          for uid, home in ((0, "/root"), (60578, "/var/lib/gdm-greeter")):
              nixos.wait_for_unit(f"user@{uid}.service")
              nixos.wait_until_succeeds(
                  f"setpriv --reuid {uid} --regid $(id -g $(id -nu {uid})) --init-groups env XDG_RUNTIME_DIR=/run/user/{uid} "
                  f"systemctl --user show -p ConditionResult --value {unit} | grep -qx no",
                  timeout=60,
              )
              nixos.fail(f"test -e {home}/.t3")

      with subtest("keeper is told where the server's command is, and it works beside the server"):
          cli = nixos.succeed(as_user("keeperd")).strip()
          assert cli == "${companion}/bin/t3", cli
          assert nixos.succeed(as_user("keeper")).strip() == cli
          assert nixos.succeed(as_user("env KEEPER_COMPANION_CLI=/mine keeperd")).strip() == "/mine"
          issued = json.loads(nixos.succeed(as_user(
              f"{cli} auth session issue --scope orchestration:read --scope orchestration:operate "
              "--ttl 1h --label keeper --json --base-dir /home/alice/.t3"
          )))
          assert sorted(issued["scopes"]) == ["orchestration:operate", "orchestration:read"], issued["scopes"]

      with subtest("a crash is restarted"):
          pid = prop(nixos, "MainPID")
          nixos.succeed(f"kill -9 {pid}")
          nixos.wait_until_succeeds(
              as_user(f"systemctl --user show -p MainPID --value {unit}") + f" | grep -vx {pid} | grep -vx 0",
              timeout=60,
          )
          serves(nixos)

      with subtest("a NixOS update waits for the person"):
          updated_but_running(
              nixos, "/run/current-system/specialisation/next/bin/switch-to-configuration test"
          )

      with subtest("asked to stop, it is stopped, not failed"):
          nixos.succeed(as_user(f"systemctl --user stop {unit}"))
          assert prop(nixos, "ActiveState") == "inactive", prop(nixos, "ActiveState")
          assert printed(nixos) == [], printed(nixos)

      with subtest("T3 Code's own service in a person's packages: this one never starts"):
          carol = {"uid": 1002, "name": "carol"}
          nixos.wait_for_unit("user@1002.service")
          theirs = nixos.succeed(as_user("systemctl --user show -p FragmentPath --value t3code.service", **carol)).strip()
          assert theirs == "/etc/profiles/per-user/carol/share/systemd/user/t3code.service", theirs
          refused(nixos, "t3code.service", **carol)
          nixos.fail("test -e /home/carol/.t3")

      with subtest("T3 Code's own service on this home: at login it gets the home, every time"):
          units = "/home/alice/.config/systemd/user"
          nixos.succeed(as_user(f"mkdir -p {units}"))
          nixos.succeed(
              f"printf '%s\n' '[Service]' 'StandardOutput=null' 'StandardError=null' "
              "'ExecStart=${companion}/bin/t3 serve --base-dir /home/alice/.t3 --host 127.0.0.1 --port 3797 --no-browser' "
              f"'[Install]' 'WantedBy=default.target' >{units}/t3code.service"
          )
          nixos.succeed(as_user("systemctl --user daemon-reload"))
          nixos.succeed(as_user("systemctl --user enable t3code.service"))
          for login in (1, 2):
              nixos.succeed("systemctl restart user@1000.service")
              serves(nixos, 3797, server="t3code.service")
              assert refused(nixos, "t3code.service") == login
          nixos.succeed(as_user("systemctl --user disable --now t3code.service"))
          nixos.succeed(f"rm {units}/t3code.service")
          nixos.succeed(as_user("systemctl --user daemon-reload"))

      with subtest("a home another server owns: stopped, once, with one line"):
          nixos.succeed(as_user(
              "systemd-run --user --unit=other -p StandardOutput=null -p StandardError=null "
              "${companion}/bin/t3 serve --base-dir /home/alice/.t3 --host 127.0.0.1 --port 3796 --no-browser"
          ))
          serves(nixos, 3796, server="other.service")
          owner = nixos.succeed("cat /home/alice/.t3/userdata/server-runtime.json")
          before = len(printed(nixos))
          nixos.succeed(as_user(f"systemctl --user start {unit}"))
          nixos.wait_until_succeeds(as_user(f"systemctl --user is-failed {unit}"), timeout=120)
          # RestartSec is 5: a restart would have come and gone three times.
          nixos.sleep(20)
          state = {name: prop(nixos, name) for name in ("ActiveState", "ExecMainStatus", "NRestarts", "MainPID")}
          assert state == {"ActiveState": "failed", "ExecMainStatus": "78", "NRestarts": "0", "MainPID": "0"}, state
          said = printed(nixos)[before:]
          assert len(said) == 1 and "owns /home/alice/.t3" in said[0], said
          # The owner was left alone.
          assert nixos.succeed("cat /home/alice/.t3/userdata/server-runtime.json") == owner
          serves(nixos, 3796, server="other.service")
          nixos.succeed(as_user("systemctl --user stop other"))

      with subtest("another T3 Code's home: left alone until the person hands it over"):
          nixos.succeed(as_user(f"systemctl --user reset-failed {unit}"))
          database = nixos.succeed("sha256sum /home/alice/.t3/userdata/statev2.sqlite")
          nixos.succeed(as_user(f"systemctl --user start {unit}"))
          refused(nixos, "/home/alice/.t3 belongs to another T3 Code")
          assert nixos.succeed("sha256sum /home/alice/.t3/userdata/statev2.sqlite") == database
          # As docs/companion.md says.
          nixos.succeed(as_user("sh -c 'echo ~/.t3 >~/.local/state/keeper-companion/home'"))
          nixos.succeed(as_user(f"systemctl --user start {unit}"))
          serves(nixos)
          nixos.succeed(as_user(f"systemctl --user stop {unit}"))

      with subtest("a port that is taken: a few tries, then stopped"):
          nixos.succeed(as_user(
              "systemd-run --user --unit=port -p StandardOutput=null -p StandardError=null "
              "${companion}/bin/t3 serve --base-dir /home/alice/elsewhere --host 127.0.0.1 --port ${toString port} --no-browser"
          ))
          serves(nixos, server="port.service")
          nixos.succeed(as_user(f"systemctl --user start {unit}"))
          nixos.wait_until_succeeds(
              as_user(f"systemctl --user show -p Result --value {unit}") + " | grep -qx start-limit-hit",
              timeout=180,
          )
          assert prop(nixos, "ExecMainStatus") == "1", prop(nixos, "ExecMainStatus")

      with subtest("T3 Code's own service from the system's configuration: the same"):
          nixos.succeed("/run/booted-system/specialisation/theirs/bin/switch-to-configuration test")
          nixos.succeed("systemctl restart user@1000.service")
          theirs = nixos.succeed(as_user("systemctl --user show -p FragmentPath --value t3code.service")).strip()
          assert theirs == "/etc/systemd/user/t3code.service", theirs
          refused(nixos, "t3code.service")

      with subtest("home-manager: the same unit for one person"):
          # At a machine's first boot alice's user manager may start before
          # home-manager has linked her units: this is her next login.
          hm.wait_for_unit("home-manager-alice.service")
          hm.succeed("systemctl restart user@1000.service")
          serves(hm)
          assert printed(hm) == [], printed(hm)
          assert hm.succeed(as_user("/etc/profiles/per-user/alice/bin/keeperd")).strip() == "${companion}/bin/t3"

      with subtest("a home-manager update waits for the person"):
          updated_but_running(hm, as_user(
              "${nodes.hm.home-manager.users.alice.home.activationPackage}/specialisation/next/activate"
          ))

      with subtest("a profile: the unit linked, enabled, updated and removed by hand"):
          bob = {"uid": 1001, "name": "bob"}
          profile = "/home/bob/.nix-profile"
          units = "/home/bob/.config/systemd/user"
          hm.succeed(f"ln -s ${together} {profile}")
          hm.succeed(as_user(f"mkdir -p {units}/{unit}.d", **bob))
          hm.succeed(as_user(
              f"sh -c 'printf \"[Service]\\nEnvironment=T3CODE_PORT=3796\\n\" >{units}/{unit}.d/port.conf'", **bob))
          hm.succeed(as_user(f"ln -s {profile}/share/systemd/user/{unit} {units}/", **bob))
          hm.succeed(as_user("systemctl --user daemon-reload", **bob))
          hm.succeed(as_user(f"systemctl --user enable --now {unit}", **bob))
          serves(hm, 3796, **bob)
          print(hm.succeed(f"ls -l {units} {units}/default.target.wants"))

          # The link goes through the profile, so an update of the profile is one
          # of the unit. systemd's own link names the old store path; once that
          # is collected, it still starts the unit, by its name.
          hm.succeed(f"ln -sfn ${nextTogether} {profile}")
          hm.succeed(as_user("systemctl --user daemon-reload", **bob))
          assert prop(hm, "Description", **bob) == "the next one"
          assert prop(hm, "UnitFileState", **bob) == "enabled", prop(hm, "UnitFileState", **bob)
          hm.succeed(as_user(f"ln -sfn /nix/store/collected/{unit} {units}/default.target.wants/{unit}", **bob))
          hm.succeed(as_user("systemctl --user daemon-reload", **bob))
          assert unit in hm.succeed(as_user("systemctl --user show -p Wants default.target", **bob))

          hm.succeed(as_user(f"systemctl --user disable --now {unit}", **bob))
          hm.fail(f"test -e {units}/{unit}")
          hm.fail("curl -fsS http://127.0.0.1:3796/")
          # Removing the server leaves the person's conversations.
          hm.succeed("test -d /home/bob/.t3/userdata")
          # alice's server is another person's: it never stopped.
          serves(hm)
    '';
}
