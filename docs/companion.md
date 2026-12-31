# The companion: T3 Code beside keeper

keeper's companion is **T3 Code**, a program in which you talk to AI agents and
let them work. keeper keeps your knowledge and the map; T3 Code runs the agents
and holds the conversations. The companion joins them on one computer. This page
says whose T3 Code is, how to get its server where there is none, and how to
update and remove it.

## Whose it is

T3 Code is made by **T3 Tools, Inc.** (<https://t3.codes>,
<https://github.com/pingdotgg/t3code>). **keeper is not affiliated with,
endorsed by or maintained by T3 Tools, Inc.** The names T3 Code and T3, and their
logos, belong to T3 Tools, Inc.; keeper uses the names only to say which program
it talks about.

- T3 Code's own code is under the MIT licence. The archive its makers publish
  also holds parts under other terms: Anthropic's Claude Agent SDK and Cursor's
  SDK ("all rights reserved", under their makers' terms) and two LGPL-3.0
  modules (`lamejs`, `heic-to`). T3 Code lists them all in its Settings › About ›
  Legal › Open source licenses.
- For that reason **keeper never ships T3 Code**. keeper's repository names one
  version, its address and its hash (`nix/companion/t3.json`), and your computer
  fetches it from T3 Code's own release page. No keeper release and no build
  cache of keeper's holds a file of it.
- By installing it you accept T3 Code's terms and those of the agents you use in
  it. They are between you and their makers.

## What keeper does with it

keeper only connects, and only while the companion is switched on in keeper's
Settings. It never starts, stops, updates or configures T3 Code: the service
below is your systemd's, not keeper's.

T3 Code runs agents with your rights on this computer, and it has its own
connections to the network: to the makers of the models, to `npm` for new
versions of the agents, and to T3 Code's makers for usage counts. The service
below switches the usage counts off.

The window from the map starts with T3 Code's list of threads folded, so a conversation's details (lineage, servers,
git) stand docked beside it; what you fold or unfold there stays.

## In keeper's window, or in its own

On Linux T3 Code's client can stand **inside keeper's window** (D-120). keeper lays T3 Code's own page over a rectangle of its own and draws
nothing on it; a page of keeper's never learns its address, a code or a title from it. Where keeper cannot do that (a Mac, for now) the
separate window opens as before. Going to a window of its own and back opens the same conversation there anew, with the text and the
pictures you had not sent; a dictation or a download that is going on ends.

- **On the stone, or in the whole window** (D-122). Opened from the map a conversation stands on the river's large stone, where that has
  the room: a map of about 1240 by 780 px. Opened from anywhere else, or by `Full screen` beside Companion in `Places`, it has the whole window.
  Going from one to the other loads nothing: draft, scroll and what runs stay.
- **In the whole window** its bar has, at the right, the one thing that needs you while there is one (a recording with `Stop`, a drive in
  trouble, incognito), `Places`, `Shrink to map` and the separate window. `Places` opens keeper's list over the river, and so does `Alt+K` the
  search: T3 Code gives way and stands again as it was when they close. No menu stands beside it unless you show the side menu (`Alt+Shift+B`),
  or there is no River.
- **Ways in:** Companion in `Places` or the side menu, a conversation on the Companion stone, its flag, `/nixi` in the bar, the pinned conversation, and
  the menu of a saved conversation's node. A row's, a node's and the pinned button's menu (right click) also offer the other places. What
  you named last is what a plain press does next.
- **Around the stone** stands what the conversation connects to: the file it is saved in, files recorded in completed checkpoints on
  this computer, explicit GitHub pull requests, notes and people you sent as `keeper://d/…` links, and the project's sessions and
  their people. `n links` lists them all in T3 Code's place.
- **How those links are found, and their limits:** while you stand on the stone, keeper joins one local snapshot from T3 Code to
  drives already held and readable on this computer, in memory alone. Nothing is written to a drive or a graph, no agent answer or
  tool diff is scanned, and repositories outside your drives are left out. Pressing a pull request hides T3 Code and shows the full
  `https://github.com/…` address with **Cancel** focused first before opening your browser. Inspection is bounded (at most the latest
  512 visible items, 128 checkpoints, 24 changed files, 12 named notes or people, and 8 pull requests); when a bound, omitted history,
  a busy cooldown or an unread drive leaves something unchecked, the stone says `Some links could not be checked.` without hiding T3
  Code. A conversation of another machine shows only its project's sessions and people when keeper lists it (below); keeper never
  reads a remote transcript.
- **On the stone T3 Code is narrower than on its own.** Its list, and its diff, files and terminal, lie over the chat there. Read, answer
  and steer on the stone; review in full screen.
- **After keeper was closed** Companion opens the conversation that stood there last; or a new one, when that one is gone or
  a new one stood there. keeper keeps its number for that, not its title, and forgets it when you disconnect. One of a linked machine that T3
  Code shows through the link is not kept: the one before it opens. One that T3 Code opened on that machine itself is, and when that
  machine does not answer then, T3 Code says so.
- **Beside it** stands the list of conversations: new, search over titles, projects, groups and tags on every shelf, who needs you, who
  works, pinned, the projects with T3 Code's groups, machines, workflows, saved, settled and archived. A right click, or Shift+F10 on a
  line, opens all about one: open, pin, snooze, settle, archive, save. Settle and Archive can be undone for 8 seconds.
  **What an agent asks you is answered in the conversation alone**, never in the list.
- **Put away** on the stone leads to the map under it, and the Companion flag brings the conversation back. While it stands there the map's
  own small conversation gives way; it is there again afterwards, as you left it.
- **Ask about this…** in a stone's, row's, search result's or breadcrumb's menu, on stone and preview controls, in the Inspector, as
  **Ask about this file** in an open file, and with **Alt+A** on Linux (where **AltGr** is ignored) begins a new conversation with one line
  in the draft: its name and its `keeper://d/…` link. Nothing of the file's content goes along, nothing is copied to the clipboard, and
  nothing is sent until you send it.
- **Conversations about this** in a node's Inspector (under **All properties**, or via **Conversations about this** beside Incoming links in
  the summary) lists conversations about or linking to that node: same-drive saved Chat Logs (recorded via optional `t3_about` frontmatter
  when you already keep conversations, or an active outgoing link) joined with local conversations keeper has checked on this device during
  this session. Opening the Inspector makes **zero T3 Code requests**. After a restart, unsaved associations are forgotten until you open
  the conversation again; older saved copies without a recorded subject or backlink cannot establish one offline. When disconnected from
  T3 Code, the section shows saved links only. keeper reads the first line of each of your own messages, so one conversation can stand
  with several nodes, and it stays in the list while its agent works and while files change. What you wrote since keeper last looked at a
  conversation is not known until you view it again, nor is one you never opened here. Disconnecting from T3 Code, or adding, removing
  or locking a drive, forgets what was found this way; saved copies stay. **Some conversations could not be checked** means that keeper
  looked at one and could not read all of it, or let an earlier find go to save memory.
- **Shrink** (Shift+F11) goes back to exactly where you came from: to the stone, or to the view you were in. The map lay under the conversation all the while and stands as you left it: at the same stone, row, file or search, with the Inspector if that was open. From a conversation on its stone, **Ask about this…** or one opened from a node's Inspector brings that same Inspector back (drive, expansion, and focus) provided the node is still selected and eligible on that drive (with no duplicate domain). Another view opens as it does from anywhere. The agents work on, and the conversation, its scroll and its draft
  stay: nothing is loaded again. Shift+F11, Companion in `Places` or its flag bring it back; the flag to where you saw it last, on its stone or in the
  whole window. Where the River has gone meanwhile, Shrink leads to Chats, and its button says so.
- **A dialog, the search or a menu of keeper's** that needs the room hides T3 Code for as long as it is open.
- **A narrow window** (below 1316 px) shows the list in the conversation's place while you pick from it.
- The list is this device's, and that of the machines you linked in T3 Code once you switch those on: see below.

| Key | |
| --- | --- |
| F6, Shift+F6 | From the list into T3 Code, and round again, by the side menu where that is shown; back |
| Shift+F11 | Between the whole window and where you came from, both ways |
| F6 on the stone | Out of T3 Code to keeper's bar, and in again; Escape on the bar leads to the map |
| Alt+B | Show or fold the list |
| Alt+T, Alt+/, Alt+J | New conversation, search, who needs you |
| Alt+O | Separate window |
| Alt+A | On the River map (Linux): ask about the focused or selected node or open file (draft only; AltGr ignored) |
| Arrows, Home, End, Enter | Through the list; Right and Left open and fold; Enter opens and leaves the keyboard in the list |
| Shift+F10, Escape | All about a line; one step back in the list |
| Ctrl+Z | Take the last Settle or Archive back, while it is offered |

**From one conversation to the next** while the keyboard is in T3 Code: **Ctrl+Shift+[** and **Ctrl+Shift+]**, T3 Code's own keys. Ctrl+1 to
Ctrl+9 it keeps for its desktop app. To have them here too, open T3 Code's Settings › Keybindings, find *Thread: Jump* and take `isDesktop` out
of the condition of each; that is T3 Code's own setting, on its server, and holds in all its windows. keeper changes none of it and presses no
key for you. Do not do the same with Ctrl+Tab: here it also takes the keyboard out of T3 Code. In keeper's list the arrows and Enter do it.

What an agent asks keeper to show waits in keeper's own line while the conversation is on screen. While the keyboard is in T3 Code all keys are T3 Code's but F6, Shift+F6, F11 and Shift+F11. AltGr is never Alt.

**Its look** is keeper's, in light and dark. keeper chooses it once, and again when keeper's own colours change; in between choose what you
like in T3 Code's Settings › Appearance.

### What works otherwise than in T3 Code's desktop app

This is about Linux, inside keeper's window; on a Mac the separate window is untried. Everything else of T3 Code's is there: approvals, questions and secrets are answered in its page, screenshots can be pasted, a picture of an
answer copied out, and files dropped from a file manager. What is not, and why:

- **A file copied in a file manager** and pasted writes its path, which an agent on this computer can open; it is not attached. keeper reads no
  file because the clipboard names it: any page can write there. Drop it, or use the paper clip.
- **A folder** cannot be dropped, nor more than 10 files or 50 MB at once: keeper hands files over as copies. Write the folder's path.
- **A file cannot be dragged out** of T3 Code's viewer; that needs its desktop app. Save it: you are asked where.
- **An editor on another machine** (over SSH) opens from the desktop app only. The editors of this computer open from here.
- **Links to keeper** (`keeper://…`) in an answer look like links and lead nowhere: T3 Code takes the address away before keeper could see it. An agent
  that shows you stones of your map does it with keeper's card (below), whose *Open* works. Links to other conversations open in place, and web
  links in your browser.
- **Ctrl+1 to Ctrl+9 and Ctrl+Tab**: see above.
- **The diff, files and terminal** stand beside the chat from 980 px on, and over it below that. That is T3 Code's own rule; fold the list, or
  use the whole window.
- **Dictation** needs a voice model on T3 Code's server, as everywhere, and asks you once for the microphone. On a screen that does not show the
  conversation it hears nothing.
- **Paste in the terminal's menu** asks you once whether T3 Code may read what you copied. On Wayland the first press after that question
  pastes nothing: press again. Pasting by the keyboard asks nothing.
- **T3 Code's own notices** do not come from this page: keeper tells you itself (below).
- **keeper's small conversation** beside the map only reads, answers and stops. New conversations with a model and a mode, steering, approvals,
  files, pictures, diffs and terminals are T3 Code's page, one press away, on purpose: a second set of them would always lag behind.

## Your other machines

When you linked other machines in T3 Code (its Settings › Connections, on this computer), keeper can show their active conversations among
this computer's. **It is off** until you switch it on: Settings › Companion › *Show conversations of my other machines*. Until then the list
says in one line how many machines are left out.

- **What keeper reads:** titles, projects and groups, the model, and whether a conversation works or waits for you. Never what is written
  in it. A machine does not say whether it asks a question or for approval, so the row says "Needs you".
- **Of whom:** T3 Code on this computer, and nobody else. It asks the other machines itself, over the links you made. This computer must be
  linked **to** the machine; a link in the other direction does not show it here. A link for reading is enough.
- **What keeper may do there:** open a conversation, where your conversations opened last: on the stone, in full screen, or in the
  separate window when you chose that. Over a link for reading T3 Code's page shows it, and asks for a pairing code of that machine before you
  can write or answer there; over a link that lets this computer work there it connects by itself. Pin, snooze, settle, archive and save are for this
  computer's conversations; do those in T3 Code there.
- **How fresh it is:** what works or waits within 20 seconds while keeper shows the list, else within a minute; all the rest within five
  minutes, such as a conversation that began and ended between two looks.
- **A machine that does not answer** keeps its rows, dimmed, with the time they are from: "birch does not answer. Its list is from 14:05."
  keeper cannot tell whether it is asleep, off or elsewhere. A link that has expired, or that the machine does not accept any more, is said as
  that: link it again in T3 Code. When it answers and yet gives no list twice in a row, keeper says to update T3 Code
  there. Rows of an older list are not counted with who needs you now.
- **Settled, archived and saved** conversations, and notices, stay this computer's. At most 16 machines and 400 conversations of each.

**The access it takes:** a second one, for reading alone, listed in T3 Code as **keeper list** beside *keeper*. Switching the list off,
or disconnecting, gives it back; so does ending it in T3 Code. A link that keeper reads over does not run out after 30 days, as one in use never
does in T3 Code.

## When an agent needs you

When an agent asks you a question or for approval, keeper shows one notice on this computer: "An agent needs you", with the conversation's
title and whether it asks a question or for approval. It never says what is asked, and it has no button: **you answer in the conversation**.

- **A press opens that conversation**, where your conversations opened last: in keeper's window or in the separate one. In keeper's window
  the keyboard stays with keeper until you press in the conversation or F6, so that nothing you type meanwhile answers an agent. On Linux
  the desktop has to support pressing a notice; most do. On a Mac a press brings keeper forward, and Companion in `Places` shows how many need you.
- **Once for each request**, after a restart too. More than three at once are one notice; its press opens the companion, where keeper's
  list shows who waits.
- **You get none** of a conversation you have before you, in the window that has the focus: after two seconds, or once you press something in
  it, keeper takes it that you saw it, also when you leave it unanswered. Nor under Do Not Disturb; what still waits when that ends is told then.
- **It goes away** on Linux once you answered, wherever you did, or opened the conversation. A Mac keeps it until you clear it. When keeper
  ends, some desktops keep its notices; a press on one then does nothing, and keeper does not tell the same again.
- **Disconnect** in Settings, and keeper forgets which requests it told you.
- With message previews off (Settings › Notifications) it does not name the conversation.
- It is about this computer's conversations, while keeper runs, its window open or not.

**To switch it off:** Settings › Companion › *Tell me when an agent needs me*. It is on by default, for this computer alone.

T3 Code's page inside keeper can show no notices of its own, so nobody is told twice. If you also run **T3 Code's own app**, or its page in a
browser, that one may tell you as well: keep one of the two. Switch keeper's off as above, or T3 Code's in its own Settings, or in your
desktop's settings for notifications.

## You already have T3 Code

Then there is nothing to install. keeper finds a T3 Code server that runs on this
computer under your account with its home in `~/.t3`: the desktop app, or T3's
own service. Install plain `keeper`, not the package with the companion, so that
one version of T3 Code works on that home. keeper was tested with the version in
`nix/companion/t3.json`; it needs T3 Code's orchestration protocol 2 and says so
when it finds another.

keeper looks for T3's home in `KEEPER_COMPANION_HOME`, then `T3CODE_HOME`, then
`~/.t3`, and for T3's command in `KEEPER_COMPANION_CLI`, then `t3` on the `PATH`,
then `bin/t3` in that home.

## Linux with Nix, and no T3 Code yet

x86_64 only. The server is about 520 MiB on disk (a download of about 200 MB).

**One command** installs keeper, the server and its service file:

```sh
nix profile install github:tgorka/keeper#keeper-with-companion
```

It takes the place of plain keeper: when that is in your profile, run `nix profile
remove keeper` first.

Until a Linux release of keeper is pinned the command says so and stops. Build a
tarball as in [linux.md](linux.md) and install it instead; `nix profile` then knows
the package as `keeper-local-with-companion`:

```sh
KEEPER_TARBALL=$PWD/dist-linux/keeper-<v>-x86_64-linux.tar.gz \
  nix profile install --impure .#keeper-local-with-companion
```

Nothing runs yet. To start the server now and at every login:

```sh
mkdir -p ~/.config/systemd/user
ln -s ~/.nix-profile/share/systemd/user/keeper-companion.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now keeper-companion
```

Make the link yourself, as above: `systemctl enable` with the file's path would
link one version in the Nix store, and an update would leave it behind.

**NixOS or home-manager:** with keeper's module ([linux.md](linux.md))

```nix
programs.keeper.companion.enable = true;
```

installs the same package and starts the service at login, for every person of
the machine (NixOS) or for one (home-manager). It is off by default and works
beside `programs.keeper.daemon.enable`.

Then open T3 Code's page once to set up an agent (Claude Code, Codex, …): from
the companion in keeper, or in a browser with the link that `t3 pair` prints.

### What the service does

`keeper-companion.service` runs `t3 serve` on **127.0.0.1:3773** with the home
**`~/.t3`**. Another computer reaches it only when you switch on remote access in
T3 Code yourself.

- **Its output is discarded**, because T3 Code prints a pairing code there.
  `journalctl --user -u keeper-companion` shows starts, stops and the reasons
  below; T3 Code's own logs are in `~/.t3/userdata/logs`.
- **It leaves another T3 Code alone.** It does not start where T3 Code has a
  service of its own (`t3code.service`), and not on a `~/.t3` that another T3 Code
  has used: T3 Code's database only moves forward, and an older T3 Code could not
  open it afterwards. When another server already runs on that home, this one
  stops (`status=78`) and is not started again. Each time the journal says why, in
  one line. Nothing is wrong: keeper connects to the server that runs. Switch this
  one off.
- **A home only its owner can open.** The files that agents write in your projects
  keep their usual rights.
- **A crash** is started again after 5 seconds, at most five times in five
  minutes. A port that is already taken ends that way too.
- **It runs while you are logged in.** `loginctl enable-linger` keeps it
  running after you log out.
- It never runs for root or for a login screen's account.

**Another port or home:** in a drop-in, `systemctl --user edit keeper-companion`:

```ini
[Service]
Environment=T3CODE_PORT=3774
Environment=T3CODE_HOME=/path/to/home
```

On NixOS: `systemd.user.services.keeper-companion.environment.T3CODE_PORT = "3774";`.
keeper finds the port by itself. A home other than `~/.t3` it must be told: give
`keeperd` the same `T3CODE_HOME` (`systemctl --user edit keeperd`). Two people on
one computer need two ports.
`Environment=T3CODE_TELEMETRY_ENABLED=true` turns T3 Code's usage counts back on.

**To hand over a `~/.t3` that another T3 Code used** (you removed it and want to
keep the conversations): make sure that T3 Code no longer runs, then

```sh
mkdir -p ~/.local/state/keeper-companion
echo ~/.t3 >~/.local/state/keeper-companion/home
systemctl --user start keeper-companion
```

The older T3 Code may not open that home again. A home that a newer T3 Code used
does not work: the server refuses it and changes nothing.

### Update

The server's version comes with keeper's: a keeper update brings the T3 Code that
keeper was tested with. Update keeper as you installed it: `nix profile upgrade
keeper-with-companion`, or `nix flake update keeper` and a rebuild. The server that
runs stays the old one, because a restart interrupts the agents at work. Restart
it when that suits you, or log in again:

```sh
systemctl --user daemon-reload
systemctl --user restart keeper-companion
```

Do not use `t3 update` or `t3 service install` with this package: both install a
second T3 Code that Nix does not know of.

### Remove

Disconnect in keeper's Settings first; that takes keeper's access away in T3 Code.

```sh
systemctl --user disable --now keeper-companion
nix profile remove keeper-with-companion
nix profile install github:tgorka/keeper        # keeper alone, if you keep it
```

With the modules set `companion.enable = false;`, rebuild, and run
`systemctl --user stop keeper-companion` (or log out). Your conversations and
T3 Code's settings stay in `~/.t3`. Delete that folder yourself if you no longer
want them, and `~/.local/state/keeper-companion` with it; what keeper saved in a
drive is not touched.

## macOS, and Linux without Nix

**Not tested.** keeper's companion has not been tried on a Mac, nor on Linux
without Nix. keeper packages nothing here: you take T3 Code from its makers, and
its own service runs it.

Take the version keeper was tested with, and check that it is the same file.
`nix/companion/t3.json` has its address and its hash, for Apple silicon and for
x86_64 Linux:

```sh
curl -fLO <the url for your system>
openssl dgst -sha256 -binary t3-*.tar.gz | openssl base64 -A   # must be the hash there, after "sha256-"
mkdir ~/t3-code
tar -xzf t3-*.tar.gz -C ~/t3-code --strip-components=1
~/t3-code/t3 install            # the `t3` command, in ~/.local/bin
~/t3-code/t3 service install    # runs it from login
```

`t3 service install` fetches the same version once more and checks it against
T3 Code's own checksums, not against keeper's hash. T3 Code's makers describe other
ways, their desktop app too: <https://github.com/pingdotgg/t3code/blob/main/docs/user/install.md>.

The service listens on this computer only and has its home in `~/.t3`, where
keeper finds it. `t3 update` updates it and `t3 service uninstall` removes it.
There is no such server for Intel Macs, and keeper does not run on them either.

## Stones of your map in a conversation

An agent in T3 Code can show you **stones** of keeper's map as a card inside the
conversation: the notes and collections it talks about. T3 Code draws cards for
**Claude Code and Codex**; another agent's answer is the same facts as text.

**Switch it on.** The agent needs keeper's MCP server. Add it once, under the name
`keeper`; keeper never changes an agent's settings itself.

```sh
claude mcp add --scope user keeper -- keeper-cli mcp   # Claude Code
codex mcp add keeper -- keeper-cli mcp                 # Codex
```

keeper must run with its local socket on (Settings › Agents), and an agent sees only the
domains you listed there ([local-api.md](local-api.md)). An agent finds the server in its
next session. Then ask in words: *which of our notes matter for this?*

**What a card shows.** The agent names the stones, up to twelve; keeper writes
everything on the card itself, from this device: title, kind, path, date, what a
collection holds, and the first eight members when one collection is alone on the card.
*Not available* stands for every stone keeper does not show, whatever the reason. A card
is a record with its time on it: it stays in the conversation when the agent's session
is over, and it does not change when your notes do.

**What you can do on it.**

- **Pick** tells the agent which stones you mean. It gets their links with your next
  message, and nothing else; a pick sends no message and approves nothing. When you come
  back to a conversation the marks are gone, though T3 Code still holds the last pick; a
  new pick takes its place.
- **Open** brings keeper's window to that stone in the Atlas. It runs through the agent's
  session, so when that is over the card asks you to send a message first. keeper's window
  comes forward three times in a row at most, then once a second.

If you gave Claude Code a rule that denies or asks about `mcp__` tools, T3 Code applies it
to the card's *Open* as well.

**Agent panels from a conversation.** When an agent running in T3 Code draws a panel in keeper
through `keeper-cli mcp` (with "Let agents on this computer draw panels and show things in keeper"
switched on in Settings › Agents › Local socket), `T3CODE_THREAD_ID` lets keeper show
`"T3 says it is …"` above the panel (naming the conversation's title where this window has already
read it, and never treating it as confirmed). Saving that panel on your own drive records
`origin.t3_thread` in `*.panel.json` (never on a drive others read), and when that personal drive
has a graph containing the conversation's file node, links it in the panel page's `sources`;
`Ask about this…` on a saved state or saved panel starts a new T3 draft with its `keeper://` link
([local-api.md](local-api.md#who-can-reach-the-socket),
[D-125](decisions/D-125-a-panels-state-is-saved-as-a-file-and-restored-beside.md)).

## For maintainers: the card, end to end

```sh
scripts/atlas-card-e2e.sh --server /path/to/t3 --agent claude   # then --agent codex
```

It runs the real T3 Code server and its web client, the agent program as it is, the real
`keeper-cli mcp` and keeper with its window, in a sandbox without a network; only the
model and keeper's server are stand-ins. Run it when T3 Code's pin moves. A real model, a
Wayland desktop and a Mac are outside it.

## For maintainers: T3 Code inside keeper, live

```sh
bunx vite build
cd src-tauri && cargo build -p keeper --bin keeper --features tauri/custom-protocol
cargo build -p keeper-replica --example seed_drive && cd ..
scripts/companion-inside-live.sh --keeper src-tauri/target/debug/keeper \
  --seed src-tauri/target/debug/examples/seed_drive --server /path/to/t3 [--only ways,moved] [--wayland]
```

It runs keeper's own program and a T3 Code server of its own, each scenario with a home, a server and a screen that are
gone afterwards, and presses what a person presses. Without `--wayland` the screen is Xvfb's, where nothing is drawn with a
graphics card. **With `--wayland` it is sway without a screen, on this machine's card**: nothing of it is seen on the
desktop you sit at. `ways_twice` is the one at scale 2. On NixOS or with Nix:

```sh
nix-shell -p sway grim wl-clipboard imagemagick nodejs gcc pkg-config wayland libxkbcommon dbus bubblewrap gtk3 \
  gobject-introspection "python3.withPackages (p: [ p.pygobject3 ])" --run "scripts/companion-inside-live.sh … --wayland"
```

Run it with `--wayland` on a computer with a card **before merging anything that touches where the view stands, what
window it is in or how it is drawn**, and when WebKitGTK or T3 Code's pin moves. Once a view that went to another window was
black on a real card and well on Xvfb, and every other test was green. `heard_away` runs on X alone: on Wayland no program
takes a key of the whole desktop's.

## For maintainers: two machines linked to each other

```sh
src-tauri/crates/keeper-t3/probe/linked.sh --server /path/to/t3   # keeper's own code, some three minutes
bun src-tauri/crates/keeper-t3/probe/linked.ts --server /path/to/t3   # what T3 answers, as fixtures
```

Both run two throwaway servers in keeper-t3's sandbox. Run them when T3 Code's pin moves: `/mcp` may change in any release.

## For maintainers: moving the pin

```sh
scripts/pin-companion.sh <version>       # t3.json and t3-files.txt, checked against T3 Code's SHA256SUMS
scripts/test-linux-companion.sh          # two VMs: serves, other T3 Codes, crash, output, updates, modules
```

Commit both files together, after the test passed: it compares the version and
the protocol number of the pin with what the server itself answers. When the
protocol changed, change `orchestrationProtocolVersion` and keeper's client with it.

`scripts/check-companion-not-shipped.py <artefact>` fails when a tarball, a
bundle or a folder holds a file of T3 Code. `scripts/build-linux.sh`,
`scripts/release-macos.sh` and the release workflow run it on what they made, and
`bun run check` runs it on the repository. It compares contents with
`nix/companion/t3-files.txt`, so a renamed file is found, and so is a program that
Nix has rewritten or a Mac has signed again. An archive it cannot open is an error. What it cannot see is a
file inside keeper's own executables; the frontend they carry is checked before
it goes in. Never upload `companion` or `keeper-with-companion` to a public
binary cache.
