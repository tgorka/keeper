# keeper on Linux (x86_64; nixarchy / Omarchy on NixOS, Hyprland)

keeper builds for `x86_64-unknown-linux-gnu` from the same project as the Mac
app. This page is how to build it, how to install it with Nix (the one Linux
package keeper ships), and what is different there. The per-feature list of
differences lives in `docs/constraints-and-limitations.md` § Linux desktop.

## Install on NixOS (nixarchy)

keeper's repository is a flake. In the NixOS flake that builds the machine:

```nix
{
  inputs.keeper = {
    url = "github:tgorka/keeper";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, keeper, ... }: {
    nixosConfigurations.<host> = nixpkgs.lib.nixosSystem {
      modules = [
        keeper.nixosModules.default
        { programs.keeper.enable = true; }
      ];
    };
  };
}
```

then `nh os switch` (or `sudo nixos-rebuild switch --flake .#<host>`).
`programs.keeper.enable` installs the package, registers `keeper://` links
through its desktop entry, and keeps gnome-keyring on as the Secret Service
(`programs.keeper.secretService`, default `true`; nixarchy enables
gnome-keyring itself, so this changes nothing there).

**Start at login:** `programs.keeper.autostart = true;` (default `false`)
installs `/etc/xdg/autostart/dev.tgorka.keeper.desktop`, which runs the
package's wrapped `bin/keeper` and stays valid across updates and garbage
collection. A Nix install has no "Launch at login" switch in Settings (it says
so there): the switch would write the unwrapped binary of one store
generation, which starts without the wrapper's environment (TLS, media,
schemas) and disappears at the next garbage collection. If your session does
not run XDG autostart entries (Hyprland started without a session manager
such as uwsm), put `exec-once = keeper` in the Hyprland config instead.

**keeper's background service at login:** `programs.keeper.daemon.enable = true;`
(default `false`) starts `keeperd` (`docs/local-api.md` § keeper's background
service) with every graphical session: the package's systemd user unit
`keeperd.service`, wanted by `graphical-session.target`, which runs that
package's `keeperd --service`. The unit comes from the package, so it survives
updates and garbage collection with it. It is independent of `autostart`, which
starts the window. The local socket stays off until you turn it on in Settings ›
Agents › Local socket; nothing in the module writes keeper's switches. Settings
› Background & dock shows the service's state with its switch disabled: "Set by
your system configuration".

