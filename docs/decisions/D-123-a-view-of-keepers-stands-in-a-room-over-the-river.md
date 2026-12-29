---
id: D-123
title: "A view of keeper's stands in a room over the River, on its stone or in full screen"
date: "2026-12-26"
status: decided
story: "all-in-river epic-ground 2"
amends: []
---

# D-123: A view of keeper's stands in a room over the River, on its stone or in full screen

A view took the map's place, and the map was built again on the way back. The owner wants everything of keeper's on the River. Now the
River is the ground, and a view opens on its enlarged stone with the river, the top bar and the flags around it, or in full screen.

- **The view's id stays the primary view.** The shell draws the River and the view beside it. Whatever sets a view, a link, a shortcut, a
  notice, opens its room, and setting the River closes it. Refused: a layer inside the map with the River as the view. A dozen places ask
  which view is there and would have been told the wrong one.
- **The room is a sibling of the map in the page**, for a child's keys and presses would be heard by the map. It is a region, no dialog:
  that role silences the companion's keys and hides T3 Code's view.
- **One mount, two sizes,** as an open file has (D-115). The choice is kept for each view on this device, by its id. What a small map
  forces is never kept, and Escape out of full screen says nothing of what is preferred.
- **One rock, or several stones in one room.** `stoneRoom` takes what has to have room as a parameter. A conversation keeps its numbers (D-122). A view folds the bank
  away and needs at least 640 × 320 under the bar for one column (640 × 320 preferring 721 px for Settings, 648 × 320 for Files and Notes, widened dynamically for split panels or
  the Notes assistant dock) and 720–768 × 420 for two columns (Agents, Chats, Archive, Graph; Chats, Archive and Graph prefer 900 px
  where the map fits it and fall back to 768 px), on a map of 700 px at least. Views with distinct panes can also declare ordered
  multi-stone tiers (`RoomAsked.stones`, `multiStoneRoom`, `Room.faces`) inside the same single room and React mount: Notes stands on
  three stones (`rail`, `list`, `editor`) at 1368–1920+ px, drops to two stones (`list` carrying the 48 px folded rail strip, `editor`)
  at 1200 px without mutating the saved fold cookie, and falls back cleanly to a single stone or full screen when narrower, under 420 px
  of editor height (including under the Inspector), or while split panels (`840 px`) or the assistant dock (`1136 px`) are open — never
  remounting `PanelStrip` or the note editor. Living water channels between stones pass pointer events through to the River underneath,
  the room bar sits strictly over the primary/editor stone, decorative rocks reuse existing landscape cutouts (`aria-hidden` and `inert`)
  inside the lazy `FEATURE_STONE` chunk, and `roomAskWater` measures free water from the rightmost rock's right edge.
- **One way out.** The view is asked first (`beforeLeave`), then it is unmounted inside `leaveKeepingDrafts`, whoever asked for another
  view. `setView` waits for that answer only while a view has something to ask.
  A view that does not answer shuts nobody in: after 3 s the next press goes, with what can be kept kept, unless a question of the
  view's stands before the person.
- **A closed room is unmounted.** No view lives unseen, marks a chat read or takes a dropped file.
- **Full screen covers the map:** it stays mounted, hidden, `inert` and quiet. One constant says so (`UNDER_FULL_SCREEN`); to unmount it
  works too. Measured in WebKitGTK with software drawing, covered against unmounted: at rest 2.5 % of a core against 2.0; a letter 12.6 ms
  against 11.1 at 5 changes a second and 11.5 against 12.1 at 20; coming back 155 ms against 254. Memory and the real graphics card are
  not measured yet.
- **Alt 1 to 5 are the flags in a view too (AR/AD-9, E01-REQ-07).** On Linux, while `<Ground>` is mounted and the River is active
  (`riverGroundStore.mounted && riverState === "there"`), `riverFlagsOwnNumberChords()` yields `Alt+1..5` in `useViewShortcuts`,
  `useApprovalShortcut`, `useBridgesShortcut`, and `useRecordingShortcut`, and `river-view.tsx`'s capture listener owns `Alt+1..5`
  everywhere while `<Ground>` stands — on the map, inside rooms, on surrounding shell chrome (sidebar/banners), and on non-editing
  open files (stone and full screen, through `file.leave`), while blocking under dialogs, typing fields, map modals, or a covered
  shell. Non-room views (`Keeperbook`), narrowed `<768px` PhoneShell layouts, and `not-here`/`not-yet` River
  states unmount `<Ground>` and keep `Alt+1..5` live as view chords (since Story 4.3 the companion's own view stands over the ground, and
  the flags have those keys there too; macOS always keeps `⌘1..5` for views and `Alt+1..5` for flags;
  `Alt+7` for Companion and `⌘6`/`Alt+6` for Notes stay active everywhere). The command palette and cheat sheet withhold `Alt+1..5`
  shortcut badges only while River flags own them.
