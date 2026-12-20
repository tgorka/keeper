# keeperd at login (story E03 S1; E03-REQ-04, E03-REQ-05, E03-REQ-13, OKR-2):
# a NixOS VM test with two nodes over a keeper package built from a local
# release tarball.
#
# - `nixos` imports keeper's NixOS module with `programs.keeper.daemon.enable`;
# - `hm` imports home-manager's NixOS module (fetched here, pinned; not a flake
#   input of keeper) and keeper's home-manager module with the same option.
#
# On each, `alice` logs in on tty1; her login profile seeds `wire.enabled=1` in
# `wire/state.db` and starts a stand-in session target bound to
# `graphical-session.target`, which wants `keeperd.service`. Then `keeperd` is
# `active`, `keeper-cli app health` exits 0, and no `keeper` process runs. On
# `nixos` also: a lock held by `flock` leaves the unit `failed` (exit 3, no
# restart) with `data_dir_locked` in the journal, `kill -9` is restarted, the
# installed unit verifies clean, and a crash loop stops at the start limit.
#
# Run: scripts/test-linux-daemon.sh <tarball>, which builds this file with
#   nix build --impure -L --file nix/tests/daemon.nix --argstr tarball <abs path>
{
  tarball,
}:
let
  # keeper's own nixpkgs pin (flake.lock), so the package is the flake's.
  locked = (builtins.fromJSON (builtins.readFile ../../flake.lock)).nodes.nixpkgs.locked;
  nixpkgs = builtins.fetchTree locked;
  pkgs = import nixpkgs { system = "x86_64-linux"; };
  inherit (pkgs) lib;

  # home-manager at a master commit of the same week as the nixpkgs pin
  # (2026-12-09), fetched by the test only.
  homeManager = builtins.fetchTarball {
    url = "https://github.com/nix-community/home-manager/archive/24e60be4c1e46ad242ef55631be1eabcb5f4065e.tar.gz";
    sha256 = "1xiylfxkjgvpbrjwna8hp0jk6y1pslivr6wr06096hzcn8qag8a1";
  };

  keeper = pkgs.callPackage ../package.nix {
    localTarball = builtins.path {
      path = tarball;
      name = "keeper-local.tar.gz";
    };
  };
  # What the modules read from keeper's flake: the package, and the source
  # tree (`web-manifest.nix` reads the extension id from it).
  self = {
    outPath = ../..;
    packages.x86_64-linux.keeper = keeper;
  };

  dataDir = "/home/alice/.local/share/dev.tgorka.keeper";

  # Alice's login on tty1: the wire switched on in keeperd's own store (as
  # keeper's Settings would), then the stand-in graphical session.
  session =
    { pkgs, ... }:
    {
      users.users.alice = {
        isNormalUser = true;
        uid = 1000;
      };
      services.getty.autologinUser = "alice";
      systemd.user.targets.keeper-test-session = {
        description = "A stand-in graphical session";
        bindsTo = [ "graphical-session.target" ];
        wants = [ "graphical-session-pre.target" ];
        after = [ "graphical-session-pre.target" ];
      };
      environment.loginShellInit = ''
        if [ "$(id -u)" = 1000 ] && [ "$(tty)" = /dev/tty1 ] && [ ! -e /tmp/keeper-session-started ]; then
          # home-manager links the unit at its activation, which may still run.
          while [ ! -e "''${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/keeperd.service" ] \
            && [ ! -e /etc/systemd/user/keeperd.service ]; do sleep 0.2; done
          mkdir -p "$HOME/.local/share"
          mkdir -p -m 700 ${dataDir} ${dataDir}/wire
          ${pkgs.sqlite}/bin/sqlite3 ${dataDir}/wire/state.db \
            "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
             INSERT OR REPLACE INTO settings(key, value) VALUES ('wire.enabled', '1');"
          chmod 600 ${dataDir}/wire/state.db
          systemctl --user daemon-reload
          systemctl --user start keeper-test-session.target
          touch /tmp/keeper-session-started
        fi
      '';
      environment.systemPackages = [
        pkgs.util-linux
        pkgs.procps
      ];
      virtualisation.memorySize = 2048;
    };
