# The River: places, flags and the way back

The River is one map of every drive on this device. Folders are stones, files are rows on them, and what keeper *does* has
a place there too: a feature stands on a stone, and what a person uses most stands on the bank as a flag.

## For whoever uses it

**A stone owns what can be done there. A flag keeps a stone in reach. Back remembers where you were.** Three separate
things: pinning opens nothing, opening pins nothing, and Back works without a pin.

| Place | Lives on | On its flag | On its stone |
| --- | --- | --- | --- |
| Recordings | the drives' module `recordings`, whatever each calls it, or their recordings folder in a drive without one; when they are one stone | the running time, with pause and resume; else how many are saved | choose one of the stone's drives, start, pause, finish; a drive that can take none is listed with the reason; the recordings of every drive, also those whose files are only on the server |
| Calendar | the drives' module `calendar` | how many events are today | the days of every drive's calendars: a day, a week or a month, and the way from them; an event opens its page. Only where a drive has the module ([calendar.md](calendar.md)) |
| Inbox | the drives' module `inbox`, whatever each calls it | how many wait, or are to be reviewed | what is new, in progress and to review in every drive, newest first, each with its drive and the place it is meant for; `Work on it` moves one to progress, `File` puts it into its place, and `Undo` takes that back. Only where a drive has an `inbox` |
| Messages | a stone of its own | unread, or who needs an answer | chats and agent conversations; each opens where it is read |
| Companion | the drives' sessions folder, when they are one stone | who needs you, else how many work | the person's conversations with their coding agents: active, settled or archived; each opens in the companion window. Only while the companion is on (Settings › Companion) and connected |
| People | a stone of its own | how many people the drives' notes name | the people of one drive, found by name; one of them with their note, rooms, sessions and conversations. Only where a drive on this device holds a note of `type: person` |
| Settings | the home drive's `settings` folder | the map's light, changed in place | light, motion, the pinned places, every section of Settings |
| Notifications | a stone of its own | how many are new | what needs you or just happened, each leading to its cause |
| Sync | a stone of its own | up to date, working, conflicts, offline | each drive; a file in two versions leads to the file |
| Activity | a stone of its own | agents at work, a failed job | agents, jobs, and what this device and keeper use |
| Windows | a stone of its own | how many are open | keeper's windows; pressing one brings it forward |
| Searches | a stone of its own | (each kept search has its own flag) | kept searches, and the last ones asked |

- **What matters most comes first.** Folders and files are listed by their priority, 00 to 99, lower first, and then
  by title; what has none comes last. 00 to 33 is high, 67 to 99 low, and low folders wait behind Reveal. The Inspector
  shows the number and sets high, normal or low (20, 50, 80); a stone's Sort says what follows the priority. While
  nothing in a folder has a priority, a drive's things stand in that drive's own order, until you choose a sort.
- **One module is one stone.** Folders that say they are the same module (`keeper:module`) stand as one, whatever each
  drive calls them; so do folders of one name. The stone has the first drive's title and the lowest number.
- **A topic lists what carries its tag.** A folder with `keeper:tag` stands for that tag: beside what it contains, its
  stone lists every folder and file of its drive tagged so, or with a tag below it, once each. `product` lists what is
  tagged `product/benchmarks`, never what is tagged `products`, nor the folder the topic lies in. Nothing moves: a page
  stays in its folder, and its path leads there. The tag has one level or two (`product`, `product/benchmarks`); a
  folder whose `keeper:tag` is anything else is an ordinary one.
- **One topic is one stone, and its list stands by module.** The topics of one tag at one place in several drives are one
  stone, whatever each drive calls them, and each row is marked with its drive. The opened stone lists what the topic
  holds under the names of the modules it lies in (the nearest folder above it with `keeper:module`), in the order of
  their numbers; what lies in no module stands last, under `Elsewhere`. Sort says the order inside each group, and a
  filter of the stone itself is grouped the same way. No line joins a topic to a folder that only carries its tag: that
  folder is entered where it lies.