- **Every way in lands over the River (E01-REQ-08, E01-REQ-09, E01-REQ-10).** Raising keeper with the OS global summon hotkey leaves the
  window on the River or whichever room was open when `riverState === "there"` (retaining the legacy Inbox raise without a River). When
  this device's home hides a standing desktop room while the River is present and healthy, `leaveHiddenView` forcibly evicts it
  synchronously inside `leaveKeepingDrafts` back to `RIVER_VIEW` (bypassing async `holdViewDoor` so React never unmounts `<Ground>`)
  before falling back to `present[0]` (leaving phone stack roots and requests from non-hidden views untouched). Links
  (`keeper://view/<id>`, `keeper://d/...`), `window.show` (restoring the exact open room and underlying River snapshot on Back),
  notifications, tray note triggers, and start views all route through `primaryViewStore.setView(view, onCommit)` / `holdViewDoor` so
  view-target state mutates and `activeElement` blurs only after any async `beforeLeave` guard approves. Every view, the River, and
  Settings has a capability-gated Navigation action in the palette via module `ActionContribution`s (`open-river` from `keeper-graph`;
  `open-home`, `open-agents`, `open-sync`, `open-files`, `open-notes` [`⌘6`/`Alt+6`], `open-keeperbook`, `open-graph`, `open-settings`
  from `keeper-app-api`), filtered by `ACTION_VIEW` against hidden views and dispatched through `actions.ts`; on macOS the native menu
  bar filters hidden views (omitting `Open Home` for personal users) and refreshes from both `core.registry_changes()` and the live
  `HomeVm` stream (`hq_ipc::follow_home` in embedded mode, `relay::run("home")` in daemon mode) so `Open River`, organisation `Open Home`,
  and feature visibility changes (`keeper/features.toml` or personal Home toggles) stay live.
- **Ask stays beside the stone where free water fits.** When `roomAskWater` finds at least `OF_A_CONVERSATION.bank` (210 px) of free water
  between channels to the right of a room's rock (capped at 418 px), the folded Ask bar and unfolded conversation stand there
  (`data-room-ask`), clearing the room's drawn face by at least 6 px (`about` is `null` while a room stands so hidden map nodes never
  leak into it, and Escape inside the conversation folds only the conversation back to the Ask bar). When less than 210 px remains (e.g.
  narrow windows or wide 900 px rooms) or in full screen, the Ask bar and panel unmount without clearing the stored open preference
  (quieting any active dictation so returning never auto-restarts the microphone), `Alt+\` / `⌘\` is silenced, and **Options → Ask**
  leaves the room through its leave guard and unfolds the conversation on the map. When focus is inside a `FileWorkspace` with a docked
  aside (`[data-has-aside]`), `Alt+\` / `⌘\` yields to that file's aside while still folding the map conversation when focused outside it.
- **A room is one step of Back and Forward.** Opening or switching a room over the River records one visit (`{ at: "room", view, place? }`
  with static view title only for the in-memory arrow tooltip and list, `file: null`, and no underlying map file title or draft), keeping any
  open file and unsaved draft on the stone mounted untouched underneath. `Map → Files → Chats → Back → Back` returns to Files and then the
  Map as it stood (stone, scroll, filter, row, open file), and `Forward → Forward` returns to Files and Chats. `Back to river` and unused
  Escape on the stone still lead directly to the map (pushing the room onto Back); resizing between stone and full screen never alters
  visits; cancelling a room's `beforeLeave` guard changes neither visits nor view; unavailable rooms are skipped cleanly via `passOver`;
  `Alt+Left`/`Alt+Right` and mouse buttons 3/4 ask `room.within` first and execute strictly one step whether inside the room, on the river
  beside the stone, or in full screen; and on-disk kept history (`journey_history`) records zero room titles or user content.
- **Window place for D-118 lock.** `src/lib/room/place-of-window.ts` holds one small pure `WindowPlace` value of ids and numeric scroll
  positions alone (map focus id, stand ids, open file `{ domain, node }`, list scroll tops, `bankOffset`, active room view id and sanitized
  id-only `room.place(ids)`), kept strictly in memory (`windowPlaceStore`, never `localStorage`/`sessionStorage`, never logged), cleared on
  lock (`clearWindowPlace`), and checked on unlock (`planWindowPlaceRestore`, falling back to the map's start when a room or node is gone).
- **Without a River** (`river-state.ts`, E01-REQ-11, E01-REQ-12): the shell derives three explicit River states — `"there"` (present and
  healthy), `"not-yet"` (the shell registry has not answered, or has no River so far), and `"not-here"` (hidden by the home,
  capability-gated, failed, or there before and gone). Rust answers first from before the drives are bound, without a River, and the River
  joins a moment later on every computer, also on one without an account or a drive: that it is missing says nothing yet. A start that
  is on its way to the River shows `Opening the river map…` until it is there, and no Chats that would go again; after the menu's five seconds,
  or once there will be none, Chats. Whatever leads elsewhere meanwhile leads there. A view leaves the screen with the registry only if the
  registry had it: the conversation is in none, and stays through every reading. In
  `"not-yet"` and `"not-here"`, every view is drawn directly without `<Ground>`; the side menu then stands by itself (Story 4.3, below). When the map fails to load or throws in the main window, `JourneyErrorBoundary` offers **Settings**, **Logs** (Settings › Updates
  & about › Debug mode), **Update** (Settings › Updates & about), and — on desktop only — **Quit** (through `@tauri-apps/plugin-process`
  `exit(0)` and Rust's save checks) beside **Retry**; `FeedsBoundary` isolates failing feature feeds so neither the map nor a standing room
  goes down; and a scanned pairing QR (`keeper://agents/pair`) opens a standalone lazy modal (`HqPairOfferDialog`) at the app root over
  whatever screen is up, without switching `primaryView` to Settings.