**home-manager**, on NixOS or any other Linux: `imports = [ keeper.homeManagerModules.default ];`
then `programs.keeper.enable = true;` (installs the package into the profile)
and `programs.keeper.daemon.enable = true;` (links the package's unit as
`~/.config/systemd/user/keeperd.service` and into
`graphical-session.target.wants`; Linux only, and it needs a package that ships
`keeperd`). `programs.keeper.package` picks another package. A switch that
changes the unit reloads the user manager (`systemctl --user daemon-reload`,
when the user's bus is reachable); a running `keeperd` keeps its old binary
until it restarts (`systemctl --user restart keeperd`, or the next login).

**The companion:** `programs.keeper.companion.enable = true;` (default `false`,
in both modules) installs T3 Code's server beside keeper and runs it at login, for
a machine without T3 Code; the package `keeper-with-companion` is the same without
a module. T3 Code is another maker's program under its own licence:
[companion.md](companion.md).

Without the module: `environment.systemPackages = [ keeper.packages.x86_64-linux.default ];`
(or `home.packages` under home-manager), or the overlay
`nixpkgs.overlays = [ keeper.overlays.default ];` and `pkgs.keeper`.

**Updating** is Nix's: `nix flake update keeper`, then rebuild. The store is
read-only, so keeper's in-app updater is off in a Nix install; Settings ›
About says so and *Check for updates* tells you when a newer release is out.

**Former git drives** whose repository config still names keeper's executable
as their Git LFS filter (`filter.lfs.clean`/`smudge`): git folder sync has
ended (121.4), keeper refuses the filter invocation (exit 1) and git passes
the content through. Run `git lfs install` in such a repository to restore
standard git-lfs handling.

### Before the first Linux release is published

`nix/release.json` pins the published tarball. Until a release has carried a
Linux tarball its `hash` is `null` and building `.#keeper` refuses with a
sentence that points here (evaluation still succeeds, so `nix flake check`
and `nix flake show` pass). Build a tarball from a checkout and install that
instead:

```sh
scripts/build-linux.sh                         # → dist-linux/keeper-<v>-x86_64-linux.tar.gz
KEEPER_TARBALL=$PWD/dist-linux/keeper-<v>-x86_64-linux.tar.gz \
  nix build --impure .#keeper-local            # → ./result/bin/keeper
nix profile install --impure .#keeper-local    # or install it into your profile
```

## Build

`scripts/build-linux.sh [out-dir]` on an x86_64 Linux host with Rust (the
version `rust-toolchain.toml` names), bun, and the development files of
WebKitGTK 4.1, GTK 3, libsoup 3, GStreamer 1 and D-Bus (Debian/Ubuntu:
`libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libgstreamer1.0-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev pkg-config`), and `make` and `perl`
for the OpenSSL under SQLCipher, which is compiled from source (D-118).
It builds keeper-cli, `keeperd`, the frontend and the app (`tauri build --no-bundle`), and
packs a deterministic tarball (`bin/keeper`, `bin/keeper-cli`, `bin/keeperd`,
`lib/systemd/user/keeperd.service`, the desktop entries, icons, NOTICE/LICENSE and
`build-sha.txt`) with its `.sha256` and the SRI hash Nix pins. `CARGO_BUILD_JOBS=2` keeps it inside a small machine.

It ends by checking that the tarball holds no file of T3 Code
(`scripts/check-companion-not-shipped.py`, [companion.md](companion.md)).

`scripts/smoke-linux.sh <keeper>` starts a build on a virtual display with a
fresh home and its own session bus and fails on an early exit or a panic.

**The companion window** is a second process of `bin/keeper` (`docs/local-api.md` § The companion) with an app id
of its own, `dev.tgorka.keeper.companion` (Wayland's `app_id`, X11's class). Where it has a title bar or a place in a
dock, the desktop takes its name and keeper's icon from
`share/applications/dev.tgorka.keeper.companion.desktop`, which no launcher lists; a window rule names it by that id.
`scripts/companion-window-live.sh [--server <t3>] [--shots <dir>]` runs that window for real, in a sandbox with a
virtual display, on a page of the test's and, given a T3 Code 0.1.17 server outside `/home`, on that server.

`scripts/test-linux-daemon.sh <tarball>` builds the Nix package from a tarball
and runs `nix/tests/daemon.nix`, a NixOS VM test of two machines (the NixOS
module, and home-manager's NixOS module with keeper's home-manager module): at
login `keeperd` is `active`, `keeper-cli app health` answers with no `keeper`
process, a held data-directory lock leaves the unit `failed`, and a killed
`keeperd` is restarted. `scripts/test-linux-companion.sh` does the same for the
companion's server and needs no tarball.

The Nix package (`nix/package.nix`) is a binary package over that tarball:
`autoPatchelfHook` points the executables at nixpkgs' GTK/WebKitGTK/libsoup,
`wrapGAppsHook3` supplies GIO modules (TLS through glib-networking), GStreamer
plugins (base, good, bad, ugly and libav, so the `.mp4`/`.m4a` recordings a Mac
syncs play in the app and keeper can [record audio](recording.md#on-linux-audio-only))
and schemas, and the tray's dlopened
`libayatana-appindicator` is put on the RPATH. A tarball run outside Nix plays
and records only what the distribution's GStreamer plugins can: recording needs
the base and good plugins, and libav for `.m4a` (Debian/Ubuntu:
`gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-libav`; the
AAC encoder of the bad plugins is used when it is there). A source build inside
Nix is not offered: the frontend's bun
dependencies would need a fixed-output derivation of `node_modules` that
changes with every lockfile bump, and the Rust build pulls a vendored Swift
bridge path that only matters on macOS — the cost buys nothing the tarball's
reproducible inputs (commit, `bun.lock`, `Cargo.lock`, toolchain) do not.

### Test desktop startup and the data directory

The Linux shell CI job runs the real programs in temporary homes under Xvfb.
The headless suite marks these window tests ignored. Selecting them requires
`KEEPER_SHELL_E2E=1` and a debug build beside keeperd. Install Xvfb and xauth
with the build dependencies, then run these commands from the checkout.

```sh
cd src-tauri
cargo build -p keeper -p keeperd
KEEPER_SHELL_E2E=1 GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 \
  xvfb-run -a cargo nextest run -p keeperd --test shell_e2e --run-ignored only
```

## Releasing

The release workflow's `linux-app` job builds the tarball on the tag and
attaches it with its `.sha256` to the hand-made draft, like keeper-cli. A tag
cannot carry its own artifact's hash, so after the upload:

```sh
scripts/pin-linux-release.sh v<version>        # writes nix/release.json
git commit -m "pin the v<version> linux tarball" nix/release.json
```

## keeper's background service

`keeperd` (`docs/local-api.md` § keeper's background service) starts at login as
a systemd user unit, `keeperd.service` (the tarball's
`lib/systemd/user/keeperd.service`, from `deploy/linux/keeperd.service`):

- `Type=notify`: `keeperd --service` sends `READY=1` once it holds
  `keeper.lock` and `wire.sock` is bound, so `systemctl --user start keeperd`
  returns when it answers. Another holder of the lock (keeper's window running
  in embedded mode) makes it exit `3` before that, and the unit is `failed`
  without a restart (`RestartPreventExitStatus=2 3`); any other failure is
  restarted after two seconds, at most five starts a minute
  (`StartLimitIntervalSec=60s`, `StartLimitBurst=5`): a `keeperd` that keeps
  failing ends `failed` (`start-limit-hit`) instead of restarting for ever.
- It is wanted by, ordered after and part of `graphical-session.target`, so it
  starts with the session and takes the environment the session manager (uwsm
  on nixarchy) imports into the user manager, and stops with it. On a stop it
  drains for up to 12 seconds and closes the channel of the window it started.
  Then it closes its stores and waits, side by side with that, up to 15 seconds
  for the window to exit on its own (it shares the unit's cgroup); only what is
  left — WebKit's helper processes of a window already gone — is killed.
  A session that never reaches `graphical-session.target` (Hyprland started
  without uwsm or another session manager) never starts the enabled unit:
  start it from the compositor's autostart instead, e.g. Hyprland's
  `exec-once = systemctl --user start keeperd`.
- **The window asks nobody when the system ends it.** Closed by `keeperd`, or by
  `SIGTERM`, `SIGINT` or `SIGHUP`, it has its pages write what waits (drafts, notes,
  the texts of files nobody saved), finishes a recording that is under way (the open
  segment closed, the manifest written) and exits with `0`, mostly in under a second.
  Whatever hangs in it, it is gone within 14 seconds: then it ends itself by
  `SIGKILL`, with what is on the disk by that time. Only a person's own quit asks, and
  a question it left on the screen holds none of this.
  A script closes keeper by `SIGTERM` to the window, waits up to 15 seconds for that
  process to be gone, and stops `keeperd` after it; `systemctl --user stop keeperd`
  alone does both.
- **The text of a file nobody saved** is kept in keeper's data directory from a moment
  after it was typed until it is saved or discarded (up to a second and a half of typing,
  and what stands in a note before its own save has failed, is lost to a kill or a power
  cut): a file for each text,
  `~/.local/share/dev.tgorka.keeper/unsaved-files/<author>-<id>.json` (below
  `$XDG_DATA_HOME` where that is set, and on a Mac in
  `~/Library/Application Support/dev.tgorka.keeper/unsaved-files/`). The folder is this
  user's alone, and whoever can read this account's files can read them; `<author>` is a
  hash of the server and the person, who are named inside.
  After a stop, a crash or a power cut keeper offers a text beside its file, to its author
  only, and puts it into the editor of one window when they say so; never by itself, and
  not into a file others write in live. The words of a note that could not be saved are
  kept there too, and are in the list "Unsaved text". Where the disk does not take a text
  keeper says so while you type.
  What was typed before keeper knew who is signed in is its author's if they are who
  worked here last, by the same sign-in: that is written down as soon as they are known.
  Otherwise its author is `unknown`: it is offered
  while nobody is signed in to the agents server, and whoever signs in is told only that
  there is such a text. A file there that is no text, or whose name and content disagree
  about the author, is not deleted: it is renamed to `<name>.<when>.unread` and left.
- `Environment=MALLOC_…`: glibc keeps freed memory for each thread, and
  keeperd's reading of a large drive's list of files left hundreds of megabytes
  that way. The three settings bound it (`docs/performance.md` § *keeperd's
  memory after its rounds*). The window keeperd starts does not get them. A unit
  written before this line was there has to be written again: with Settings'
  switch off and on, or by hand.
- Its log is the journal: `journalctl --user -u keeperd`.
- There is no socket activation: an idle `keeperd` is cheap
  (`docs/performance.md`), and with it stopped `keeper-cli` says "keeper is not
  running, or its wire is off".

**Installing it:** with Nix, the module options above. From the tarball,
Settings › Background & dock › *Background service*: on, keeper writes
`~/.config/systemd/user/keeperd.service` (`$XDG_CONFIG_HOME/systemd/user/` when
set) with `ExecStart=` naming the `keeperd` beside the running `keeper`, then
runs `systemctl --user daemon-reload`, checks that systemd loaded it
(`LoadState=loaded`; anything else is an error and the switch stays off), and
runs `systemctl --user enable keeperd.service`; off, it runs `systemctl --user
disable --now keeperd.service` and leaves the file. The file is written whole
(a temporary file beside it, then a rename) and never through a symbolic link:
when the unit, `systemd/` or `systemd/user/` is a link (home-manager, a
dotfiles folder), keeper writes nothing and says something else manages it. Switching on does not start it now: while keeper's window
holds the data directory (embedded mode) a started `keeperd` would only exit
`3`, so it starts at the next login, as Settings says. A `keeper` in a folder
whose path holds a quote (`"` or `'`), a backslash, a dollar sign, `*`, `?`, `[`,
`]` or a control character is refused with a sentence (systemd refuses an
executable path with `'*?[` even quoted, and expands `$`); a `%` is written
`%%`. Move
the unpacked tarball and switch it on again to point the unit at the new place.

### The keeper of the key

`keeperd --keep-key` is another program in the same file: the one that will keep the key of this
device's data while everything else of keeper is restarted or installed anew (D-118). **It is
switched off:** nothing starts its unit, `keeper-key.service`, no setting leads to it, and keeperd
does not ask it for a key yet. Its unit lies beside `keeperd.service` in the tarball and the Nix
package. It stays that way for now: the disk and the screen are locked by the system, and the whole
of D-118 is deferred (its last section).

- It opens no store and does not take `keeper.lock`. It holds `<data dir>/key.lock` and listens on
  `<data dir>/wire/key.sock` (`0600`), a line of its own that carries no operation of
  `docs/local-api.md`.
- **Who may speak there:** the main process of `keeperd.service`, and nobody else, asked of systemd
  by the number of the process (`MainPID`) while the kernel holds that process. Being in the unit's
  control group is not enough: any program of the same user can put itself there. That guards against
  mistakes. A program of the same user that means harm can change the unit itself.
- **The key comes from a person.** The program that asks for it speaks over a connection that
  keeperd lends it, so keeperd never sees the root key and gets single keys below it. The holder
  believes nobody: a key has to open the envelope on the disk.
- **When everything locks:** at the long limit since a person last unlocked, counted on a clock that
  counts sleep; by hand; at a cut-off; and when the login session is gone or closing, also where
  the user lingers. logind may be silent for a minute, in an update for example. Without a login
  session no key is taken.
- **Before it wipes the key** it lets keeperd save and close: at most ten minutes, and only while
  keeperd says that it is still at work. After a minute of silence it stops waiting for the saving,
  after another minute for the stores. With keeperd gone it waits for nothing.
- **It is not restarted after a death** (`Restart=no`): the key is gone then, and a person brings it
  back. After a full lock it ends with `75` and systemd starts what is installed by then, with a
  memory in which no key ever was. That is how a newer one takes over, and one without a key makes
  room at once.
- It leaves no core file, no other program of the user can look into it, and none of it goes to a
  swap disk (`MemorySwapMax=0`). On its way over the line a key lies in the kernel's buffer of
  the socket, which is freed and not wiped; no program of the user can read that. Hibernation writes all memory to the disk: that disk has to be
  encrypted.
- **One closed folder (`gocryptfs` ≥ 2.7.0, AD-5, AD-24):** active only when
  `<data dir>/protection/folder.json` exists (`gocryptfs` is not needed when switched off). While
  closed, the bare mount point stays mode `0000` and holds only `.keeper-closed`; anything else in
  it — or an empty directory missing its sentinel — refuses the mount. Mounting widens the covered
  directory descriptor to `0300` only around `fusermount3` (`_FUSE_COMMFD`) and restores `0000`
  underneath the mount before starting an execute-only (`0111`, non-dumpable) copy of `gocryptfs`
  with `-fg -q -nosyslog -readdirplus` and the derived folder password on stdin. Both halves of the
  pair (`protection/pair.kseal` and `<mount>/.keeper-internal/pair`) advance together before
  `State::Open` is announced; halves from different sessions are refused, naming which half is
  older. Targeted ciphertext metadata (`gocryptfs.diriv`, `*.name`, directories) is flushed via
  `-ctlsock` (`EncryptPath`), and unclean restarts scan the ciphertext for orphaned
  `gocryptfs.longname.*` entries so deletions on affected drives are held. `ExecStopPost` runs
  `keeperd --keep-key --clean` (a no-op when `folder.json` is absent).

`nix/tests/key-keeper.nix` tries all of this on a machine of its own.

### The companion beside it

To connect the companion (Settings › Companion), `keeperd` runs T3 Code's command line, `t3`, once: the
one `KEEPER_COMPANION_CLI` names, else a `t3` on **its own** `PATH`, else `<T3's home>/bin/t3`. A user
service's `PATH` is short — systemd's default is `/usr/local/bin:/usr/bin` and the like, not what a shell
adds — so a `t3` installed under the home is not found, and keeper says so, naming the variable. Name it for
the unit and start it again:

```sh
systemctl --user edit keeperd      # [Service] / Environment=KEEPER_COMPANION_CLI=/full/path/to/t3
systemctl --user restart keeperd
```

A `t3` that is a script finds its interpreter (`node`) beside it, whatever the unit's `PATH` is, unless
another user may write that folder. T3's home is `KEEPER_COMPANION_HOME`, else `T3CODE_HOME`, else `~/.t3`.

`scripts/companion-e2e.sh --server /path/to/t3` runs the whole of it in a sandbox: the real T3 Code
server with a stand-in agent, and the real `keeperd` started as the unit starts it. The person's own T3, keeper
and home do not exist in there.

## What is different on Linux

- **Shortcuts use Alt where the Mac uses ⌘** (owner ruling, 2026-12-14):
  `Alt+K` search (the palette without a River), `Alt+1`…`Alt+8` views, `Alt+Shift+F` search, `Alt+Shift+B` the
  side menu, shown or hidden, `Alt+?` the cheat sheet. A Mac chord with ⌘⌥ becomes `Ctrl+Alt+…` (`Ctrl+Alt+N` new
  note), because ⌥ *is* Alt and `Alt+N` is already New Chat. Super is never
  bound (Hyprland owns it); AltGr never fires a shortcut, so Polish letters
  type. Text editing keeps Linux's Ctrl conventions (Ctrl+C/V/X/Z/A,
  Ctrl+arrows, Ctrl+S in the editors, Ctrl-click to add to a selection). The
  modifier is decided once: Rust's `PlatformVm.desktop.chord`, read by
  `src/lib/chord.ts`; every label comes from Rust (`chord_label`).
- **No menu bar.** Every menu item is in the search behind `>` (`Alt+K`), in
  the palette (Options › Commands) and the cheat sheet (`Alt+?`). keeper's own
  side menu is hidden until you ask for it ([river.md](river.md)).
- **Window.** Under a tiling compositor (Hyprland, sway, niri, river) keeper
  draws no title bar; elsewhere the window keeps its normal decorations. The
  minimum width stays 960 px — the layout's floor — so on a 1920-wide screen a
  half-screen tile with gaps is a few pixels short and Hyprland clips the
  window's right edge; give keeper a wider tile or float it.
- **Closing the window** hides keeper while its tray icon is on (Quit is in
  the tray menu) and quits it when the tray icon is off. Launching keeper
  again (from the launcher or a key you bind to `keeper`) brings the running
  window forward; `keeper://` links reach the running keeper the same way.
- **Global shortcuts** work on X11 only. Under Wayland keeper registers none
  and Settings › Shortcuts says why; bind a key that runs `keeper` in your
  Hyprland config instead (a second launch brings the window forward).
- **Secrets** live in the Secret Service (gnome-keyring, KWallet) and survive
  a reboot; where none answers, in the kernel session keyring, which forgets
  them at logout. A secret an older build left in the session keyring is moved
  to the Secret Service on first use. A Secret Service that answers but will
  not store a secret (a locked login keyring whose unlock prompt is dismissed
  or left unanswered for 60 seconds) does not fail the sign-in: the secret is
  kept in the session keyring, with a warning in the log, and moved to the
  Secret Service the next time keeper reads it there. A desktop whose Secret
  Service has no login keyring yet is asked to create one — when keeper first
  stores a secret, or when it first reads one an older build left in the
  session keyring and moves it over; if you dismiss that dialog, the next
  such read asks again. If you leave an unlock prompt alone, keeper gives up
  on it after 60 seconds but the dialog stays on screen until you answer or
  close it.
- **Encryption at rest.** `keeper.db` and `archive.db` rely on your disk
  encryption (LUKS), if you set one up; first run and Settings say so. At
  startup, off the path to the first window, keeper runs one unprivileged
  check of the block device holding its data directory by reading
  `/proc/self/mountinfo` and `/sys/dev/block/` — no root, no helper binary,
  no prompt. It follows device-mapper slaves (`dm/uuid` beginning with
  `CRYPT-`) through LVM and partitions, resolves `btrfs` subvolumes and
  multi-device filesystems back to every underlying block device, and checks
  the mount where the data directory actually lives (including when it sits on
  another disk). When that disk is confirmed not encrypted — or any backing
  device of a multi-device filesystem or volume group is not encrypted —
  keeper shows one plain notice suggesting LUKS and records it in
  `disk-encryption.json` inside its data directory, so restarting does not
  repeat the notice unless the disk later changes from encrypted to
  unencrypted. When keeper cannot tell (for example on ZFS, `ecryptfs`,
  `gocryptfs`, overlay, virtual, or network filesystems, or when mountinfo or
  sysfs cannot be read), it says nothing rather than guessing. The optional
  passphrase for the Matrix stores, and a recovery key you save, go only to
  the Secret Service, never to the session keyring: if the Secret Service will
  not take one (a locked keyring you do not unlock), adding the account or
  saving the key fails and says so. On a desktop without a Secret Service
  keeper does not offer either, because the session keyring would forget them
  at logout (and the encrypted stores with the passphrase); copy the recovery
  key somewhere safe instead.
- **Reveal** is "Show in file manager": the freedesktop `FileManager1`
  `ShowItems` call (Nautilus, Dolphin…), falling back to the OpenURI portal on
  the folder. Open uses the default app through xdg-open / the portal.
- **No screen or camera recording, no transcription, no graph worker**
  (macOS-only engines; the graph worker runs only inside keeper-hq's agent
  image). **Audio is recorded**, from the river map's Recordings place, with a
  pause: `docs/recording.md` § *On Linux: audio only*. It needs PipeWire with
  its PulseAudio service (`pipewire-pulse`, on NixOS
  `services.pipewire.pulse.enable`) or PulseAudio.
- **Updater**: none on Linux. The Linux release carries no updater artifacts,
  so neither a Nix install nor the tarball downloads updates itself; Settings ›
  About says how that copy is updated, and *Check for updates* tells you when
  a newer release is out.
- **One keeper per session** needs a session bus. Where the session-bus
  address cannot be read (for example `DBUS_SESSION_BUS_ADDRESS=disabled:` in
  a container) keeper starts without that check and logs a warning. A second
  keeper started that way finds the data directory's lock
  (`~/.local/share/dev.tgorka.keeper/keeper.lock`, or
  `$XDG_DATA_HOME/dev.tgorka.keeper/keeper.lock` when `XDG_DATA_HOME` is
  absolute) held: it runs with its local socket off and agent panels closed,
  logs a warning naming the holder, and Settings › Agents › Local socket
  names it too and changes nothing there.
- **Local socket and MCP.** keeper serves the same local API as on a Mac
  (`docs/local-api.md`), at `~/.local/share/dev.tgorka.keeper/wire/wire.sock`
  (`$XDG_DATA_HOME/dev.tgorka.keeper/wire/wire.sock` when `XDG_DATA_HOME` is
  absolute): a Unix socket in a `0700` directory, mode `0600`, checked against
  the caller's uid; never a TCP or UDP port. It is off until you switch it on
  in Settings › Agents › Local socket; "Let agents on this computer draw panels
  in keeper" lets agents draw panels there. `keeper-cli` ships beside `keeper`
  (`bin/keeper-cli` in the tarball, on `PATH` with the Nix package), so an
  agent reaches keeper with
  `claude mcp add --transport stdio keeper -- keeper-cli mcp` (any other MCP
  client: `{"command": "keeper-cli", "args": ["mcp"]}`), run as you with your
  `HOME` and `XDG_DATA_HOME`.
- **A file another device deleted or a release frees** leaves this disk only
  when keeper can confirm no program has it open. On Linux, `keeper` and
  `keeperd` first ask the kernel directly with a transient write lease
  (`fcntl(F_SETLEASE, F_WRLCK)`, released immediately with `F_UNLCK`, with
  `SIGIO` ignored process-wide so a concurrent opener cannot interrupt the
  daemon). That answers in microseconds on local filesystems (`ext4`, `btrfs`,
  `xfs`, `tmpfs`) without reading `/proc`, so processes of yours that carry
  capabilities keeper lacks — such as `systemd --user` or a capability-wrapped
  `gnome-keyring-daemon` — no longer block remote deletes or release sweeps.
  On filesystems or paths where leases do not apply (FUSE, `gocryptfs`, NFS,
  non-owned files), keeper falls back lazily to the AD-125 `/proc/<pid>/fd`
  walk (at most one `/proc` snapshot per release sweep). If a capability-wrapped
  process still blinds `/proc` on such a filesystem, the file stays safely on
  disk rather than risking data loss, Sync stops reporting "Up to date", and
  the drive's folder node on the map and its Sync card offer **Remove it here**
  so you can remove each untouched file explicitly (refused if a program is
  confirmed to hold it open or if you edited the file locally).
- **Light and dark** follow the desktop through the portal's Settings
  interface, which `xdg-desktop-portal-gtk` provides (the Hyprland portal alone
  does not).