in
pkgs.testers.runNixOSTest {
  name = "keeper-daemon";

  nodes.nixos = {
    imports = [
      session
      (import ../module.nix self)
    ];
    programs.keeper = {
      enable = true;
      package = keeper;
      secretService = false;
      daemon.enable = true;
    };
  };

  nodes.hm = {
    imports = [
      session
      "${homeManager}/nixos"
    ];
    home-manager = {
      useGlobalPkgs = true;
      useUserPackages = true;
      users.alice = {
        imports = [ (import ../home-manager.nix self) ];
        home.stateVersion = "25.11";
        programs.keeper = {
          enable = true;
          package = keeper;
          daemon.enable = true;
        };
      };
    };
  };

  testScript = ''
    def user(machine, command):
        return machine.succeed(
            "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 HOME=/home/alice "
            + command
        )

    def user_fails(machine, command):
        return machine.fail(
            "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 HOME=/home/alice "
            + command
        )

    def is_active(machine):
        machine.wait_until_succeeds(
            "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 "
            + "systemctl --user is-active keeperd.service | grep -qx active",
            timeout=120,
        )

    def serves(machine):
        user(machine, "${keeper}/bin/keeper-cli app health")
        machine.fail("pgrep -x keeper")
        machine.fail("pgrep -x .keeper-wrapped")

    start_all()

    for machine in (nixos, hm):
        machine.wait_for_unit("multi-user.target")
        machine.wait_until_succeeds("test -e /tmp/keeper-session-started", timeout=180)
        # E03-REQ-04 / E03-REQ-05: active at login, the wire answers, no window.
        is_active(machine)
        serves(machine)
        print(user(machine, "systemctl --user show -p UnitFileState,ActiveState,MainPID keeperd.service"))

    # E03-REQ-03 on a real manager: the lock first. Held by `flock`, the
    # start fails with exit 3 and is not restarted.
    user(nixos, "systemctl --user stop keeperd.service")
    nixos.execute(
        "runuser -u alice -- flock ${dataDir}/keeper.lock sleep 600 >/dev/null 2>&1 &"
    )
    nixos.wait_until_succeeds("pgrep -x flock")
    user_fails(nixos, "systemctl --user start keeperd.service")
    nixos.sleep(5)
    state = user(nixos, "systemctl --user is-failed keeperd.service || true").strip()
    assert state == "failed", f"keeperd is {state!r} with the lock held"
    journal = nixos.succeed("journalctl _SYSTEMD_USER_UNIT=keeperd.service --no-pager")
    assert "data_dir_locked" in journal, journal
    # flock(1) hands the lock to its child: end both, then wait until it is free.
    nixos.succeed("pkill -x flock; pkill -x sleep; true")
    nixos.wait_until_succeeds("! pgrep -x flock && flock -n ${dataDir}/keeper.lock true")
    user(nixos, "systemctl --user reset-failed keeperd.service")
    user(nixos, "systemctl --user start keeperd.service")
    is_active(nixos)

    # E03-REQ-02: a crash is restarted; the stale wire.sock is cleared.
    pid = user(nixos, "systemctl --user show -p MainPID --value keeperd.service").strip()
    nixos.succeed(f"kill -9 {pid}")
    nixos.wait_until_succeeds(
        "runuser -u alice -- env XDG_RUNTIME_DIR=/run/user/1000 "
        + f"systemctl --user show -p MainPID --value keeperd.service | grep -vx '{pid}' | grep -vx 0",
        timeout=60,
    )
    is_active(nixos)
    serves(nixos)

    # E03-REQ-02 in the VM: the installed unit verifies clean.
    print(user(nixos, "systemd-analyze --user verify /etc/systemd/user/keeperd.service"))

    # Review HIGH 1: a keeperd that keeps crashing stops at the start limit
    # (5 starts in 60 s) instead of restarting every 2 s for ever.
    for _ in range(10):
        state = user(nixos, "systemctl --user is-failed keeperd.service || true").strip()
        if state == "failed":
            break
        pid = user(nixos, "systemctl --user show -p MainPID --value keeperd.service").strip()
        if pid != "0":
            nixos.succeed(f"kill -9 {pid}")
        nixos.sleep(3)
    result = user(nixos, "systemctl --user show -p Result --value keeperd.service").strip()
    assert result == "start-limit-hit", f"keeperd ended {result!r}"
  '';
}