- **Against the design's text:** below 780 px of height the design had the ordinary writing face, else full screen. The enlarged rock is as
  high there and wider, and one column needs no more, so there is one stone and not two. And as a map that has not come yet could not say
  where its stone is, the view waits 0.7 s for it and then has full screen until it does.
- **Settings on the ordinary stone and in a room over the River (all-in-river Epic 2, Story 2.1).** One authoritative surface table
  (`src/lib/settings-surface.ts`) partitions all 29 registered `SettingsSectionId`s between the ordinary Settings stone (11 short
  sections plus read-only version and update status in `Updates & about`) and the Settings room over the River (18 wide or sensitive
  sections; `settings` joins `ROOMS` at `width: 640, prefer: 721, height: 320`). On the Settings stone, live category rows replace the
  old `Open Settings` action; drilling into a category uses a dedicated lazy `PlaceFace.body` slot inside the ordinary `Stone` (never
  `PlaceFace.draw`, which stays reserved for D-122 conversations), preserving constant stone width (578 px at 1416×910), Pin (`P`),
  `Ask` beside, and visit history, while hiding top-level Light/Motion and pinned rows while drilled in. Rendered sections reuse the
  real `SETTINGS_SECTIONS` bindings wrapped in `.dark` + `.room-river` dark surface tokens for Light and Dark theme legibility; `Escape`
  inside typing fields blurs the field before returning to **All settings** (which restores exact category row focus and scroll offset).
  Multi-section room-only categories (`Sync & drives`) list `"Open …"` rows on the stone; single-section room-only categories
  (`Shortcuts`, `Advanced`) open the Settings room directly on that section and return focus to the category row on close. Inside the
  Settings room, `SettingsPane` adapts between `drill` (`< 768 px`) and `rail` (`>= 768 px`) in a single mounted `SettingsBody`, wires
  `room.within` only for in-room category drill-ins (so direct `revealSection` arrivals close on one `Escape`), and still opens directly
  without `<Ground>` whenever `riverState !== "there"` (Story 1.6 failure recovery untouched).
- **Whatever leads to a setting lands on it, and proposed texts open on their folder's stone (all-in-river Epic 2, Story 2.2: E02-REQ-05,
  E02-REQ-06).** One lightweight router (`src/lib/open-setting.ts`, free of static Settings UI and `signals.ts` imports) handles every notice,
  banner, menu item, dialog, and refusal link across keeper:
  - `openSetting(section, focusId?, onCommit?)` checks `viewIsThere("settings")` first (refusing with zero state mutation when hidden). On a
    healthy desktop River (`currentRiverState() === "there"` and not reduced-capability), the 11 `"stone"` sections open the own Settings
    stone (`own: true`, bypassing any organisation `settings/` folder) drilled straight into `categoryOf(section)` with `focusSection` and
    `focusId`, scrolling the section into view and landing focus on the named control, heading, or first focusable control once hydrated
    (`requestAnimationFrame`-guarded against `focusRiver` and StrictMode-safe). The 18 `"room"` sections — and every section when the River
    is absent, failed, hidden, or reduced-capability — open the Settings view via `goToView("settings", onCommit)`. Both refusal gates
    (`holdViewDoor` on dirty rooms and `file.leave` on dirty open files) run before mutating `settingsStoneStore`, `settingsUiStore`,
    `pendingConnectionStore`, or `askedTextsStore`.
  - `openProposedTexts({ folder, domain, server, link, title })` navigates directly to that folder's stone on the River and opens a lazy
    inline `FolderTextsStone` review panel (`src/components/settings/folder-texts-stone.tsx`, wrapped in `.dark .room-river
    .place-stone-surface` tokens, loaded via `JourneyShell.folderTexts` so `journey lazy JS` and the web extension carry zero Settings UI or
    Tauri IPC) without opening Settings. Waiting folders are matched strictly by `(server, domain, id)` so `All drives` never collides,
    coexist cleanly with `PlaceStrip`, close on **Back to folder**, **Escape**, or navigating off the folder, and immediately trigger
    `refreshTexts()` and a refresh of the folder shown on Approve, Refuse, or Undo. A drive's own folder is folded into the root, so its
    texts open there; the panel names its drive where the map holds several. When the River is unavailable, no folder link/domain is known,
    the map does not know the folder, or it found it on another server's drive of the same name, `openProposedTexts` falls back to
    Settings › Local socket (`askForTexts`) inside `goToView`'s `onCommit`. What comes late takes the focus from nobody who has begun to write.