- **Leave out of the search…** in a stone's menu says how its folder is searched: in full, by its words or by its name.
  It deletes nothing; what it means is in [search.md](search.md#what-is-left-out).
- **What you make waits in the inbox.** In a drive with an `inbox`, a new note and files you add from the map go to
  `inbox/new`, tied to the place you made them on. The dialog says so, and `Put it there now` puts that one straight into
  its place; the next one waits again. Made on All drives, a drive's top or the inbox itself, it waits without a place. In
  a drive without an `inbox` everything goes where it always went, and a new folder always does. Files up to 2.9 MB are
  added from the map; larger ones in Files.
- **`File` gives an item its place.** One press on the inbox's stone moves its file into the folder it is meant for, the
  same file with its history, and the map follows. `Another place` asks for a folder by its name, as `File` does for an
  item without a place. Where the folder has a file of that name, keeper asks for another one and moves nothing. A filed
  document says what it is: its title, description, tags, properties and links come from its text, and a title or tag you
  gave it stays. In a folder that holds outside content itself, it stays marked as that and its text is not read.
- **`Undo` takes a filing back** into the list it came from, with the place it was meant for; what you saved in the file
  meanwhile stays. It is offered until keeper's window closes or the file is moved, renamed or deleted; after that you
  move it like any file. If keeper stopped between the file and the map, or a file was moved in or out of the inbox by
  hand, the stone says that the map has it somewhere else, and `Let the map follow` puts that right. A server out of
  reach is no such case: the change waits on this device and goes by itself.
- **An agent may read a note you began in keeper** while it waits there (D-59), and nothing you uploaded. Once another
  program or an upload changes that note, it counts as uploaded. Filing and its undo change nothing of that.
- **Pin** what stands in the river with the control at its head or `P`, a file from its menu. Five flags fit. A slot keeps
  its place when another empties; right click a flag to move it or take it down.
- **Back and Forward** are the arrows before the path, `Alt ←` and `Alt →`, `[` and `]`, or the mouse's own buttons. They
  bring back the filter, the row and the place in the list. Pausing, marking seen or changing the light is no step.
- `Alt 1` … `Alt 5` go to a flag, `Home` to All drives.
- **Marking a notice seen** is about you: what caused it stays until it is settled.
- **Keep a search** at the head of its answer. Its flag says how many of its results are new since you last looked.
- **An edge's name is a button.** It says what the relationship is, and offers questions about it that can be kept too.
- **A person** is a note with `type: person`; its `handles` say where they are met. A note may be wrong, so the address it
  leads to always stands beside the name. The same person's notes in two drives are two people. Nothing is sent from there,
  and Back leads from one person to the list.

Pins, kept searches and seen notices are private to this device and shared by every window of keeper on it
(`ui.journey_places`). A node's own window shows the flags of folders, files and kept searches; features have theirs in
keeper's main window. The web page has no flags; Back, Forward and relationships work there.

A recording can be paused on Linux. On a Mac it cannot be yet.

## For whoever adds a feature to it

A feature is **data**, never a component on the map. To add one:

1. Write `src/lib/places/<name>.tsx`: a component that renders nothing, reads the feature's own hooks and stores, and calls
   `publishPlace("<id>", vm)` in an effect, `null` when the feature is not on this device. Put the making of the `PlaceVm`
   in a pure function and test that over every state.
2. Add it to `PLACE_FEEDS` (`feeds.tsx`) and its id to `PLACE_ORDER` (`published.ts`). If it lives on nodes of its own, it
   is a module instead: see below.
3. If `bun run check:journey-chunks` then finds that opening the river loads too much, let the feed come later: wrap it in
   `laterFeed` (`later.tsx`) and name it in the check's `AFTER_MAP`. It is asked for once the map has drawn, and its place
   says "Loading" until it knows what it holds.

### A module: a feature that stands on a node

A node of the graph says which **module** it is in `keeper:module`, and what keeper has for that module stands on it: picked
by that id alone, whatever the folder is called. A module brings four things at most, each a fill of a slot in the shell
registry, called after the module:

| Slot | Fill | What it brings |
| --- | --- | --- |
| `node/view/v1` | `<module>.view` | what the module says on its stone, its flag and its strip; as data, like every feature |
| `node/create/v1` | `<module>.create` | its new action, and what that asks first; as data, which its view puts on the stone |
| `node/settings/v1` | `<module>.settings` | its settings |
| `node/open/v1` | `<module>.open` | how it opens a node; the only one that draws |

Views and new actions are mounted today: Recordings has both, the Calendar and the Inbox a view; the other two are declared, and nothing asks for
their fills yet. All four hand a fill the same `NodeSlotProps`: the `module`, the `space` it stands in, the nodes that hold its `settings`, and
in `at` its node in each drive that has one. To add a module:

1. Declare its fills in `keeper-app-api` (`contributions.rs`), then write the registry's snapshot with
   `KEEPER_WRITE_CATALOGUE=1 cargo nextest run --manifest-path src-tauri/Cargo.toml -p keeper-cli the_registry_snapshot_is_the_composition`.
2. Write its feed as in step 1 above. It is mounted once, for all drives, also while no drive has a node of it; put
   `stonesOf(at, folders)` (`module-nodes.ts`) into the `PlaceVm`'s `folders`, where `folders` are what the feature is found
   by in a drive that is not shaped by modules yet, or `[]`.
3. Bind it in `src/lib/contributions/nodes.tsx`, behind `laterFeed` as in step 3 above; one that is nothing without a node
   says so there (`({ at }) => at.length > 0`), or its place says "Loading" where no drive has it. It goes into no list
   of `feeds.tsx`, and nothing under `src/components/graph-journey/` is edited.
4. If it makes something new, write that as a second component that renders nothing and calls `giveCreate("<module>", …)`
   (`published.ts`) with the act, why it is off, and what it asks first. The view reads it from `createsStore` and puts it
   on its stone. Bind it behind `laterCreate` (`later.tsx`) and name its file in `AFTER_MAP`. `recordings-create.ts` is one.

keeper asks each drive's graph for the nodes when the map is opened, without holding it up, and again when that graph moves.
A graph with several nodes of one module gives the first in the map's order. A module no fill is called after is a plain list that keeps its
properties, and so is every module on the web page and in a node's own window, which mount no fill.

### What the map makes of it

The map draws it: flag, stone, strip on its folder, neighbours with named edges. `PlaceVm` is
`src/components/graph-journey/places/contract.ts`. Before writing one, answer five questions:

| Question | Where the answer goes |
| --- | --- |
| Which folder does it live in, if any? | `folders`: its flag leads there, and it says and does the same above the list |
| What is true now, in three words? | `reading`; `warn` only when the person has to do something |
| What may be done from the flag? | `reading.act`: safe and undoable. Whatever asks a question belongs on the stone |
| What is it really connected to? | `face.links` for its neighbours, `ties` for what stands in the river now. Never "it is pinned" |
| What does it say when it could not be read? | that, in words: never zero, never "up to date" |

Rules the tests hold: `src/lib/places` imports only types from the map (keeper's first chunk holds no module of it); a
feed measures only while `showingStore` has its id; nothing polls while the window is hidden; and no approval is given from
a place, only the way to where its content can be read.

A drive is named by `driveName` (`src/lib/places/drive-name.ts`), never by its own name: a person knows it by its domain, and
its own name is `main` in every domain of the owner's.

How it is built, and why: `epic-journey-places` in keeper-hq's planning tree (JP/AD-1 … JP/AD-11).