- **The choices of Home stand on the Settings stone too (all-in-river Epic 2, Story 2.4: E02-REQ-08).** The channel, the features shown and
  the settings that could not be used are one component, `HomeChoices` (`src/components/home/home-choices.tsx`), drawn by `HomePane` and by
  the stone's body for the category `home` (`HOME_CHOICES` in `src/lib/settings-surface.ts`). That category is the stone's own and not the
  registry's: only a device in an organisation has it, so on any other the stone is as it was, and the Settings room keeps leaving these
  choices to Home. A setting that could not be used leads to its folder, or, where the map has none, to this category instead of the Home
  view. River is one of the features: hidden from here it closes the map under the person, so the stone says that and that Home shows it
  again. The map itself never imports the component; the stone's lazy body does, and Home.
- **A file named anywhere opens over a stone (all-in-river Epic 3, Story 3.1: E03-REQ-01, E03-REQ-02).** A row of a feature that names a
  file with a node (a conflict, what a connection found, an item of the inbox, a page of the calendar) has the target `file`: it opens over
  the stone of that feature, as its own press would. Whatever names an entry by drive, folder and id alone (a link, an agent's
  `window.show`, such a row whose node was not known) comes through `src/lib/open-entry.ts`. It takes the node from the listing of the
  folder (`graph_node_of_entry` answers on macOS alone) and asks the river for it with `open`: the map goes to the folder and the file
  opens over it, one step of Back above it; a folder is gone to. The lookup takes its time, so it moves nobody who took another step,
  asked for something else or left the view meanwhile (`stillHere`); an agent's show then waits with its sign, also for a person who
  begins to write before the file is there, and a newer show stops one that is still on its way. A file that is open already is left as
  it is, and one that is open in its place is asked whether it may go. So is the file an agent showed when the person goes back from it:
  before the view changes, where the question can be seen, and the way back stays until the file lets them go. **A file with no active node, or with
  one the map does not know yet (`onMissing`), opens as the entry it is** (step 2, `followEntry` in `river-view.tsx`): over its folder's
  stone, which the listing names (`collection`), or where the map has not that one either over the stone they stand on. Nothing that acts
  on a node is offered until the graph has made one; then the open file takes it as it stands ([D-115](D-115-an-open-file-has-one-frame-and-two-rooms.md)).
  Files has the entry as before without a healthy desktop River, for a folder without a node, for a drive that is not on the map, for whoever is in Files
  already, and for `Open in Files`. Files itself opens no second editor of a file that is open on the stone (`Room.leadToOpen`).
- **A conflict copy is a row, and goes by the map's one question (2026-12-28).** `lib/places/two-versions.ts` makes the rows of a file in
  two versions for the stone's list and for the drive's account alike. Whose a copy is, only its name tells: the id of its device at the
  server, which the directory of the person's devices turns into a name, or a device's name where the notes' editor set aside what lay there.
  What neither answers is `Another version`, never a guess. A copy often has no node, so `PlaceTarget` has `delete` with the drive's own file,
  and the map's dialog takes it (`FileToDelete`): it looks at the folder before it asks and again as it is answered, names what stays, and
  refuses the last version. The listing carries each file's `revision`, and `files.delete` is asked with the row's own entry and that
  revision (`expected_revision`): what an agent or the live editor writes has no time of its own and may be as long as what was there, and a
  node may stand for another file by now. A press on a version asks the folder first as well (`sure`). Versions are files: a folder of that
  name is none, nor is a file without the copy's ending. Two versions are compared by the comparison of D-95 (`TwoTexts`), between the newest
  contents of their entries, and only where this device has those (`behind`, `unsent`). A delete that was sent is remembered by its entry and
  revision until the listing has heard of it (`owed-deletes.ts`), also after its receipt, which may come before the row goes; without an
  answer the server's history says what became of it. `files.delete` with a revision says `offline` only where nothing left the device.
  A person reads the words of `organise::sentence` (`files-refusal.ts`), and both sides hold them against one file. Refused: settling a conflict in one press, which would
  choose for the person which words are lost; one press for several files; and a promise that the last version stays whoever deletes at the
  same moment, for the server knows of files and not of versions of one.
- **Drafts that wait open whole on a stone (all-in-river Epic 3, Story 3.2: E03-REQ-04).** The place `drafts` lists what programs on
  this computer drafted and what the person did not send, and opens one in the stone's lazy body: `DraftedCard` of Approvals for
  a program's, a card with the whole text for the person's own. **No approval is given from a place** still holds of a row, a
  flag, an edge and a notice, which hold no word of a draft; the body is where its content can be read. What a press does
  is one code with Approvals (`proposed-drafts.ts`, `own-drafts.ts`), and what is on its way is known to both, for the pane may
  stand in a room over the stone. Under a room the body draws nothing, so one draft never has two cards. `openDraft` leads there
  from the notice and the chat's line, by the rules of `openSetting`; `Open Approval Pane` goes on opening the view.
- **Sync and Recordings lack nothing on their stones (all-in-river Epic 3, Story 3.3: E03-REQ-05, E03-REQ-06, E03-REQ-07).** What their views
  do is drawn on the stone by the views' own components, as bodies (`PlaceFace.body`): a drive of Sync is `DomainSync`, over the one overview
  the feeds read, and `Find` is `RecordingsBrowser`, with its questions before a removal and before a transcript is replaced. The filters
  of recordings live in one store for the view and the stone, in memory alone and written nowhere. `Find` stands on every desktop whose index
  holds something, Linux too, though the Recordings view is macOS's: the index is filled there from the same folders.
  `New Recording` (`src/lib/open-recording.ts`) lands on the Recordings stone and starts exactly what it would have started in the
  view, by the choices of the moment it was pressed. It starts nothing where the person stays or does not arrive, and goes to the Recording view
  where that place does not stand, so none runs out of sight. A refusal is said once, where the person is by then, and stands on the stone
  until the next attempt, the end of the session it speaks of, or the person's leaving. Screens, apps and cameras are chosen in the
  Recording room alone.
- **New notes and the journal open over the map (all-in-river Epic 3, Story 3.4: E03-REQ-08).** `New Note`, `Today's Journal` and what the
  tray made or lists have one way in, `src/lib/open-note.ts`, by the rules of `openSetting`. A new note opens over the stone the person stands
  on; any other opens as its file does where the map has that, else as a new one. The map asks the room and the open file and only then runs the
  function that makes the note (`RequestRiverNodeOptions.bare`), so whoever stays has none made; the tray's is made in Rust before the window hears
  of it. What shows it is loaded before it is made, and one that nobody came to see is let go again. Only Rust knows which note the day's journal
  is, and makes it where it is not there: where a file of the vault's drive is open with something unsaved in it, it is looked up first, for that
  file may be it, and then nobody is asked to leave it. The price: whoever then stays with another such file has the day's page made. Later: a small
  command of Rust that only reads which note it is. The note is made by the code Notes uses (`makeNote`), but no panel holds it, or an empty one would stay in the vault. The frame draws
  the one note editor (`JourneyShell.notes`), which waits for no entry, no node and no network. **A note has one editor:** while the frame has
  it, its panel in Notes says so and leads there (`one-note-panel.tsx`, laid around the panel where it is bound), `openNoteForFile` leads
  there too, and one that is open in Notes while the person is there is not opened over the map. A note that is gone, as an empty new one is
  once it is closed, is told (`src/lib/notes/gone.ts`), and no step of Back or Forward leads to it. `Open Note`, `Search Notes`, `Switch Vault` and
  `mod 6` go on opening Notes. Without a healthy desktop River and where no vault is active, Notes has all of it as before.
- **Every place and room is in one list (all-in-river Epic 4, Story 4.1: E04-REQ-01).** `Places` beside the path opens it, loaded by the
  press (`places-list.tsx`, given by the shell). What is in it is the menu's own rule: `allPlaces` takes the answer of `presentViews`, puts
  a view and its stone in one row by one table (`STONE_OF`), and adds the places that are no view. Approvals and Bridges say what the
  menu says of them, everything else its stone's reading. A row leads to the stone where there is one, else to the view, and the
  palette's `Open …` do the same (`go-there.ts`). The menu's `River` alone has no row, for every such list stands in it. `Full screen`,
  the second act of a thing that has both, holds this once (`fullOnceStore`): what the person chose for that view is not touched. The map's
  own `FaceList` scrolls it, handed in by the map, with its fades, its rail and the line that says how many there are. The list covers the stone and never takes its place: unmounted, a draft open on it would
  be closed. Over a view it uses the room's `makeWay`, as the search does, from the press on and not only once the list is
  loaded: a view that came back between would take the keyboard. While it makes way a room owns no key and has no step inside itself: the inner step of a view may be the Cancel of a draft (New session).
  **While the list stands every key, press and gesture is the list's or nobody's.** The stone under it is `inert`, as the room and the open file
  are, and whatever of theirs listens on the window asks for that. The first Back and Escape are the list's, from anywhere. A native view on the stone gives way to
  the list by `data-over-view`. It is no visit, so Back never leads to it. While it is open
  it shows every place, so that every feed reads (`showAlso`). Options lists the places only where there is no such button.
- **One line says what needs the person (Story 4.1: E04-REQ-02).** `needOf` (`needs-the-person.ts`) picks the first of what there is (its
  order: Story 4.2 below) over what the feeds read; a short drop of a link is none, by the rule of the notices, a recording that failed has a
  notice, and a file in two versions is none either: it may lie there for weeks, and the owner took the line for something that broke that day
  (2026-12-28). The shell gives the element to
  the map's bar (`JourneyShell.Line`) and to a room's in full screen, both loaded once the map has drawn. Only the map's reads: it shows
  itself as `THE_LINE`, by which the recordings feed asks whether one runs and the sync signal goes on, also under full screen.
  `Stop` cannot be taken back, so it hears no press that was meant for what stood there before, by the same measure as a draft's `Send`
  (`lib/presses.ts`). The River's colours are for its art and hold under `.journey-view` alone: a room's bar and the list that stands for a
  failed map have keeper's own. The clock is not in the words, so it is never spoken. The bar's right column is as wide without the line as with it.
- **A letter is for what was pressed before it (2026-12-28).** A webview hands keys and presses on in two lines, and a press waits in its own
  until the page has answered the last move of the pointer: on a busy page the first letter after a press on the search came before it, and `p`
  pinned the open folder. So the map asks before it acts on one of its own letters (`onceSure`, `lib/typed-ahead.ts`): each waits for the
  press it may have overtaken, any other key gives it its turn first, and then it does what it means, with nothing pressed again. It waits
  until the page was free for a quarter of a second, and not by the clock (2026-12-28): a page that has just started is busy for whole
  seconds, and the press came up to five of them after the letter. A letter that came in time, less than 50 ms old, waits 50 ms of free
  time: of 22 fresh starts two lost their word by one, and nobody feels a shortcut that comes so much later. More than eight
  seconds in all none waits, for the press and for what that opens, and one whose time is long over is forgotten: the machine slept, or
  nobody looks at the page. So is one whose map is gone. An arrow, Enter, Escape, a key that is held and any chord that writes no character
  act at once; one that writes a character (such as Option with a digit on a Mac for a flag) waits as a letter. Left open: a
  press that comes later than that free time finds its letter gone to the map; and what is no letter, as Enter, may overtake a press too.
  From a press that leads to a field not there yet (`awaitField`) no key is the map's, but for a dialog's. The
  field gets the letters once the press has set its cursor. Refused: a listener for the whole window that stands before all others. It was
  built and took keys from a rendered HTML file, from dialogs and from Keeperbook. Refused too: giving the focus in the press's own event,
  which it has already, for the page had not heard of that press.
- **What makes way is gone at once.** The list is loaded once the map is idle and drawn before the feeds wake, and until it is there the stone
  says `Opening Places…`, and what stands in the river is out of reach from the press on. What hides by `visibility` lets nothing in it animate, or a control that animates all of itself stays behind.
- **One meaning for the search key (Story 4.1: E04-REQ-06).** `Alt K` / `⌘K` unfolds the River's search wherever keeper has the focus and
  a healthy River stands under it (`openRiverSearch`); else, and under a dialog, it opens the palette as before. Full screen, of a room or
  of a file, makes way too: `makesWay` uncovers the map and hides the room, in both sizes. Escape gives the focus back to the element
  that had it. The bar finds the rows of the list under `Places` and runs the palette's commands behind `>`, by the palette's own code
  (`JourneyCommandsShell.own`, so that the web page carries none of it). An answer to what is written over a view stands on the stone
  while the bar is unfolded, and the view is asked to go only by Enter, by the way down to the answer or by a press on it: before, a pause
  in the writing was enough, and its question came in the middle of a word. Refused: the same key for the palette over a room, for it had
  two meanings a step apart.
- **What only the menu held has a home (Story 4.2: E04-REQ-03, E04-REQ-02).** The menu mounted the dialogs its foot opened, so without it
  those ways would have led nowhere and said nothing. `AccountDialogs` stands beside the shell's other dialogs and is mounted once;
  `account-dialogs.ts` says which question stands and about which account, by its id. One question at a time: accounts that come and go change
  neither it nor whose it is, and it goes with its account. What can be done is data (`account-acts.ts`), which the menu's rows and
  the group `Accounts` of Options draw. **No act signs out, forgets or deletes: it asks, and a person answers.** No surface of an agent's reaches
  the acts, the questions or their commands (`a2ui-walls.test.ts`). The group is the shell's (`JourneyShell.accounts`), drawn
  among the map's items by the entry `part` of its menu. It is no part of what the app loads first: it is loaded once the map has drawn, or by
  the press, and the menu does not stand before it is here (`awaited`), so that nothing comes in under the pointer. One that did not load says so
  in its place, and the next menu asks again. Its rows are the accounts there were at the press, so that none takes another's place
  under the pointer. It hears no second press of two after a row came or went, asked by when that click was made (`presses.ts`), and a key that is held
  presses once.
  The filter of Chats stands at the head of the list, by the menu's own groups over the same stores; a filter by account has a chip like the
  others, for only the menu's row said it was on. The line learned the keeper account and Chats, in the words of the menu's foot; the map's bar has 212 px for them in a window of
  1440, so there it shows a word of each (`Need.short`) and is called by the sentence.
  **Incognito is never out of sight, and never said while it is off:** `besideNeed` puts it beside whatever else has the line. Its switch in
  Options and in Settings, the line and the palette have one source and one way to turn it (`stores/incognito.ts`): it changes once Rust says so
  and is read again after every change, for a settings file may go on deciding it. An account's own setting that could not be read is `not read`
  and none of its choices. Refused: showing it as on at the press, and going back by memory where it was refused, for that may never have been
  kept either (`keeping.ts`). **The line's order:** a recording, one that stands by itself, the sign-in the keeper account needs, a sync in trouble, Chats offline, the
  account blocked, its settings of yesterday, incognito. First what the person can mend, then what passes, last what stands for weeks and nobody
  at this computer can change. Drives and Chats offline together are one trouble and say the one word `Offline`. What the line has no room for
  still stands somewhere: the foot of the menu says all of it, Sync has its row and flag, and Messages says `Offline` in the place of its quiet
  reading. Refused: Chats offline before a sync in trouble, as something that goes by itself. A chat session the server ended reads as offline
  too, until keeper starts again. The menu is as it was.
- **The side menu is hidden until somebody asks for it (Story 4.3: E04-REQ-04, E04-REQ-07).** The owner asked for it on 2026-12-26. One pure rule,
  `sideMenuShows`, says whether it stands: by the choice of this device (a cookie read before the first drawing), and without one wherever
  nothing else leads out: no River, Keeperbook's own view, a view whose room failed. A River that is only on its way shows nothing for five
  seconds, so that no menu flashes at a start, and then the menu, so that nobody waits locked in. It was two at first: of 56 starts measured on a
  laptop in daily use 24 needed over a second after the window was connected, those after an installation 2.5 to 3 s, one 3.2 s. After two of
  the five the window says which keys show the menu, for they do at any moment. "There" is the map's bar and not the
  registry's word: a chunk that hangs has no `Places`. A map without a drive has no stone for the list, so the list stands on it as it does
  where the map failed. `Alt Shift B`, Options and Settings are one state, said once; where the menu stands anyway the chord says that. The
  menu goes with its element: what only its Companion entry did, following the companion, is the window's now, and the focus it had goes
  back to where it came from. The fold and its groups are another cookie and untouched. Told once on each device, until the
  menu comes back by any way. Its code goes with Story 4.4, on a word of the owner's own.
- **The conversation in the whole window stands over the same ground, without a rail (Story 4.3: E04-REQ-05).** The owner had chosen the rail on
  2026-12-25 and chose "bez paska" on 2026-12-28. Its own bar has `Places` and the line, by the elements of a room's bar (`BarEnd`). The map
  used to be unmounted under it; now it lies covered, so the list opens over it as over any room in full screen and something reads what the line
  says. It is not one of `ROOMS`: it has a bar of its own, no size to choose on a stone (that is D-122's), and it is no step of Back, for between
  stone and window only its rectangle changes. It keeps its element when the map comes, fails or is hidden: T3 Code's view is laid over a
  part of it, and somebody may be writing there. What stood open on the covered map keeps its boxes, and two slots would speak over each other; both
  hid the view for good, and are held by tests. What a mount of the map used to set back is set back by hand: which of the two the
  companion's flag leads to, the unfolded search, the links that stood open on the stone. A dialog left on the covered map asks before
  anything opens: `Places`, the search and the flags' keys lead out to it. It hears no key itself while nobody can see it, by the one helper
  every dialog there uses (`lib/dialog-keys.ts`). Refused: mounting the map only for the list (nothing would read for the line, and the list
  would come late), and a `Room` around the conversation (two bars). `Alt K` and `Alt 1` to `Alt 5` mean there what they mean in any view.
- **What a flag counts is there with its press (Story 4.5).** A place whose folder holds nothing said "13 new" over "Nothing here yet.". The
  rule is the stone's and not the flag's (`places/folder-rows.tsx`), so that it holds for a line of Activity, a link and a walk as well: the
  rows are those of the folder's drives (`within`), as the count is, and what is about no drive stays on the place's own stone, which a line
  says. Refused: leading the flag to that stone instead, for the folder would go on saying nothing to whoever walks there. Where Settings
  itself is led to changes that wait, it leads to the first open one (`asked-changes.ts`), its focus on the words and on no button.
  **What is on its way says so after 300 ms** (`coming.tsx`). **A click is for what the hand saw** (`came.ts`, asked in `file-press.ts`, which
  hears each click on the map first): what comes or changes its place on the map marks itself, and hears no click that was made before it had
  been in sight for 200 ms, nor the second of a double click whose first another thing heard. The second press on a file whose row moved away
  goes on opening that file. 200 ms, for nobody answers to what they see in less, so that nobody waits for it. Keys are never held back.
- **What programs propose is decided on a stone, in plain words (Story 4.5).** The place `changes` lists what waits, and opens one in the
  stone's lazy body, by the pattern of Drafts. **No approval is given from a place** holds here too: a row, the flag and the notice only
  lead. One table says each operation (`src/lib/changes/words.ts`); what it does not know is said as it was sent, and every operation is
  listed. Rust writes one of every kind to `catalogue/wire-operations.json`, and the table is tested against that, so that a kind that comes
  new fails until it has its words. **The kind of what a change touches comes from Rust** (`WireNameVm.kind`), not from `gated`: that says
  only that a change sent under `Apply as mine` was kept, and under `Ask me` new text for a rule came with no mark at all. Where the kind is not
  known, the card says so. So come the two things an edge joins, what is there now, and every member of a file's operation. What a card
  shows is read as of one moment and compared with the revisions the change relies on; where they differ it says that it changed since, and
  cannot be approved. That is a question only while it is open: a decided change is told as decided. Refused: asking the graph for the
  kinds from the window, for that answer is of another moment than the card. These fields go to keeper's window alone; the socket's
  ledger (`wire.proposals`) says what it said.
  **An answer counts only on a card that has stood still in sight for half a second** (`standing-still.ts`), in Settings as well, for on a
  loaded laptop a stone changed under the pointer. The card is measured and not the causes, so nothing that moves it can be forgotten, and what
  changes in it without moving it holds nobody up. A click is asked when it was made; a key that went down before the card stood is no answer.
  The second click of two is never one: a double click on `Changes` in the list of places closed the list with the first and approved a
  delete that lay under it with the second. So the half second does not run while something covers the card (a list, a dialog, an unfolded
  search, an open menu) or the window is hidden, and begins anew once that goes or a press that began behind it is released. **In sight is measured** (`in-sight.ts`): a key and a voice press what nobody sees. The half second runs only while the
  buttons are inside what the stone shows, and `Approve` counts only once every part above them has been there, line by line. Pressed sooner
  it brings the first part not yet seen and says so; so a key alone leads through a long card. `Reject` asks for no reading. The folded record
  does not count. One answer goes at a time, with the revision that stood there.
  **What came of an answer is kept by the change's key** (`proposed-changes.ts`), for a person goes on before it comes: the card says it in
  keeper's words and not in the protocol's, the list says it in the row, and the stone says it by the change's name to whoever stands at
  another. An answer nobody confirmed leaves the change in the list and its buttons off for thirty seconds; then both are back, with the
  sentence that it may still count. Notifications counts the same changes. A button that must not be pressed for a while keeps the focus. No surface of an agent's reaches any of it (`a2ui-walls.test.ts`).
  **What a program wrote cannot speak in keeper's voice** (`src/lib/changes/quoted.ts`, for the card, the rows and Settings): marks like
  keeper's own become others, and invisible signs, non-ASCII spaces, variation selectors off emoji and signs that turn the direction of writing
  are shown by their number. Two things whose quoted normalized titles match are told apart by the folder each lies in, else by the id.
  **Where rules count and whether something ends being private is Rust's word** (`WireNameVm.rules`, `WireOperationVm.endsPrivate`), checking
  all four graph privacy sources in SQLite (tags, title/description `#private`, `keeper:tag` and inline text); a mark in a file's own text is
  not known there, and the sentence leaves room for it. What is there now is read for open changes alone, within 512 KiB, after the 3 MiB
  list budget (of the 4 MiB line it travels in) has trimmed what does not fit; past the list budget an open change loses both its operations
  and its `hand_in`, cannot be approved and can be rejected. Within the 512 KiB budget, existing texts on a `Guidance` rule come first, and an
  existing rule whose present texts are missing cannot be approved. The want of room only ever takes an approval away. The reason a change waits
  is worked out again by the gate as the list is read (saying `private` only when confirmed), so the ledger stays as it was.
- **Status / owner:** the owner approved the pictures on 2026-12-26 and has not seen it in the app. Built for Sync, Home, Approvals,
  Bridges, Recording, Recordings, Chats, Archive, Agents, Files, Notes, Graph and Settings (all desktop views besides Keeperbook and
  Companion; Graph is offered only where its commands are linked, on macOS, and `keeper://view/graph` lands on the map elsewhere), with
  rooms in Back/Forward, Settings categories and short sections on the ordinary stone, unified `openSetting` and inline folder proposed-texts
  routing, and the pure `WindowPlace` contract ready for D-118. Open: D-118 device encryption stone component (Story 2.3),
  Keeperbook/Companion migrations, the room's bar with a view's own search.
