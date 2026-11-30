/**
 * The Files primary view — a browser over every synced folder (Story 43.8,
 * FR-153, AD-74, AD-65; the write path is Story 45.3, FR-175, FR-176, AD-89).
 *
 * Epic 42 gave keeper an archive of recordings and a note that knows where its
 * files are. Neither could answer the plainest question a person has about a
 * folder keeper syncs: *what is actually in it?* The recordings live there, the
 * notes vault lives there, and so does everything else the folder holds — and
 * nothing in the app would show it to you.
 *
 * **AD-75 said this pane never writes. AD-89 retired it, deliberately and by
 * the owner, and the reversal is recorded here because this is where the next
 * reader will come looking.** The old rule was right while Files was a window
 * onto the sync engine's world: keeper's promise about a synced folder is that
 * it never moves a file you did not ask it to move, and a browser with a delete
 * key in it is the shortest path to breaking that promise by accident. The
 * owner has now asked it to delete and create, and the honest answer was to
 * give the surface one write path rather than to leave it read-only and watch a
 * second one grow beside it. Three narrower promises replaced the one broad
 * one:
 *
 * 1. **Only inside a notes vault.** A file outside one is listed, viewed and
 *    opened, and the surface *says why* it cannot be changed rather than
 *    offering an action that will fail. The verdict is
 *    `entry.write.writable`/`entry.write.reason`, composed in Rust and carried
 *    on the listing so the control is absent-with-a-reason rather than
 *    present-and-failing.
 * 2. **One writer.** Everything goes through `notes_vault::write_vault_file` +
 *    `mark_dirty`, the path notes and Story 44.16's CSV editor already use, and
 *    every removal goes through `trash_note`, which the reconciler already
 *    understands.
 * 3. **Every destructive act is confirmed, and the confirmation names the
 *    file.** Its sentences are `sync_delete_plan`'s, composed in Rust from the
 *    same code the delete runs, so the dialog cannot promise something the
 *    command then refuses.
 *
 * What still does not exist is {@link FILES_UNBUILT_CONTROL_LABELS}, asserted
 * by name so a half-built Rename cannot arrive quietly. Reveal, copy path and
 * open-with are unchanged and still leave keeper entirely.
 *
 * **The frontend never composes a path** (AD-65). Every call carries a profile
 * id and a `subpath` that Rust itself produced; the join onto the folder root
 * happens once, in `keeper_paths::resolve`, which also refuses `..` lexically and
 * refuses a symlink out of the tree after canonicalisation. What arrives here
 * is a relative path to render and an absolute path that is only ever an
 * action's argument.
 *
 * **Lazy, because one of these folders is a pendrive with a hundred thousand
 * files on it.** Mounting lists the profiles and nothing else; a folder's
 * children are asked for the first time it is expanded, and never again unless
 * Refresh asks. Collapsing keeps what was loaded, so re-opening a branch is
 * free — within one mount.
 *
 * **Across mounts, only the expansion survives, and it survives on purpose
 * (Story 46.3).** This pane is unmounted whenever another primary view is up,
 * so everything below was thrown away every time somebody looked at Notes.
 * Which folders are open now lives in {@link "@/lib/stores/files-tree"} and
 * comes back; the listings and the failures do not, because a cached listing
 * restored from the last run is a claim about a disk keeper has not looked at.
 * The cost is one `sync_browse` per remembered folder when this pane mounts,
 * which is the honest price of the tree being where you left it.
 *
 * **An absent drive and an empty folder are different facts.** They look
 * identical to the filesystem — an unplugged volume simply has no directory
 * there — and telling someone their recordings folder is empty when their stick
 * is in a drawer is the fastest way to lose their trust in the surface. Rust
 * answers with a `state` and, for everything but `listed`, `entries: null`
 * rather than `[]`, so this pane has to unwrap before it can render "empty" and
 * meets the state on the way.
 *
 * The chrome is {@link SyncPane}'s and {@link RecordingsPane}'s — `<section>` /
 * `<header>` / `<ScrollArea>` — so the non-chat primary views read as one
 * family, and the whole surface is capability-gated on `sync` at the nav entry
 * and at the render chain: where no folder can be synced there is nothing to
 * browse, so the entry is absent rather than empty.
 */

import type { LucideIcon } from "lucide-react";
import {
  AudioLines,
  Bot,
  Check,
  ChevronDown,
  ChevronRight,
  Clapperboard,
  Copy,
  Download,
  Eraser,
  ExternalLink,
  Folder,
  FolderOpen,
  FolderSearch,
  ListChecks,
  NotebookPen,
  Paperclip,
  Pin,
  RefreshCw,
  Trash2,
} from "lucide-react";
import type {
  KeyboardEvent as ReactKeyboardEvent,
  MouseEvent as ReactMouseEvent,
  ReactNode,
  RefCallback,
} from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ReadOnlyRootsSection, useReadOnlyRoots } from "@/components/files/read-only-root";
import { planPriorityActions } from "@/components/layout/priority-actions";
import { useSurfaceColumn } from "@/components/layout/surface-column";
import { SyncStatusMark } from "@/components/layout/sync-status-mark";
import { ATTACH_TO_NOTE_LABEL, AttachToNoteDialog } from "@/components/notes/attach-to-note-dialog";
import {
  TRANSCRIBE_AGAIN_LABEL,
  TranscribeAgainDialog,
} from "@/components/transcription/transcribe-again";
import { TranscriptDialog } from "@/components/transcription/transcript-viewer";
import { TranscriptionJob } from "@/components/transcription/transcription-job";
import {
  TranscriptionProgressRing,
  transcriptionShortLine,
} from "@/components/transcription/transcription-progress";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { FullValueButton, useOverflowing } from "@/components/ui/overflow-value";
import { HoverHint, IconHint } from "@/components/ui/tooltip";
import { useWindowedRows } from "@/components/ui/window-list";
import { useLongPress } from "@/hooks/use-long-press";
import { SURFACE_COLUMNS } from "@/lib/column-widths";
import { countLabel, ITEMS } from "@/lib/count-label";
import { logFailure, sayFailure } from "@/lib/failure";
import { formatFileSize } from "@/lib/file-size";
import { formatDraftAge, formatReleaseIn, formatReleaseSpoken } from "@/lib/format-time";
import type {
  FilesDeletePlanVm,
  FilesEntryVm,
  FilesFolderRoleVm,
  FilesListingVm,
  FilesReleaseVm,
  IpcError,
  PanelTargetVm,
  SyncProfileVm,
} from "@/lib/ipc/client";
import {
  revealPath,
  syncBrowse,
  syncCreateEntry,
  syncDeleteEntries,
  syncDeletePlan,
  syncMaterializeEntry,
  syncOpenEntry,
  syncPinEntry,
  syncProfiles,
  syncReleaseEntry,
} from "@/lib/ipc/client";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { columnFoldStore } from "@/lib/stores/column-fold";
import {
  filesTreeStore,
  nodeKey,
  nodeKeyProfile,
  nodeKeySubpath,
  reachableNodeKeys,
  useFilesTree,
} from "@/lib/stores/files-tree";
import { useNotesVaultsStore } from "@/lib/stores/notes-vaults";
import { panelsStore } from "@/lib/stores/panels";
import {
  startTranscription,
  transcriptionRunning,
  useTranscriptionStore,
} from "@/lib/stores/transcription";
import { NO_TEXT_SUBSTITUTION } from "@/lib/text-entry";
import { cn } from "@/lib/utils";
import { resolveViewer, VIEWER_ICON } from "@/lib/viewers";

/**
 * The height a tree row is assumed to be until it has been mounted once: an
 * `h-6` control inside a `py-1` row.
 *
 * An assumption, not a fact. The tree interleaves prose rows — "this folder is
 * empty", and the sentence Rust composes for a drive that is not plugged in —
 * and those wrap to two and three lines in a narrow pane. The window measures
 * what a row really is on first mount; this is only where it starts.
 */
const FILES_ROW_ESTIMATE = 32;

/** The pane's display name.
 *
 * It reaches the screen through {@link SURFACE_COLUMNS}`["files-tree"].title`
 * and the shared fold chrome, which draws it once at the top of the column and
 * points the section's `aria-labelledby` at it — so the region's name and the
 * heading a reader hears are the same element rather than the same word twice.
 * Still exported: the surface's copy and its tests are written around it. */
export const FILES_PANE_TITLE = "Files";

/** The one honest sentence under the heading: what this shows, and what it can change. */
export const FILES_PANE_SUBTITLE =
  "Everything in the folders keeper syncs. Files in a notes vault can be created and deleted here.";

/**
 * The column the tree occupies (Story 48.1).
 *
 * `shrink-0` and a width from {@link useSurfaceColumn}, where it used to be
 * `flex-1`. `flex-1` was never a decision — it was two panes carrying the same
 * class — and it split the surface evenly between a folder list and the
 * document that list opens. The strip beside it is the flexible one now, which
 * is the arrangement Notes has had since Story 46.12.
 */
// `shrink-0` on purpose, for now: Story 55.1 made the Notes columns yield so
// the note panel stops being clipped, and deliberately did not touch this
// surface or Chat. They share the same `PanelStrip` and therefore the same
// symptom — a tree dragged wide starves the document beside it — but changing
// three surfaces on one bug's evidence is how a fix becomes a regression
// somewhere nobody was looking. Tracked in deferred work.
const FILES_COLUMN_CLASS =
  "flex min-w-0 shrink-0 flex-col border-border border-r bg-background last:border-r-0";

/** The accessible name of the tree (distinct from the pane's own name). */
export const FILES_TREE_LABEL = "Synced folders";

/** The header control that re-reads every folder already on screen. */
export const FILES_REFRESH_LABEL = "Refresh";

/**
 * The folded rail's way back to a selection (Story 48.1, second cut).
 *
 * "Selection" and not "Delete": what the strip hides is a selection, and the
 * two things you can do to one — delete it, attach it to a note — are the
 * header's, where the count that makes them safe to press is.
 */
export const FILES_SELECTION_LABEL = "Selection";

/**
 * How many rows are held, said the same way wherever it is said.
 *
 * Two surfaces spell this: the header's count badge, and the folded rail's way
 * back to the selection. They answer about different subsets on purpose — the
 * rail names every selected row, the badge names the ones keeper may delete —
 * so the number differs and the sentence must not. It was written out twice,
 * which is one place too many for a string a test asserts by name.
 *
 * The sentence and not a numeral, because this is the accessible name in both
 * places. The badge draws the figure; a reader who cannot see it is told what
 * the figure counts.
 */
export function filesSelectionSentence(count: number): string {
  return `${countLabel(count, ITEMS)} selected`;
}

/** What a folder with nothing in it says. The one place "empty" is the truth. */
export const FILES_EMPTY_FOLDER_SENTENCE = "This folder is empty.";

/** What a directory says while its listing is in flight. */
export const FILES_READING_SENTENCE = "Reading…";

/** What the pane says when no profile is configured at all — a different fact
 * from every profile being paused, which is why it is a different sentence. */
export const FILES_NO_PROFILES_SENTENCE =
  "No folders are set up yet. Add one in Sync and it appears here.";

/** What the pane says when every configured profile is paused. A paused folder
 * is not listed: keeper is not watching it, and browsing it would imply it is. */
export const FILES_ALL_PAUSED_SENTENCE = "Every folder is paused. Resume one in Sync to browse it.";

/** The row action labels. Each one reads a file or leaves keeper entirely. */
export const FILES_REVEAL_LABEL = "Reveal in Finder";
export const FILES_COPY_PATH_LABEL = "Copy path";
export const FILES_COPIED_LABEL = "Copied";

/**
 * The three things "open" can mean here, worded so a reader can tell which is
 * which (Story 46.13, FR-215, UX-DR77).
 *
 * Three verbs already existed and only one of them had a name. A single click
 * replaced what the active panel was showing, a double click opened a second
 * panel beside it, and the row's own button handed the file to the operating
 * system — and that last one, the only one with a label, was called `Open`,
 * which is the word all three of them deserve. A reader who has never seen this
 * pane cannot discover two of the three, and cannot tell what the third does
 * without pressing it.
 *
 * So the menu names all three, and the button that leaves keeper says the same
 * thing the menu item says. Naming them is most of this fix; the menu is how a
 * name becomes reachable.
 *
 * "Panel" rather than "tab" — the owner's report said tab, and the product has
 * never had one. What is beside the tree is a panel, the store is `panels`, and
 * a menu that invented a second word for it would be teaching the reader a
 * vocabulary the rest of keeper does not use.
 */
export const FILES_OPEN_HERE_LABEL = "Open in this panel";
export const FILES_OPEN_BESIDE_LABEL = "Open in a new panel";
export const FILES_OPEN_LABEL = "Open in the default app";

/** The write controls, and the two sentences the surface uses around them
 * (Story 45.3). Every other word in the confirmation is Rust's. */
export const FILES_DELETE_LABEL = "Delete";
export const FILES_NEW_FILE_LABEL = "New file";
export const FILES_NEW_FILE_NAME_LABEL = "New file name";
export const FILES_CREATE_LABEL = "Create";
export const FILES_CANCEL_LABEL = "Cancel";

/**
 * The three state verbs (Story 56.9, FR-343): what a row does about the content
 * behind it, as against what it does with the file it names.
 *
 * One word each. `Release` and `Pin` are the epic's own vocabulary — the CLI
 * spells them `keeper-syncd release` and `pin`. The first was `Materialize`,
 * the CLI's word, until Story 69.1 (AD-219): the owner went looking for "a
 * button to fetch locally" and did not recognise the verb he was offered, and a
 * word a person has to be taught is not a label. `Fetch` is what he said; the
 * IPC name (`sync_materialize_entry`), the CLI verb and `sync_mark`'s
 * "materializing" stay as they are, because those are keeper's names for the
 * mechanism and this is the person's name for the act. `Release` and not
 * `Dehydrate`, for the same reason in the other direction.
 */
export const FILES_FETCH_LABEL = "Fetch";
export const FILES_RELEASE_LABEL = "Release";
export const FILES_PIN_LABEL = "Pin";

/**
 * What a folder row says about the content beneath it that is not here (Story
 * 69.1, AD-219, FR-498): `3 not fetched · 1.2 GB`.
 *
 * The count and the size are both Rust's — `FilesEntryVm.virtualChildren` is
 * the whole subtree's count off the index inventory, and `virtualSize.label` is
 * `format_file_size`'s rendering of their pointers' sizes — so this composes
 * two finished facts and divides nothing. A folder with nothing away says
 * nothing at all rather than `0 not fetched`: the absence is the ordinary case
 * and a zero on every folder would be noise the eye learns to skip past,
 * exactly where the one that matters would then hide.
 */
export function filesNotFetchedSentence(count: number, sizeLabel: string | null): string {
  const heads = `${count} not fetched`;
  return sizeLabel === null ? heads : `${heads} · ${sizeLabel}`;
}

/** The line on screen while a folder-level Fetch is asking for each file. */
export function filesFetchingSentence(index: number, total: number, name: string): string {
  return `Fetching ${index} of ${total}: ${name}`;
}

/** Test id for the folder row's not-fetched cell. */
export const FILES_NOT_FETCHED_SLOT = "files-not-fetched";

/** Test id for the folder-level Fetch progress line. */
export const FILES_FETCHING_TESTID = "files-fetching";

/**
 * How long the person can ask Fetch to keep one path's content for (story
 * 56.17, FR-341).
 *
 * **Four fixed choices and not a picker.** The owner asked for the choice to be
 * at the click — he went looking for "download for a set time" on the row and
 * found nothing — and a date picker, a modal or a free-text field all put the
 * answer a surface away from the question. Four is also all the row can honestly
 * report back: {@link FILES_ROW_RELEASE_PX} is a `w-16` cell — six characters at
 * this text size — drawing `formatReleaseIn`'s coarse ladder, so `1 hr` /
 * `8 hr` / `23 hr` is the whole vocabulary a chosen deadline has for saying
 * itself, and offering minutes or weeks would let a person name a duration this
 * pane cannot read back to them.
 *
 * **Why these four.** A folder's own `releaseTtlMs` is 24 h by default, so the
 * list brackets it on both sides: two below it for "I need this for the
 * afternoon, not for tomorrow", one AT it, and one that switches the folder's
 * clock off for this path entirely. The middle two are the two shapes of a
 * working day.
 *
 * `Indefinitely` carries `0`, and the zero rather than an omission is the whole
 * of its meaning. Rust reads an ABSENT duration as "this caller said nothing
 * about retention, so leave whatever instruction this path already carries" —
 * which is what the promoted control below sends, and what the copy planner and
 * every pre-56.17 caller mean — and reads an explicit `0` as "indefinitely",
 * which WITHDRAWS a standing deadline. Both then leave the path on the folder's
 * own window, so on the ordinary row the two are indistinguishable; they differ
 * on exactly the row this choice exists for, a path whose content was asked for
 * "for two hours" and has not landed yet. See `KeepFor` in
 * `keeper-sync/src/lfs/hydrate.rs`.
 *
 * Exported so {@link FilesPane}'s tests name the choices rather than re-typing
 * the numbers: a suite holding its own copy of `28_800_000` would go on passing
 * after this list changed.
 */
export const FILES_FETCH_DURATIONS: readonly {
  readonly id: string;
  readonly label: string;
  /** Milliseconds, or `0` for indefinitely. Never `undefined`: the omission is
   *  the promoted control's answer and means something else. */
  readonly keepForMs: number;
}[] = [
  { id: "1h", label: "1 hour", keepForMs: 3_600_000 },
  { id: "8h", label: "8 hours", keepForMs: 28_800_000 },
  { id: "24h", label: "24 hours", keepForMs: 86_400_000 },
  { id: "indefinite", label: "Indefinitely", keepForMs: 0 },
];

/**
 * Rust's words for a row whose Release request is CERTAIN to be refused (story
 * 56.14).
 *
 * Before this the row offered Release whenever `entry.sync.status` was
 * `materialized` and on nothing else, while the SAME row was already holding
 * Rust's word for why the request could not succeed. Pressing it on a pinned row
 * or in a folder whose mode releases nothing produced a guaranteed red
 * `role="alert"` from a control the pane had every fact needed to withhold —
 * which is the worst version of this: the person is told no by a button that
 * knew.
 *
 * **Why words and not a boolean on the wire.** `FilesReleaseVm` carries
 * `releasesAfterMs`, `hold` and `detail`; a `releasable` discriminant is the
 * structurally right shape and cannot be added on this host, because the struct
 * literal is composed in the `keeper` shell crate, which does not build here. So
 * the gate reads the one field that already exists to be read by a row.
 *
 * **Why `hold` and not `detail`.** `detail` is a SENTENCE. Branching on prose
 * means a rewording in Rust silently re-enables a button that can only fail, and
 * nothing anywhere would go red. `hold` is a one-or-two-word token that exists
 * precisely so a surface can act on it, and story 56.14 split `Indefinite` out
 * of the shared "Kept" so the token is now decisive:
 *
 * - `"Pinned"` — `Engine::release_resolved` reads `db::is_pinned` twice and
 *   refuses. Withheld.
 * - `"Kept"` — `ModeKeeps` or `LfsOff`: the folder's mode releases nothing, and
 *   `release_mode_gate` refuses before anything else runs. Withheld.
 * - `"Manual"` — `Indefinite`, i.e. `releaseTtlMs = 0`. `release_resolved` has no
 *   TTL gate anywhere in its chain, so this row RELEASES ON REQUEST and the
 *   button is the only mechanism it has. Offered.
 * - `"Not sent"` — `Unconfirmed`. No `synced_at_ms` gate either, so it releases
 *   on request. Offered.
 * - `"Held"` — this machine cannot see whether the file is open, so
 *   `release_resolved` refuses `OpenUnknown` on every request here (Epic 70,
 *   AD-235). Withheld; the row's sentence names the platform and says a
 *   keeper on Linux can release it.
 * - `null` — on a clock (`Due`). Offered.
 *
 * Pin is NOT gated by this. It is idempotent in Rust and sends only `true`, so
 * pressing it on an already-pinned row is pressing it once; withholding it would
 * remove the one control that says "not this one" from the rows most likely to
 * want it.
 *
 * A row with NO release standing at all is offered Release: an absent
 * `FilesReleaseVm` is the pane knowing nothing, and withholding a verb on the
 * strength of a missing fact hides a working control, where the refusal is the
 * honest failure in that direction. So the test is on the word, not on the
 * presence of the object.
 */
export const FILES_RELEASE_REFUSED_HOLDS: readonly string[] = ["Pinned", "Kept", "Held"];

/** How the header counts what Delete would act on. A count, because the
 * confirmation is where the files are named. */
export const FILES_SELECTED_TESTID = "files-selection-count";

/** Test id for the delete confirmation's body, so a test reads Rust's
 * sentences rather than re-deriving them. */
export const FILES_CONFIRM_TESTID = "files-delete-confirm";

/** Test id for the sentence a refused write leaves on screen. */
export const FILES_WRITE_ERROR_TESTID = "files-write-error";

/**
 * The write controls this surface does NOT have, named so a test can assert
 * their absence rather than a reviewer having to notice their arrival.
 *
 * **This list used to include Delete, and that was AD-75.** AD-89 retired the
 * rule and Story 45.3 built the two controls the owner asked for; what is left
 * here is the work nobody has done yet, and the assertion is worth keeping for
 * the reason the AD-75 one was: a control that arrives before its command does
 * is a control that fails on click. `Save` left the list when Story 45.6 built
 * it. The next person to add "just a rename" to this pane will fail a test that
 * says so.
 */
export const FILES_UNBUILT_CONTROL_LABELS = [
  "Rename",
  "Move",
  "New folder",
  "Duplicate",
  "Paste",
  "Cut",
  "Upload",
] as const;

/** Test id for one tree row, suffixed with the row's node key. */
export const FILES_ROW_TESTID = "files-row";

/**
 * Test id for the count beside an open folder's name (Story 44.11). A slot, so
 * a test asserts the number rather than re-deriving the sentence.
 */
export const FILES_COUNT_SLOT = "files-entry-count";

/** Test id for the sentence a non-`listed` state produces — the absent drive,
 * the folder that moved, the volume that is not the expected one. Distinct from
 * the empty-folder sentence on purpose: that distinction is the story. */
export const FILES_STATE_DETAIL_TESTID = "files-state-detail";

/** Test id for a row's size cell (Story 45.5). A slot, so a test reads the
 * rendered figure rather than re-deriving the sentence around it. */
export const FILES_SIZE_SLOT = "files-entry-size";

/** Test id for a row's modification-time cell (Story 56.7, FR-340). A slot for
 * the reason the size beside it is one: a test reads the rendered figure, and
 * "this row has no modification time" stays distinguishable from "some other
 * row shows that one". */
export const FILES_MTIME_SLOT = "files-entry-mtime";

/** Test id for a row's release cell (Story 56.9, FR-343). A slot for the reason
 * the date beside it is one: a test reads what this row says about its own
 * content, and "this row is on no release clock" stays distinguishable from
 * "some other row's countdown". */
export const FILES_RELEASE_SLOT = "files-entry-release";

/**
 * How often the pane re-reads its own clock, in ms (Story 56.9, FR-343).
 *
 * The ONE interval this pane owns, and one second because that is the smallest
 * rung `formatReleaseIn`'s ladder has: the last minute before a deadline is
 * counted in seconds, so a slower tick would leave a figure visibly stale, and a
 * faster one would redraw a string that cannot have changed.
 *
 * Exported so a test can COUNT the timers by period rather than by reading the
 * source — see the pane's tick effect for why one interval for the whole tree is
 * a correctness rule and not a tidiness one.
 */
export const FILES_TICK_MS = 1000;

/**
 * Whether a row's release standing is a clock a tick would still move (Story
 * 56.9, FR-343).
 *
 * The pane's interval and the row's cell ask this ONE function, because they are
 * asking the same question and had drifted apart while asking it separately. The
 * effect tested `releasesAfterMs > now` and the cell tested the FORMATTED string,
 * so a deadline beyond `MAX_DATE_MS` — which `formatReleaseIn` refuses, drawing
 * nothing at all — armed a 1 s interval for the life of the pane and re-rendered
 * the whole tree once a second to paint nothing with it. A row carrying both a
 * `hold` and a deadline (the wire says exactly one, but nothing here enforced it)
 * armed one over a word that cannot change.
 *
 * So: no word to show instead, a deadline this pane will actually render, and
 * time still left on it. `due` is renderable and is not counting — the figure has
 * reached its last value and no tick moves it again, which is also what clears
 * the interval when the last deadline passes.
 */
function releaseIsCounting(release: FilesReleaseVm | null, nowMs: number): boolean {
  if (release === null || release.hold !== null) {
    return false;
  }
  const at = release.releasesAfterMs ?? Number.NaN;
  return at > nowMs && formatReleaseIn(at, nowMs) !== "";
}

/**
 * How far ahead of this machine's clock a modification time may sit and still be
 * rendered (Story 56.7).
 *
 * `formatDraftAge` clamps anything less than a minute old — including anything
 * in the FUTURE, deliberately, so a file written a few seconds ahead of the
 * clock reads "just now" instead of "in 5 min". That clamp is right for the skew
 * it was written for and wrong for the dates `browse::mtime_ms` faithfully
 * carries: an SMB or NTFS share, an archive unpacked with forward stamps, or a
 * machine whose clock is a week out all reach this cell as a real timestamp, and
 * "just now" about a file dated next year is the one output this cell's own rule
 * forbids. So the window is exactly the clamp's — a date inside it is
 * indistinguishable from a fresh write and reads honestly — and anything past it
 * renders as nothing, for the reason a pre-1970 date does. The number is
 * restated here rather than imported because `format-time` does not export it;
 * the two only have to agree about which side of a minute a date falls on.
 */
const FILES_MTIME_FUTURE_GRACE_MS = 60_000;

/** Test id for the words behind a configured folder's glyph (Story 45.5). The
 * glyph is the visible form of the same fact; this is the speakable one. */
export const FILES_ROLE_SLOT = "files-entry-role";

/**
 * What the size column means, stated where a person can read it (Story 45.5,
 * FR-178).
 *
 * The base is a visible choice — a 1 048 576-byte file reads "1.0 MB" here and
 * would read "1.0 MiB" under the other convention — so the pane says which one
 * it made rather than leaving the reader to work it out by comparing against
 * Finder. It is on the column, not on every row, because it is one fact about
 * the surface and not a fact about any file.
 */
export const FILES_SIZE_BASE_NOTE = "Sizes are decimal: 1 kB is 1000 bytes, the same as Finder.";

/**
 * The glyph for each of the viewer registry's icon names (Story 45.5, FR-178).
 *
 * **This replaced a `Record<FilesEntryVm["kind"], LucideIcon>` that lived here
 * from 43.8 until 45.5.** That map was keyed on the five-value attachment
 * vocabulary, so every text file, source file, CSV, JSON and PDF in a synced
 * folder drew the same blank page — the pane could already tell a video from an
 * image and could not tell a spreadsheet from an executable.
 *
 * **The table itself moved to `@/lib/viewers` in FR-254**, when the session
 * tree became the second surface drawing file rows: a glyph is a property of
 * the format, so it belongs with the registry that answers every other question
 * about the format, and importing it from a pane would have pulled this file's
 * dialogs and stores into a tree that wanted one icon. Re-exported here so the
 * 45.5-era call sites and their tests keep their import.
 */
export { VIEWER_ICON } from "@/lib/viewers";

/**
 * The glyph for a folder keeper itself put somewhere (Story 45.5, FR-178).
 *
 * An overlay on top of the folder glyph rather than a row in the registry,
 * because a role is not a format: {@link VIEWER_ICON} answers "what is this
 * kind of thing", which is the same answer on every machine, and this answers
 * "what did THIS INSTALLATION configure this folder as". Rust decides it from
 * the profile's `notes.subfolder` and `recordings.subfolder`; nothing here
 * looks at a name, so a vault called `Second Brain` is marked and an ordinary
 * folder called `10-notes` is not.
 *
 * A role beats the open/closed chevron pairing on purpose: which folder is the
 * vault is worth more at a glance than whether it happens to be expanded, and
 * the chevron beside it already says that.
 */
const FOLDER_ROLE_ICON: Record<FilesFolderRoleVm, LucideIcon> = {
  notesVault: NotebookPen,
  recordings: Clapperboard,
  tasks: ListChecks,
  voices: AudioLines,
  agents: Bot,
};

/** What a role-carrying folder's icon means, for the row's title. Two folders
 * in a list of forty look identical without it. */
const FOLDER_ROLE_TITLE: Record<FilesFolderRoleVm, string> = {
  notesVault: "Your notes vault",
  recordings: "Where recordings are saved",
  tasks: "Where task ledgers are written",
  voices: "Where voices and the dictionary are kept",
  agents: "Where this drive's agents live",
};

/** One `treeitem`: a profile root, or one entry inside one. */
interface TreeNodeRow {
  kind: "node";
  /** {@link nodeKey} of this node's own directory-or-file. */
  key: string;
  profileId: string;
  /** Profile-relative; `""` for a profile root. Rust produced it, and it is
   * what goes straight back as the next call's subpath (AD-65). */
  subpath: string;
  name: string;
  /** 1-based, and the only thing carrying depth: the DOM is flat. */
  level: number;
  isFolder: boolean;
  open: boolean;
  /** The node whose expansion revealed this one; `null` for a profile root.
   * Left-arrow climbs it, and Right-arrow uses it to check that the row below
   * really is this folder's child. */
  parentKey: string | null;
  /** `null` for a profile root, which is a folder with no dirent behind it and
   * therefore no reveal / copy / open actions of its own. */
  entry: FilesEntryVm | null;
  /**
   * How many entries this folder's listing holds, already worded — or `null`
   * for anything that is not an open folder with a listing in hand (Story
   * 44.11).
   *
   * Only an OPEN folder carries one. A listing survives a collapse in
   * `listings`, so a closed folder could show the number it had when it was
   * last read — a count of rows nobody can see, taken at a time nobody can
   * name. A count belongs beside the rows it counts.
   */
  count: string | null;
}

/** One line of prose between rows: "Reading…", the empty-folder sentence, the
 * absent-drive sentence, the truncation notice. Deliberately not a `treeitem` —
 * there is nothing to select or expand, and making it focusable would put dead
 * stops in the arrow path. */
interface TreeNoteRow {
  kind: "note";
  key: string;
  level: number;
  text: string;
  /** The listing state that produced it, or `null` when no listing did (a
   * failure, or a read still in flight). */
  state: string | null;
  /** An ordinary fact rather than an explanation — the empty folder. It carries
   * no state-detail test id, because "empty" is the one answer that is not a
   * reason the folder could not be read. */
  plain?: boolean;
}

/**
 * The inline "name your new file" row (Story 45.3, FR-176).
 *
 * A row rather than a modal, and rather than a `window.prompt`: it sits inside
 * the folder it will write into, so what the name means is visible while it is
 * being typed. Deliberately not a `treeitem` for the same reason a note row is
 * not — there is nothing to select or expand — and it holds the only text input
 * this pane has.
 */
interface TreeCreateRow {
  kind: "create";
  key: string;
  level: number;
  profileId: string;
  /** The directory the file lands in, profile-relative. Rust joins the name
   * onto it (AD-65). */
  subpath: string;
}

type TreeRow = TreeNodeRow | TreeNoteRow | TreeCreateRow;

/** Structural guard for the IpcError envelope surfaced on a rejection. */
function isIpcError(value: unknown): value is IpcError {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const v = value as Record<string, unknown>;
  return typeof v.code === "string" && typeof v.message === "string";
}

/**
 * How many entries one folder holds, worded — or `null` where there is nothing
 * honest to say (Story 44.11, FR-166).
 *
 * **The count is of the listing, and it says when the listing is a floor.**
 * `keeper_sync::browse` stops at `LISTING_CAP` entries and reports that it did
 * (`truncated`), a bit that has been on the wire since Story 43.8 and that
 * nothing has ever read. It is exactly the fact this count needs: below the cap
 * the number is the folder, at the cap it is a floor, and `1,000+ items` says
 * so in the number rather than leaving the reader to find the sentence
 * underneath.
 *
 * Counting past the cap was considered and rejected. The reader would have to
 * keep `stat`ing dirents to apply the same exclusion rule to each one, which on
 * the fifty-thousand-entry folder that motivated the cap is fifty thousand
 * syscalls to turn `1,000+` into `48,213` — a worse answer to the same
 * question, since "more than a thousand, open it in Finder" is already what the
 * reader can act on.
 *
 * `null` for every state that is not a listing: an absent drive, a foreign
 * volume, a folder that moved, a read in flight. None of those knows a number,
 * and `0 items` would be a claim about a folder keeper could not open.
 */
function entryCount(listing: FilesListingVm | undefined): string | null {
  if (listing?.entries == null) {
    return null;
  }
  return countLabel(listing.entries.length, ITEMS, { atLeast: listing.truncated });
}

/** What the affordance opens, for its accessible name. Every row's is the
 * same verb; the file's own name is what distinguishes them. */
export const FILES_NAME_LABEL = "file name";

/**
 * How wide one row action's control is, in px.
 *
 * A `size="icon-sm"` ghost `Button`: a 32px square, which is DESIGN.md's
 * load-bearing control height and is what `buttonVariants` draws. Declared
 * rather than measured, and the difference from `PriorityActions` — which
 * refuses a declared table of widths — is the difference between a WORD and a
 * SQUARE. A word's width is a guess about a font, a locale and a text-size
 * setting, and it is wrong on the first machine that disagrees. A square's side
 * is a class.
 */
const FILES_ROW_ACTION_PX = 32;

/** The row's own `gap-1`, in px. The arithmetic below and the layout above read
 *  the same number, so they cannot come to disagree. */
const FILES_ROW_GAP_PX = 4;

/** What one level of nesting costs, in px — the row's `paddingInlineStart`. */
const FILES_ROW_INDENT_PX = 16;

/**
 * How far into the tree indenting starts.
 *
 * The first nesting level is free, so a folder sits at the same inset as the
 * synced folder that contains it. That level never told anybody anything: a
 * drive has one root and everything is under it, so indenting its children said
 * "these are inside the thing above" about the only place they could be — and
 * charged every name in the tree 16px to say it. Depth from there down is real
 * and is still drawn.
 *
 * The tree is also a narrow column holding paths, so 16px of name is not a
 * rounding error: it is two or three characters on every row at every depth.
 */
const FILES_ROW_FREE_LEVELS = 2;

/** The inset a row at this depth is drawn at. */
export function filesRowIndent(level: number): number {
  return Math.max(0, level - FILES_ROW_FREE_LEVELS) * FILES_ROW_INDENT_PX + FILES_ROW_PAD_PX;
}

/** The row's `px-2`, in px. Spent twice: once as the base of the indent, once
 *  at the trailing edge. */
const FILES_ROW_PAD_PX = 8;

/**
 * Pixels the row spends before the name: the chevron column (14) the files hold
 * open so their names line up with the folders', the file-type glyph (16), the
 * two 4px gaps between them and the name group's own `px-1`.
 */
const FILES_ROW_GLYPHS_PX = 46;

/**
 * Pixels the row spends after the name and before the actions: the size or count
 * cell at the width a five-character figure takes in the mono face, plus the
 * sync mark and their gaps.
 *
 * The modification-time cell is deliberately NOT in here — see
 * {@link FILES_ROW_MTIME_PX} for the cell that yields instead of being reserved.
 */
const FILES_ROW_META_PX = 64;

/**
 * Pixels the modification-time cell costs the row, its own gap included: the
 * `w-16` the cell is drawn at, plus the row's `gap-1` before it.
 *
 * Declared apart from {@link FILES_ROW_META_PX} because this is one of the two
 * meta cells that YIELD. Folding either into that reserve would charge every row
 * at every width, and two pinned guarantees forbid that: the name never gives up
 * {@link FILES_NAME_FLOOR_PX}, and a 320px row shows two verbs — Story 56.7's
 * headline win, where the slack is 82px against 72px of verbs, so any usable
 * cell added to the reserve is paid for with a verb.
 *
 * **Both guarantees still hold now that a second yielding cell sits beside this
 * one, and they hold as a rung in {@link filesRowCellPlan} rather than as a
 * hope.** That cell is charged BEFORE the verbs, so left unconditional it would
 * have taken the 320px row's second verb and then its first — 68px of a 82px
 * budget. It is therefore refused unless the budget covers the cell AND a verb,
 * which at 320px it does not: that row draws its two verbs and speaks both
 * cells, exactly as it did before Story 56.9.
 *
 * So the row spends in a stated order, and {@link filesRowCellPlan} is where
 * that order is written down: the name's floor first, then the release cell,
 * then the verbs that are already one click away, then this date. The date is
 * last because it is the row's lowest-priority cell and because it is the one
 * that has always yielded; where the row cannot pay for it, the date is still
 * SPOKEN and merely unpainted.
 */
const FILES_ROW_MTIME_PX = FILES_ROW_GAP_PX + 64;

/**
 * Pixels the release cell costs the row, its own gap included — the same `w-16`
 * and the same `gap-1` as {@link FILES_ROW_MTIME_PX}, because the two cells are
 * drawn to the same measure and read down the tree against each other.
 *
 * The other yielding cell, and the one charged FIRST of the two. Which of them
 * comes before the verbs, why, and what the row is never allowed to give up for
 * this one is {@link filesRowCellPlan}'s doc, because that is the function that
 * spends it.
 */
const FILES_ROW_RELEASE_PX = FILES_ROW_GAP_PX + 64;

/**
 * The verb count the date is charged against however few verbs a row has: an
 * ordinary file's Open, Reveal and Copy path (Story 56.9, FR-343).
 *
 * A FLOOR, and it is what keeps the date from going ragged down the column. The
 * date's gate asks THIS row's verb count now, and a folder has two verbs where
 * the file beside it has three — so asked literally, a folder would start
 * drawing its date 36px of column before its siblings could, and every width in
 * between would show a folder with a date and its files without one. That is
 * precisely the defect the uniform-maximum rule existed to prevent, and the
 * folder gained neither a cell nor a verb to pay for it.
 *
 * Floored here, every row that owes no more than an ordinary file — a folder, a
 * plain file, a `materializing` row — is charged exactly what it was charged
 * before this story, threshold for threshold. Only a row that GAINED verbs pays
 * more, which is what "the raggedness is paid for by the row that gained a cell"
 * has to mean in order to be true.
 */
const FILES_ROW_BASE_ACTIONS = 3;

/**
 * Pixels the name is never asked to give up, whatever else wants the row.
 *
 * About fourteen characters at `text-sm`, which is the point below which a file
 * name stops identifying a file — `2026-08-12-not…` still says something,
 * `2026-…` does not. This is what the owner's report was actually about: at 360px
 * the always-mounted `Open` / `Reveal in Finder` / `Copy path` text buttons, the
 * size cell and the sync mark took about 250 of them, so the name was squeezed to
 * roughly 30px on EVERY file row — which is also why every file row grew an
 * Expand trigger and folder rows, having neither a size cell nor an Open button,
 * did not. Folders looked fine because folders were never squeezed.
 */
export const FILES_NAME_FLOOR_PX = 112;

export interface FilesRowBudgetInput {
  /** The tree's own width in px, measured — see `FilesPane`'s viewport effect. */
  readonly column: number;
  /** The row's `aria-level`, 1 for a profile root. */
  readonly level: number;
}

/**
 * Pixels a row may spend on its action controls, which is everything the row has
 * left once the name has been given its floor.
 *
 * The shape `paneHeaderActionsBudget` has, for the same reason: the surface knows
 * what the pixels before the group have been spent on, and
 * {@link planPriorityActions} — the same policy the note header spends, not a
 * second one — decides how many controls that buys.
 *
 * **The reserves are declared and that is safe here, where a declared item width
 * would not be.** Being a few pixels wrong about the size cell costs the name a
 * few pixels; being wrong about a control's width pushes a control off the edge,
 * which is the defect `PriorityActions` was written to end. Nothing is lost
 * either way: every verb is in the row's context menu at every width, so this
 * arithmetic decides which of them are ALSO one click away and never whether
 * they are reachable.
 *
 * Zero, never negative: a row too narrow for any control still has a name, a
 * size and a menu, which is the 220px shape.
 */
export function filesRowActionsBudget({ column, level }: FilesRowBudgetInput): number {
  if (!Number.isFinite(column) || !Number.isFinite(level)) {
    return 0;
  }
  const indent = filesRowIndent(level);
  return Math.max(
    0,
    column -
      indent -
      FILES_ROW_PAD_PX -
      FILES_ROW_GLYPHS_PX -
      FILES_ROW_META_PX -
      FILES_NAME_FLOOR_PX,
  );
}

export interface FilesRowCellInput extends FilesRowBudgetInput {
  /** How many verbs THIS row has. */
  readonly actions: number;
  /** Whether this row has a release standing to show at all. */
  readonly release: boolean;
  /** Whether this row has a modification time to show at all. */
  readonly modified: boolean;
}

export interface FilesRowCellPlan {
  /** Whether the release cell is PAINTED. It is spoken either way. */
  readonly release: boolean;
  /** Whether the date is PAINTED. It is spoken either way. */
  readonly modified: boolean;
  /** Pixels left for the verb cluster, never negative. */
  readonly actions: number;
}

/**
 * How one row spends what {@link filesRowActionsBudget} left it (Story 56.9,
 * FR-343): which of its two yielding cells are PAINTED, and what the verb
 * cluster has left afterwards.
 *
 * One function rather than three, because the three answers are one decision:
 * every pixel the release cell takes is a pixel the verbs do not have, and every
 * pixel the verbs take is one the date does not. Asked separately they were
 * asked against the same budget twice and could not stay consistent.
 *
 * The stated order — the same shape {@link FILES_ROW_MTIME_PX} has always
 * described, extended by one cell — is:
 *
 * 1. **The name's floor**, already subtracted inside `filesRowActionsBudget` and
 *    untouched here. Nothing below can reach it.
 * 2. **The release cell**, and only where the row can still promote a verb
 *    beside it.
 * 3. **The verbs**, whatever is left after that.
 * 4. **The date**, and only out of slack no verb wants.
 *
 * **Why the release cell is charged before the verbs, unlike the date.**
 * `filesRowShowsModified`'s rule — a cell is drawn only where the row can still
 * promote every verb it has — cannot be applied to this one. At 360px, the
 * column's shipped default, the budget is 122px and a materialized row's five
 * verbs cost 180px on their own, so that rule would make the countdown
 * unpaintable at the width most people have: the story's headline fact would
 * never once appear on screen. A verb this cell displaces is still one click
 * away in the row's menu at EVERY width — which is what the whole budget is
 * licensed by — while a countdown nobody can see is the feature unbuilt.
 *
 * **But a row never gives up its LAST promoted verb for this cell.** Charged
 * ahead of the verbs and asked only whether the budget covers ITSELF, the cell
 * took 68px of a 320px row's 82 and left 14 — so that row promoted nothing at
 * all, and Story 56.7's two-verb guarantee (see {@link FILES_ROW_MTIME_PX}) was
 * broken by the story that quotes it. It was also non-monotonic in width:
 * widening the column from 305px to 306px TOOK a verb away. So the cell asks for
 * itself and a verb — 104px — and below that it is refused outright and spoken
 * instead. At 320px the row keeps its two verbs; at the 360px default the cell is
 * drawn and one verb is promoted, which is the story's shape. The name's floor is
 * never touched by any of this: it comes off inside `filesRowActionsBudget`
 * before a cell is charged at all.
 *
 * **Why the date asks THIS row's verb count, floored at an ordinary file's
 * three.** The old rule asked against a global maximum, and its doc argued for
 * exactly that: "a date that appears on a folder and vanishes on the file beside
 * it is a column that moves as the eye goes down it." Half of that argument
 * cannot be kept and half of it must be: the verb count now depends on the row's
 * sync state, so the maximum is five, and five verbs' worth of reserve unpaints
 * the date at every shipped width — including the 480px row Story 56.7 pinned —
 * on rows that gained no verb at all. But asked LITERALLY it recreated the very
 * defect the old doc named, in the other direction: a folder has two verbs, so it
 * would draw its date from 378px while the files beside it waited until 414px.
 * Hence {@link FILES_ROW_BASE_ACTIONS}: a folder and a plain file share the
 * threshold they have always had, and only a row that GAINED verbs pays for
 * them. Every figure either cell declines to draw is still SPOKEN — same
 * element, same id, same place in the row's `aria-describedby`.
 */
export function filesRowCellPlan(input: FilesRowCellInput): FilesRowCellPlan {
  const budget = filesRowActionsBudget(input);
  const release =
    input.release && budget >= FILES_ROW_RELEASE_PX + FILES_ROW_ACTION_PX + FILES_ROW_GAP_PX;
  const afterRelease = budget - (release ? FILES_ROW_RELEASE_PX : 0);
  const modified =
    input.modified &&
    afterRelease >=
      FILES_ROW_MTIME_PX +
        Math.max(input.actions, FILES_ROW_BASE_ACTIONS) * (FILES_ROW_ACTION_PX + FILES_ROW_GAP_PX);
  return {
    release,
    modified,
    actions: Math.max(0, afterRelease - (modified ? FILES_ROW_MTIME_PX : 0)),
  };
}

/** One of a row's verbs, as the row's own cluster and its menu both need it. */
interface FilesRowAction {
  /** Stable identity, so a promoted control keeps its place as labels change. */
  readonly id: string;
  readonly disabled?: boolean;
  /** The accessible name, the tooltip, and the words in the menu item. */
  readonly label: string;
  /** The glyph the promoted control draws. */
  readonly icon: LucideIcon;
  /** A job this verb started is still running: its fraction (0..1, or null
   *  while the shell has no estimate yet), drawn as a ring round the promoted
   *  control. Absent when nothing is running. */
  readonly ring?: number | null;
  /** What the control and the menu item both do. One handler, so they cannot
   *  drift — the rule `PriorityAction` states and this borrows.
   *
   *  **This stays the verb's DEFAULT when {@link options} are present** (story
   *  56.17). The hover cluster is icons — Story 48.9 took the words off it — and
   *  an icon has no room for four of them, so a promoted control goes on firing
   *  exactly this and means exactly what it has always meant. The submenu is an
   *  addition to the menu, never a replacement for the verb. */
  readonly onSelect: () => void;
  /** The narrower answers this verb will accept, spelled as a submenu by the
   *  row's context menu (story 56.17).
   *
   *  Absent on every verb but Materialize, and a verb without them renders in
   *  BOTH surfaces exactly as it did before this field existed — which is why no
   *  existing row changes. Where they are present the menu draws
   *  {@link label} as a `ContextMenuSubTrigger` and each option as an item under
   *  it; the cluster ignores them entirely and keeps {@link onSelect}. */
  readonly options?: readonly FilesRowActionOption[];
}

/**
 * One narrower answer to a verb the row already has (story 56.17).
 *
 * Deliberately not a `FilesRowAction`: an option has no glyph, because it is
 * never promoted onto the row — the cluster shows a PREFIX of the verbs and
 * nothing else, so an option that could be promoted would be a fifth control
 * competing with the four the row already fights for pixels over.
 */
interface FilesRowActionOption {
  /** Stable identity, for the menu item's key and for the tests that name it. */
  readonly id: string;
  /** The words in the menu item, and its accessible name. */
  readonly label: string;
  /** What choosing it does — the verb's own request, narrowed. Its own handler
   *  rather than a value the menu interprets, so every option goes through
   *  `runRowVerb` and inherits 56.14's per-burst serialization and the pane's
   *  one alert sink. */
  readonly onSelect: () => void;
}

/**
 * A row's name, plus the way to read it when the tree is narrower than the name
 * is (Story 44.12, FR-168, AD-83).
 *
 * The name fits the tree, truncates when it cannot, and then — and only then —
 * grows a trigger that opens the whole thing. A deeply nested path in a shallow
 * pane is the ordinary case here, and until now the tail of such a name was
 * simply unreadable. The hint adds a pointer preview; the full-value route stays.
 *
 * A render prop, because the two halves cannot live in one element. The
 * truncating span belongs INSIDE a folder's toggle button — clicking a folder's
 * name is how you open it — while the trigger must be outside it: a button
 * inside a button is not HTML, and its click would toggle the folder on the way
 * past.
 */
function RowName({
  name,
  tabIndex,
  children,
}: {
  name: string;
  /** The row's roving tab index, so only the focused row's affordance is a stop. */
  tabIndex: number;
  children: (ref: (element: HTMLElement | null) => void) => ReactNode;
}) {
  const { ref, overflowing } = useOverflowing();
  return (
    <>
      <HoverHint label={name}>{children(ref)}</HoverHint>
      {overflowing && <FullValueButton name={FILES_NAME_LABEL} value={name} tabIndex={tabIndex} />}
    </>
  );
}

/**
 * The panel target a row names, or `null` for every row that is not a file this
 * pane can open (Story 45.1, AD-90).
 *
 * A profile root has no entry, and a folder's own gesture is expand/collapse — a
 * folder is not a panel target, so opening one must not replace what the panel
 * beside the tree is showing. This is also the predicate for whether a row gets
 * a context menu at all: the menu's three items are the three ways to open a
 * file, and a menu holding none of them would be an empty menu offered on a
 * right-click, which is worse than the native one it suppressed.
 *
 * Narrowed to the `file` variant rather than the whole union: the menu's third
 * item hands the row's own subpath to the operating system, and a caller that
 * had to re-narrow a union it just built would be one `default:` away from
 * handing `syncOpenEntry` a note id.
 */
function rowTarget(node: TreeNodeRow): Extract<PanelTargetVm, { kind: "file" }> | null {
  if (node.isFolder || node.entry === null) {
    return null;
  }
  return {
    kind: "file",
    profileId: node.profileId,
    relativePath: node.entry.relativePath,
  };
}

export function FilesPane() {
  // The read-only roots of fenced drives (story 118.4): beside the folders
  // keeper syncs, never inside their tree, and with no write control.
  const readOnlyRoots = useReadOnlyRoots();
  // A platform with no user-visible file manager gets no Reveal affordance —
  // the row shows its path as inert text instead, the idiom `SyncFolderPath` and
  // the recordings row already use. A control that fails on activation is worse
  // than no control.
  const canReveal = useCapabilitiesStore((s) => s.capabilities.revealInFileManager);
  const canTranscribe = useCapabilitiesStore((s) => s.capabilities.transcription);
  const transcriptionJobs = useTranscriptionStore((s) => s.jobs);
  const [transcriptPath, setTranscriptPath] = useState<string | null>(null);
  const [transcriptionPath, setTranscriptionPath] = useState<string | null>(null);
  /** The row "Transcribe again" is asking about, and what its job re-reads when done. */
  const [replacing, setReplacing] = useState<{ path: string; reread: () => void } | null>(null);
  // The tree's own surface column is set up further down, once the selection and
  // the refresh it puts on its folded rail exist (Story 48.1).

  const [profiles, setProfiles] = useState<SyncProfileVm[] | null>(null);
  // Which folders are open outlives this component (Story 46.3): the shell
  // unmounts the pane on every surface switch, so a `useState` here was a set
  // the user rebuilt by hand each time they came back.
  const expanded = useFilesTree((s) => s.expanded);
  // The listings and the failures below stay component state, deliberately.
  // They cache what a directory held, and a cache restored from the last run
  // would be describing a disk keeper has not read since.
  const [listings, setListings] = useState<ReadonlyMap<string, FilesListingVm>>(() => new Map());
  // No `loading` set: a node with no listing yet IS the in-flight state, and
  // the tree already says "Reading…" for it. A second flag tracking the same
  // fact is a second thing to get out of step with the first.
  const [failures, setFailures] = useState<ReadonlyMap<string, string>>(() => new Map());
  const [copied, setCopied] = useState<string | null>(null);
  // The roving tabindex's memory. Only a hint: the row it names may have been
  // collapsed away or dropped by a refresh, in which case `activeKey` below
  // falls back to the first row rather than leaving the tree with no tab stop.
  const [rememberedKey, setRememberedKey] = useState<string | null>(null);
  // Keyboard navigation has to MOVE focus, not merely mark a row active, so the
  // rendered elements are held by key. A ref rather than state: writing one
  // during render must not schedule another.
  const rowRefs = useRef(new Map<string, HTMLDivElement>());
  // One instance for every row in the tree (Story 46.13). The hook tracks a
  // single press at a time and captures the pressed element per press, which is
  // what its own doc says it is for — a hook per row would be one timer per row
  // in a virtualised list.
  const longPress = useLongPress();
  // ONE reading of the clock for the whole pane (Story 56.7, Story 56.9), and
  // one clock for both of the facts that need it: a row's modification time and
  // its release countdown. Per-row `Date.now()` would let two cells in one paint
  // be relative to different instants, which is the defect a shared read exists
  // to prevent — and now that the pane ticks, it would also let two rows drift
  // apart between ticks.
  //
  // **One read per PAINT, which is what the rule has always said, and NOT one
  // read per mount.** Holding the instant in state and advancing it only from the
  // interval froze this clock for the whole session on every tree that had
  // nothing to count — which is the ordinary Files tree, holding no materialized
  // content, as the tick effect below says in as many words. Story 56.7's date
  // then aged from an instant that could be hours old, and the future-mtime guard
  // it is read against turned a file written after the pane opened into a row
  // with no date at all and no place in its own `aria-describedby`. A fresh read
  // per paint satisfies the one-read rule exactly and makes the frozen case
  // unreachable.
  //
  // So the TICK's only job is to cause a paint. `tickedMs` is the instant the
  // last one fired; nothing renders it, and `counting` below is the one thing
  // that reads it — a state value so that the interval can re-render the tree,
  // and the instant rather than a counter so that what it re-asks is a question
  // about the clock.
  const nowMs = Date.now();
  const [tickedMs, setTickedMs] = useState(nowMs);

  /**
   * The selection model the rest of the pane reads (Story 45.3, FR-175).
   *
   * Node keys, not paths: a path is only unique within a profile, and the tree
   * shows several profiles at once. Delete acts on this set and the
   * confirmation counts it, which is the whole reason it exists rather than
   * being a per-row Delete button — a per-row button cannot answer "and the
   * other four".
   *
   * **One profile at a time.** Every write command is scoped to one profile
   * id, so a selection spanning two folders is a selection half of which no
   * command can act on. Selecting into a different profile REPLACES rather
   * than extends, which is a rule a person can see happen; silently dropping
   * the other half at delete time is not.
   */
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => new Set());
  // Where a Shift-range starts. Null once the anchor row is gone.
  const [anchorKey, setAnchorKey] = useState<string | null>(null);
  // Rust's own delete plan, plus what the delete will need afterwards. `null`
  // is the dialog closed; there is no separate `open` boolean, because two
  // facts about one dialog is how a dialog ends up open with nothing in it.
  const [pending, setPending] = useState<{
    profileId: string;
    /** Node keys of the folders to re-read once the delete lands. */
    parents: string[];
    plan: FilesDeletePlanVm;
  } | null>(null);
  // The sentence a refused or failed write left behind. Rust's words.
  const [writeError, setWriteError] = useState<string | null>(null);
  // Which folder is being created in, by node key, and what has been typed.
  const [creatingIn, setCreatingIn] = useState<string | null>(null);
  const [createName, setCreateName] = useState("");
  // Whether Story 45.13's chooser is open. A boolean rather than a captured
  // selection, so `sources` is derived live from `selection` on every render
  // rather than frozen at open time.
  //
  // **That matters for exactly one case, and it is not the obvious one.** The
  // chooser is a modal: Radix marks everything outside it `aria-hidden`, so
  // while it is open the tree is inert and the selection cannot be changed by
  // clicking — a test that tries finds no `treeitem` at all. What CAN change it
  // underneath is a background listing refresh, which drops a vanished row out
  // of `selection` (it filters on `entry !== null`) and therefore out of
  // `sources`. A snapshot taken at open time would still be offering that row.
  //
  // Verified by reading rather than by a test, because the modal makes the
  // click path unreachable and the refresh path is not drivable with the dialog
  // mounted. The write-time plan is authoritative regardless, so the worst this
  // can cost is an offer that Rust then refuses with a sentence.
  const [attaching, setAttaching] = useState(false);
  // Which vault a note would be attached to. The Files pane browses every
  // synced folder, but a note lives in the open vault and nowhere else.
  const activeVaultId = useNotesVaultsStore((s) => s.activeVaultId);

  /**
   * Whether `profiles` is a list Rust answered with, rather than the empty list
   * this pane renders when the call failed.
   *
   * The two are indistinguishable in `profiles` itself, and Story 46.3 needs
   * them apart: a profile that is absent from an answer has been deleted, and
   * its remembered folders should go with it — but a profile absent because the
   * sync engine could not be reached has not been deleted at all, and dropping
   * someone's expansion over a call that failed would be a worse defect than
   * the one the restore exists to fix. Empty-because-broken forgets nothing.
   *
   * State, set in the same update as `setProfiles`, and never a ref. The restore
   * below runs as a passive effect, which can run after a later answer has
   * landed: a ref read there would pair the failed first call's empty list with
   * a Refresh's `true`, and forget every remembered folder as "deleted". As
   * state, each restore effect sees the `answered` of its own render.
   */
  const [answered, setAnswered] = useState(false);
  useEffect(() => {
    let live = true;
    syncProfiles()
      .then((list) => {
        if (live) {
          setAnswered(true);
          setProfiles(list);
        }
      })
      .catch((raw: unknown) => {
        logFailure("files.profiles")(raw);
        // The profile list failing is the whole surface failing; an empty list
        // is the honest rendering, and the Sync pane is where that failure is
        // diagnosed. This pane does not grow a second sync-health readout.
        // Unless a Refresh has answered first (RLF-01): its list is newer than
        // this failure, and replacing it would draw "no folders" over a real one
        // and hand the restore an empty list to forget every folder against.
        if (live) {
          setProfiles((current) => current ?? []);
        }
      });
    return () => {
      live = false;
    };
  }, []);

  /**
   * Every directory `load` has already asked Rust about since this pane
   * mounted (Story 48.6).
   *
   * Consulted by ONE caller — the restore below — and by nothing else. `load`
   * itself still always re-asks, because Refresh means "ask again" and a cache
   * check in there would make it a no-op; this only lets the restore skip a
   * folder that has already been asked for on this mount, which is the whole
   * of the duplicate it was producing.
   */
  const requested = useRef<Set<string>>(new Set());

  /**
   * Ask Rust for one directory.
   *
   * Always re-asks: the two callers are "expand for the first time" (which
   * checks the cache before calling) and Refresh (which means "ask again"), so
   * a cache check in here would make Refresh a no-op.
   */
  const load = useCallback((profileId: string, subpath: string) => {
    const key = nodeKey(profileId, subpath);
    requested.current.add(key);

    syncBrowse(profileId, subpath)
      .then((listing) => {
        setListings((prev) => new Map(prev).set(key, listing));
        setFailures((prev) => {
          if (!prev.has(key)) {
            return prev;
          }
          const next = new Map(prev);
          next.delete(key);
          return next;
        });
      })
      .catch((error: unknown) => {
        logFailure("files.browse")(error);
        // The message is composed in Rust to be shown verbatim — it names the
        // folder and the next step — so it is rendered rather than replaced.
        setFailures((prev) =>
          new Map(prev).set(key, isIpcError(error) ? error.message : String(error)),
        );
        setListings((prev) => {
          if (!prev.has(key)) {
            return prev;
          }
          const next = new Map(prev);
          next.delete(key);
          return next;
        });
      });
  }, []);

  /**
   * Re-ask for the folders that were already open before this pane mounted
   * (Story 46.3).
   *
   * This is the cost of remembering the expansion, paid deliberately and in one
   * place: `sync_browse` once per remembered folder. Only the *reachable* ones —
   * a node whose parent is shut renders nowhere, so browsing for it would buy
   * nothing — and only under a profile that is enabled, because a paused folder
   * is one keeper is not watching and this pane does not list it.
   *
   * Keyed on the profile list rather than on mount, and that ordering is
   * load-bearing: `profiles` is non-null only once `syncProfiles()` has settled,
   * which is a microtask after every mount effect in the tree — including
   * `AppShell`'s `hydrateFilesTree`. So the store is already restored by the
   * time this reads it, without this pane knowing anything about the shell.
   *
   * Once per mount, and not until the list is one Rust answered — see
   * {@link answered}. A profile enabled while this pane is on screen is not a
   * case: Sync is a different primary view, so reaching it unmounts this. A
   * list that arrives late, from a Refresh after a failed first call, is: the
   * effect stays armed until it has a real one.
   *
   * And a folder {@link load} has already been asked about on this mount is
   * skipped (Story 48.6). "Stays armed until it has a real list" and "Refresh
   * re-reads every open folder" were each correct and together they browsed
   * every remembered folder TWICE on the one path that runs both: a first
   * profile call that failed, then the Refresh that is the way back from it.
   * The store is read live here, so by then it holds exactly the folders
   * Refresh has just re-read.
   */
  const restored = useRef(false);
  useEffect(() => {
    if (restored.current || profiles === null || !answered) {
      return;
    }
    restored.current = true;
    // A remembered folder under a profile that no longer exists is dropped
    // here, silently. Nothing on screen names it, so there is nothing for the
    // reader to act on — and left alone it would be a cookie key nothing can
    // ever clear and a browse call against a folder keeper has forgotten.
    filesTreeStore.getState().retainProfiles(profiles.map((p) => p.id));
    const browsable = new Set(profiles.filter((p) => p.enabled).map((p) => p.id));
    for (const key of reachableNodeKeys(filesTreeStore.getState().expanded)) {
      const profileId = nodeKeyProfile(key);
      if (browsable.has(profileId) && !requested.current.has(key)) {
        load(profileId, nodeKeySubpath(key));
      }
    }
  }, [profiles, answered, load]);

  const toggle = useCallback(
    (profileId: string, subpath: string) => {
      const key = nodeKey(profileId, subpath);
      const opening = !expanded.has(key);
      filesTreeStore.getState().setNodeOpen(key, opening);
      // Lazy, and once: the fetch fires on the opening edge only, and only for
      // a directory that has never answered. Collapsing keeps what was loaded,
      // so re-opening a branch costs nothing — and a branch whose last attempt
      // failed is retried, because the retry is the only way back from a folder
      // that was briefly unreadable.
      if (opening && !listings.has(key)) {
        load(profileId, subpath);
      }
    },
    [expanded, listings, load],
  );

  /** Re-read every directory currently open. Nothing else changes: a refresh
   * that collapsed the tree would lose the place the person was looking at. */
  const refresh = useCallback(() => {
    syncProfiles()
      .then((list) => {
        setAnswered(true);
        setProfiles(list);
      })
      .catch(logFailure("files.refreshProfiles"));
    for (const key of expanded) {
      load(nodeKeyProfile(key), nodeKeySubpath(key));
    }
  }, [expanded, load]);

  const copyPath = useCallback((absolutePath: string) => {
    // The path is on screen either way, but a copy that did not happen is said,
    // so nobody pastes something else believing it went.
    void navigator.clipboard
      ?.writeText(absolutePath)
      .then(() => setCopied(absolutePath))
      .catch(sayFailure("files.copyPath", "keeper couldn't copy the path."));
  }, []);

  /**
   * Run one of the row's three STATE verbs — Materialize, Release, Pin (Story
   * 56.9, FR-343) — and then say what happened.
   *
   * Two departures from the three verbs beside them in the same array, and both
   * are about the same distinction. Open, Reveal and Copy path swallow with
   * `.catch(() => undefined)` because they change nothing: the file is where it
   * was whether or not the platform opened it, and the path is on screen either
   * way. These three CHANGE what is on this computer.
   *
   * So, first: **the folder is re-read on success.** The row's own sync mark and
   * its release cell ARE the feedback — a Materialize turns the mark to
   * `materializing`, a Pin replaces a countdown with the word `Pinned` — and
   * nothing else on this surface would ever notice. It is the parent folder and
   * not the whole tree, the same narrowing `requestDelete` makes for the same
   * reason; a row directly under a profile root has no `parentKey`, which is
   * that root.
   *
   * And second: **a refusal is shown.** It is Rust's answer to something the
   * person just did, so it goes to this pane's single `writeError` sink and its
   * one `role="alert"` Alert, verbatim — Story 56.4 wrote five refusal sentences
   * that each name the path and the next step, and a generic "failed" in their
   * place would throw away the whole of that work. No toast, no per-row error
   * slot, no second channel: one sink.
   *
   * **The verbs are SERIALIZED, and that is the fix for two presses** (story
   * 56.14). This used to be `setWriteError(null)` followed by an unchained
   * `void work()`, and two presses in flight together produced two wrong things
   * at once: the second press erased the first's refusal before the first had
   * even produced it, and — because `Engine` takes a per-profile reservation —
   * the second was then likely to reject `SyncError::Busy`, so the sentence left
   * on screen was about contention rather than about either file. A person who
   * presses Release on two rows got told "the folder is already syncing", which
   * is true of keeper and useless to them.
   *
   * So each attempt is chained onto the previous one. The chain link never
   * rejects — every failure is swallowed into the sink inside it — so one refusal
   * cannot strand every later press. Nothing is dropped and nothing is silently
   * ignored: both verbs run, in the order they were pressed, each against a
   * folder the previous one has finished with, and each is therefore answered on
   * its own merits.
   *
   * **The sink is cleared per BURST, not per press,** and it accumulates. Clearing
   * on every press is what lost the first sentence; never clearing would leave a
   * refusal from ten minutes ago standing beside a fresh success. So the depth
   * counter clears once, when a press arrives with nothing in flight, and each
   * refusal after that is appended — the same joined-sentences shape
   * `requestDelete`'s receipt already uses for a multi-path refusal, and for the
   * same reason: two files refused for two reasons is two sentences.
   */
  const verbChainRef = useRef<Promise<void>>(Promise.resolve());
  const verbDepthRef = useRef(0);
  const runRowVerb = useCallback(
    (node: TreeNodeRow, work: () => Promise<void>) => {
      // A press with nothing in flight opens a new burst, and a new burst is the
      // only thing that discards the previous one's sentences.
      if (verbDepthRef.current === 0) {
        setWriteError(null);
      }
      verbDepthRef.current += 1;
      verbChainRef.current = verbChainRef.current.then(() =>
        work()
          .then(() =>
            load(node.profileId, nodeKeySubpath(node.parentKey ?? nodeKey(node.profileId, ""))),
          )
          .catch((error: unknown) => {
            logFailure("files.rowVerb")(error);
            const sentence = isIpcError(error) ? error.message : String(error);
            setWriteError((standing) => (standing === null ? sentence : `${standing} ${sentence}`));
          })
          .finally(() => {
            verbDepthRef.current -= 1;
          }),
      );
    },
    [load],
  );

  /**
   * The sentence on screen while a folder-level Fetch is issuing its requests
   * (Story 69.1, AD-219). `null` when none is.
   */
  const [fetching, setFetching] = useState<string | null>(null);

  /**
   * Fetch every virtual entry beneath one folder (Story 69.1, AD-219, FR-498).
   *
   * **A loop over the existing verb, not a new engine verb.** `materialize_entry`
   * is per path and queues; a folder verb in the engine would be a new door, a
   * new refusal shape and a new CLI mirror, for a request the pane can spell as
   * "each of these, in turn" — through the same command the row's own Fetch
   * sends, so every refusal is one Rust already words and the row marks are the
   * feedback exactly as they are for one file.
   *
   * **The walk descends only where the count says there is something.**
   * `virtualChildren` on a folder row is the whole subtree's count, read off
   * the index inventory, so a subfolder carrying `0` is skipped unread — on a
   * 155k-entry folder with a dozen pointers, this is a dozen listings, not the
   * tree. The paths come from `sync_browse`'s own answer and are echoed back;
   * nothing is composed here (AD-65).
   *
   * **Requests are issued one at a time and the sentence counts them.** The
   * command returns once the transfer is queued, so the loop is fast and the
   * progress it reports is "asked for", not "arrived" — which the row marks
   * (`materializing`) then say per file. Serial, because the engine takes a
   * per-profile reservation and a burst of parallel requests would answer
   * `Busy` to all but one. One refusal stops the loop: the sentence reaches the
   * pane's one alert through {@link runRowVerb}, and the paths already asked
   * for stay asked for.
   *
   * `keepForMs` is the same third argument the row's submenu sends, so a folder
   * can be fetched "for 8 hours" as one file can.
   */
  const fetchFolder = useCallback(
    async (profileId: string, subpath: string, keepForMs?: number): Promise<void> => {
      const away: FilesEntryVm[] = [];
      const pending = [subpath];
      while (pending.length > 0) {
        const folder = pending.shift() as string;
        const listing = await syncBrowse(profileId, folder);
        for (const child of listing.entries ?? []) {
          if (child.kind === "folder") {
            if (child.virtualChildren > 0) {
              pending.push(child.relativePath);
            }
          } else if (child.sync.status === "virtual") {
            away.push(child);
          }
        }
      }
      try {
        for (const [index, child] of away.entries()) {
          setFetching(filesFetchingSentence(index + 1, away.length, child.name));
          await syncMaterializeEntry(profileId, child.relativePath, keepForMs);
        }
      } finally {
        setFetching(null);
      }
      // The folder's own listing, where it is open: `runRowVerb` re-reads the
      // PARENT so this row's count moves, and the rows under it are the other
      // half of the feedback.
      if (expanded.has(nodeKey(profileId, subpath))) {
        load(profileId, subpath);
      }
    },
    [expanded, load],
  );

  // Only enabled profiles are browsable. A paused folder is one keeper is not
  // watching, and listing it would imply otherwise.
  const enabled = useMemo(() => (profiles ?? []).filter((p) => p.enabled), [profiles]);

  let emptySentence: string | null = null;
  if (profiles !== null && enabled.length === 0) {
    emptySentence = profiles.length === 0 ? FILES_NO_PROFILES_SENTENCE : FILES_ALL_PAUSED_SENTENCE;
  }

  /**
   * Every row the tree renders right now, flattened in DOM order.
   *
   * **Flat, not nested, and that is the keyboard model's foundation.** WAI-ARIA
   * allows a tree whose depth is carried by `aria-level` alone, and it is the
   * shape that makes "the next visible item" a single array index rather than a
   * walk. Every arrow key in {@link onRowKeyDown} is one step through this list,
   * so what a person sees and what the keyboard moves through cannot drift.
   *
   * Notes — "Reading…", "this folder is empty", the absent-drive sentence — are
   * rows too, but not `treeitem`s: they are not things you can select or
   * expand, and making them focusable would put dead stops in the arrow path.
   */
  const rows = useMemo<TreeRow[]>(() => {
    const out: TreeRow[] = [];
    const walk = (profileId: string, subpath: string, level: number) => {
      const key = nodeKey(profileId, subpath);
      const failure = failures.get(key);
      if (failure !== undefined) {
        out.push({ kind: "note", key: `${key}\u0001error`, level, text: failure, state: null });
        return;
      }
      const listing = listings.get(key);
      if (listing === undefined) {
        out.push({
          kind: "note",
          key: `${key}\u0001reading`,
          level,
          text: FILES_READING_SENTENCE,
          state: null,
        });
        return;
      }
      // `entries === null` is the load-bearing branch: it is what Rust sends
      // for an absent drive, a foreign volume and a folder that moved, and it
      // is why none of the three can render as "this folder is empty".
      if (listing.entries === null) {
        out.push({
          kind: "note",
          key: `${key}\u0001state`,
          level,
          text: listing.detail ?? FILES_EMPTY_FOLDER_SENTENCE,
          state: listing.state,
        });
        return;
      }
      // The name field goes at the TOP of the folder it will write into, and
      // before the empty-folder branch below: creating the first file in an
      // empty folder is exactly when this is wanted, and returning early on
      // "this folder is empty" would have made it the one place it is missing.
      if (creatingIn === key) {
        out.push({
          kind: "create",
          key: `${key}\u0001create`,
          level,
          profileId,
          subpath,
        });
      }
      if (listing.entries.length === 0) {
        out.push({
          kind: "note",
          key: `${key}\u0001empty`,
          level,
          text: FILES_EMPTY_FOLDER_SENTENCE,
          state: listing.state,
          plain: true,
        });
        return;
      }
      for (const entry of listing.entries) {
        const childKey = nodeKey(profileId, entry.relativePath);
        const isFolder = entry.kind === "folder";
        const open = isFolder && expanded.has(childKey);
        out.push({
          kind: "node",
          key: childKey,
          profileId,
          subpath: entry.relativePath,
          name: entry.name,
          level,
          isFolder,
          open,
          parentKey: key,
          entry,
          count: open ? entryCount(listings.get(childKey)) : null,
        });
        if (open) {
          walk(profileId, entry.relativePath, level + 1);
        }
      }
      if (listing.detail !== null) {
        out.push({
          kind: "note",
          key: `${key}\u0001capped`,
          level,
          text: listing.detail,
          state: listing.state,
        });
      }
    };
    for (const profile of enabled) {
      const key = nodeKey(profile.id, "");
      const open = expanded.has(key);
      out.push({
        kind: "node",
        key,
        profileId: profile.id,
        subpath: "",
        name: profile.name,
        level: 1,
        isFolder: true,
        open,
        parentKey: null,
        entry: null,
        count: open ? entryCount(listings.get(key)) : null,
      });
      if (open) {
        walk(profile.id, "", 2);
      }
    }
    return out;
  }, [creatingIn, enabled, expanded, listings, failures]);

  const nodes = useMemo(
    () => rows.filter((row): row is TreeNodeRow => row.kind === "node"),
    [rows],
  );

  /**
   * Whether any row in the tree has a countdown a tick would still move (Story
   * 56.9, FR-343).
   *
   * A BOOLEAN, and that is the load-bearing part: `nodes` is rebuilt whenever a
   * listing, an expansion or the selection changes, so an effect depending on
   * the array would tear down and re-arm the interval on every one of those.
   * Depending on one boolean means the timer is armed once, when the first
   * countdown appears, and cleared once, when the last one goes.
   *
   * The question is {@link releaseIsCounting}'s and not this hook's, because it
   * is the same question the row's cell asks and the two must not drift: a
   * deadline the cell refuses to render must not arm a timer, and neither must a
   * row carrying a `hold`.
   *
   * Asked against {@link tickedMs} rather than the paint's own `nowMs`, which is
   * what makes this memo a memo: `nowMs` changes on every render, so the walk
   * would be redone on every scroll. The last tick's instant is at most one
   * period stale and stale in the safe direction — a deadline still ahead of the
   * paint's clock is still ahead of the last tick's — so the interval outlives
   * the final figure by one tick and never dies before it.
   */
  const counting = useMemo(
    () => nodes.some((node) => releaseIsCounting(node.entry?.release ?? null, tickedMs)),
    [nodes, tickedMs],
  );

  /**
   * The pane's one tick (Story 56.9, FR-343). `undo-send-pill.tsx`'s shape,
   * copied deliberately: ONE container-owned interval, a scalar dependency, and
   * an early return when there is nothing to count.
   *
   * **One interval for the whole tree, never one per row.** The rows are
   * windowed (see {@link useWindowedRows} below), so a timer owned by a row
   * would be armed and disarmed on every scroll — hundreds of `setInterval`
   * calls for a gesture that changed no fact — and N counting rows would be N
   * timers waking the machine N times a second to compute the same subtraction.
   *
   * **A pane with nothing counting arms no timer at all**, which is what the
   * early `return` buys: the ordinary Files tree holds no materialized content,
   * and it must not tick once a second for the rest of the session to keep
   * saying so. The same `return` clears the interval when the last deadline
   * passes, because `counting` asks for a figure that would still MOVE.
   *
   * The tick's whole job is to cause a paint — the clock itself is read fresh in
   * the render above, so a pane that arms nothing is a pane whose dates are still
   * current. Nothing here re-browses either: the Files tree's listings are on
   * demand, and a countdown reaching zero means the content is *eligible* for
   * release, not that it is gone.
   */
  useEffect(() => {
    if (!counting) {
      return;
    }
    const timer = setInterval(() => setTickedMs(Date.now()), FILES_TICK_MS);
    return () => clearInterval(timer);
  }, [counting]);

  /**
   * Replace, extend or toggle the selection from one row (Story 45.3).
   *
   * The three gestures a file browser has, and the modifier decides which:
   * plain replaces, Cmd/Ctrl toggles one, Shift takes the run from the anchor.
   * The run is over {@link nodes} — the flat visible order — so what a Shift
   * takes is exactly what a person sees between the two rows, including rows
   * inside an expanded folder and excluding rows inside a collapsed one.
   *
   * Crossing into another profile REPLACES whatever the modifier said, because
   * every write command is scoped to one profile and half a selection no
   * command can act on is worse than a selection that visibly reset.
   */
  const select = useCallback(
    (node: TreeNodeRow, mode: "replace" | "toggle" | "extend") => {
      setSelected((previous) => {
        const crossesProfile = [...previous].some(
          (key) => nodes.find((candidate) => candidate.key === key)?.profileId !== node.profileId,
        );
        if (mode === "replace" || crossesProfile || previous.size === 0) {
          return new Set([node.key]);
        }
        if (mode === "toggle") {
          const next = new Set(previous);
          if (!next.delete(node.key)) {
            next.add(node.key);
          }
          return next;
        }
        const from = nodes.findIndex((candidate) => candidate.key === anchorKey);
        const to = nodes.findIndex((candidate) => candidate.key === node.key);
        if (from < 0 || to < 0) {
          return new Set([node.key]);
        }
        const [low, high] = from <= to ? [from, to] : [to, from];
        return new Set(
          nodes
            .slice(low, high + 1)
            .filter((candidate) => candidate.profileId === node.profileId)
            .map((candidate) => candidate.key),
        );
      });
      // Shift keeps the anchor it is measuring from; the other two move it.
      if (mode !== "extend") {
        setAnchorKey(node.key);
      }
      // A stale refusal from a previous attempt is not about this selection.
      setWriteError(null);
    },
    [anchorKey, nodes],
  );

  /** The selected rows, in the tree's own order, and only those a listing still
   * has an entry for — a row that vanished on a refresh is not silently still
   * selected. */
  const selection = useMemo(
    () => nodes.filter((node) => selected.has(node.key) && node.entry !== null),
    [nodes, selected],
  );

  /**
   * The selected rows keeper will actually delete: the location said yes.
   *
   * A read-only file in the selection contributes nothing to the Delete
   * control and is not silently deleted either — its own row already carries
   * `write.reason`, which is where the explanation belongs. Both questions have
   * to say yes before a write control exists, and this is the location half;
   * the format half is the viewer registry's `entry.writable` (Story 45.2), and
   * a delete does not consult it because removing a PDF is not editing one.
   */
  const deletable = useMemo(
    () => selection.filter((node) => node.entry?.write.writable === true),
    [selection],
  );

  /**
   * The absolute paths of the selected rows a note could hold (Story 45.13,
   * FR-188).
   *
   * A folder is out because there is no element for a directory — the rule
   * Story 43.5 set and `notes_attach_sources` enforces again on the paths it is
   * handed. Deciding it here as well is not belt-and-braces for its own sake:
   * it decides whether the control appears at all, and a control that is always
   * there and always refuses is worse than one that is only there when it works.
   *
   * `write.writable` is deliberately not consulted. That is the LOCATION
   * question — may keeper change this file — and attaching changes the note,
   * not the file. A read-only PDF is a perfectly good thing to put in a note.
   *
   * **`flatMap` rather than `filter` and then `map`, and that is the whole
   * reason this holds paths instead of rows.** `Array.prototype.filter` does
   * not narrow its element type without a type predicate, so a filtered list of
   * rows still reads as `entry: FilesEntryVm | null` downstream and the
   * compiler demands `node.entry?.absolutePath ?? ""` at the call site. That
   * fallback was here, and it was the bad kind: it cannot happen, so no test
   * can reach it, and if it ever did it would hand Rust an empty path to attach
   * rather than nothing at all. Narrowing inside the ternary means the
   * impossible case has no value to fabricate — there is no `??` to get wrong.
   */
  const attachablePaths = useMemo(
    () =>
      selection.flatMap((node) =>
        node.entry !== null && node.entry.kind !== "folder" ? [node.entry.absolutePath] : [],
      ),
    [selection],
  );

  /**
   * The tree is a surface column: it folds away and it can be dragged wider
   * (Story 48.1). Folded it keeps a rail, because the fold takes the header
   * with the body and the header is where everything this pane can DO lives.
   *
   * Refresh is the one that works at 48px unchanged — it re-reads the folders
   * into a store the folded pane is still subscribed to, and unfolding shows
   * what it found. The selection entry is the other kind: Delete and Attach are
   * asked about a selection this strip cannot show, so it says how many rows are
   * still selected and gives them back their header. Without it a fold is a
   * selection you can neither see nor act on and cannot even clear.
   */
  const tree = useSurfaceColumn("files-tree", {
    rail: [
      { id: "refresh", icon: RefreshCw, label: FILES_REFRESH_LABEL, onSelect: refresh },
      ...(selection.length > 0
        ? [
            {
              id: "selection",
              icon: ListChecks,
              label: FILES_SELECTION_LABEL,
              detail: filesSelectionSentence(selection.length),
              count: selection.length,
              onSelect: () => columnFoldStore.getState().toggleColumn("files-tree"),
            },
          ]
        : []),
    ],
  });

  /**
   * How wide a tree row actually is, in px — the number
   * {@link filesRowActionsBudget} spends.
   *
   * The `tree` element and not the column: it is the box the rows are laid out
   * in, so `clientWidth` has already had the pane's gutters and the vertical
   * scrollbar taken out of it. One observer for the whole tree rather than one
   * per row, for `window-list`'s reason: every row is the same width by
   * construction, and the tree mounts and unmounts a screenful of them on every
   * scroll.
   *
   * A callback ref with a cleanup rather than an effect, which is the idiom
   * `useWindowedRows` attaches its own viewport with: the element comes and goes
   * with the empty state and with the fold, and a ref runs when it does. Zero is
   * never published — a platform that reports no layout at all (jsdom) gets the
   * width this column has when nobody has dragged it, so a test sees the shape a
   * fresh install has rather than the 48px one, exactly as that hook assumes a
   * viewport height rather than rendering no rows.
   */
  const [treeWidth, setTreeWidth] = useState(SURFACE_COLUMNS["files-tree"].defaultWidth);
  const attachTree = useCallback<RefCallback<HTMLElement>>((element) => {
    if (element === null) {
      return;
    }
    const read = () => {
      const width = element.clientWidth;
      setTreeWidth(width > 0 ? width : SURFACE_COLUMNS["files-tree"].defaultWidth);
    };
    read();
    if (typeof ResizeObserver === "undefined") {
      return;
    }
    // A seam drag moves no state this pane reads, so nothing here would
    // re-render and the read above would never run again.
    const observer = new ResizeObserver(read);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  /**
   * Ask Rust what deleting these rows would do, then show its answer.
   *
   * Nothing is deleted here. The plan is a separate call from the delete on
   * purpose: it is built by the same code the delete runs, so the dialog cannot
   * name a file the command will then refuse — and a file that vanished since
   * the listing is named as a refusal rather than dropped in silence.
   *
   * **Takes its targets rather than reading the selection**, because the Delete
   * key can select a row and delete it in one keystroke, and a callback reading
   * `selection` would read the selection from before that keystroke. The
   * profile and the folders to re-read afterwards are captured here for the
   * same reason: by the time the person presses Confirm the tree may have
   * re-rendered under them.
   */
  const requestDelete = useCallback((targets: readonly TreeNodeRow[]) => {
    const first = targets[0];
    if (first === undefined) {
      return;
    }
    const profileId = first.profileId;
    // The parents of everything that is going, so the tree re-reads exactly the
    // folders whose contents changed rather than the whole open tree.
    const parents = [...new Set(targets.map((node) => node.parentKey ?? nodeKey(profileId, "")))];
    setWriteError(null);
    syncDeletePlan(
      profileId,
      targets.map((node) => node.subpath),
    )
      .then((plan) => setPending({ profileId, parents, plan }))
      .catch((error: unknown) => {
        logFailure("files.deletePlan")(error);
        setWriteError(isIpcError(error) ? error.message : String(error));
      });
  }, []);

  /** Carry out the delete the plan described, then re-read what changed. */
  const confirmDelete = useCallback(() => {
    if (pending === null) {
      return;
    }
    const { profileId, parents, plan } = pending;
    setPending(null);
    syncDeleteEntries(profileId, plan.files)
      .then((receipt) => {
        setSelected(new Set());
        setAnchorKey(null);
        // A panel holding a file the user just threw away must not survive to
        // explain that keeper cannot find it (Story 45.1). This is the one
        // unresolvable target that is NOT "render the reason and keep the
        // place": the reason is that they deleted it, and they know.
        for (const relativePath of receipt.deleted) {
          panelsStore.getState().closeTarget({ kind: "file", profileId, relativePath });
        }
        // Named, not swallowed: a selection that only partly went is the case a
        // person most needs told about, and the receipt already carries Rust's
        // sentence per path.
        setWriteError(
          receipt.refusals.length === 0
            ? null
            : receipt.refusals.map((refusal) => refusal.reason).join(" "),
        );
        for (const key of parents) {
          const separator = key.indexOf("\u0000");
          load(key.slice(0, separator), key.slice(separator + 1));
        }
      })
      .catch((error: unknown) => {
        logFailure("files.delete")(error);
        setWriteError(isIpcError(error) ? error.message : String(error));
      });
  }, [load, pending]);

  /** Create the named file in the folder the inline row belongs to, then
   * re-read that folder so the new file appears where it was made. */
  const createFile = useCallback(
    (profileId: string, subpath: string) => {
      setWriteError(null);
      syncCreateEntry(profileId, subpath, createName)
        .then(() => {
          setCreatingIn(null);
          setCreateName("");
          load(profileId, subpath);
        })
        .catch((error: unknown) => {
          logFailure("files.create")(error);
          // The row stays open with what was typed still in it: a refused name
          // is a name to edit, and clearing the field would make the user
          // retype the part that was fine.
          setWriteError(isIpcError(error) ? error.message : String(error));
        });
    },
    [createName, load],
  );

  /** Where a row key sits in the flat render order — the window works in
   * indices, and the keyboard model works in keys. */
  const positions = useMemo(() => new Map(rows.map((row, index) => [row.key, index])), [rows]);

  /**
   * The one row in the tree that is in the page's tab order.
   *
   * A roving tabindex, because the alternative — every row focusable — makes a
   * folder of two hundred files two hundred Tab presses wide, and a synced
   * folder on a pendrive is exactly the surface someone crosses without a
   * mouse. Tab reaches the tree once; the arrows move inside it.
   *
   * Falls back to the first row whenever the remembered one is no longer
   * visible (its branch was collapsed, or a refresh dropped it), so the tree
   * can never end up with no tab stop at all.
   */
  const activeKey =
    rememberedKey !== null && nodes.some((node) => node.key === rememberedKey)
      ? rememberedKey
      : (nodes[0]?.key ?? null);

  const getKey = useCallback((index: number) => rows[index]?.key ?? String(index), [rows]);
  const list = useWindowedRows({
    count: rows.length,
    getKey,
    rowHeight: FILES_ROW_ESTIMATE,
    // The tab stop stays mounted at any scroll position. A tree scrolled away
    // from its one `tabIndex=0` row would otherwise have none, and Tab would
    // walk straight past the whole tree — the exact way windowing destroys a
    // roving tabindex without breaking a single visible thing.
    pinnedIndex: activeKey === null ? undefined : positions.get(activeKey),
    onReveal: (index) => {
      const key = rows[index]?.key;
      if (key !== undefined) {
        rowRefs.current.get(key)?.focus();
      }
    },
  });

  /**
   * Move focus to one row, wherever it is in the tree.
   *
   * The row may not be in the DOM: Home from the bottom of a thousand-file
   * folder targets a row a thousand positions away. `reveal` scrolls it into
   * the window, mounts it, and only then runs the focus above — which is why
   * this does not simply reach into `rowRefs` and hope.
   */
  const focusRow = useCallback(
    (key: string) => {
      setRememberedKey(key);
      const index = positions.get(key);
      if (index === undefined) {
        return;
      }
      list.reveal(index);
    },
    [list.reveal, positions],
  );

  /**
   * The tree's keyboard model (WAI-ARIA APG, Tree View, multi-select).
   *
   * Up/Down step one visible row, Home/End jump to the ends, Right expands a
   * closed folder and then descends into an open one, Left collapses an open
   * folder and otherwise climbs to its parent, and Enter/Space toggles. Right
   * descends only into a row that is genuinely this folder's child, so an open
   * folder whose only content is "this folder is empty" does not quietly move
   * focus to the next sibling and look like it worked.
   *
   * Story 45.3 added the selection half, APG's own spelling for a multi-select
   * tree: Shift with Up/Down extends the run while it moves, Space selects the
   * focused row, Ctrl/Cmd-Space adds it to what is already selected, Delete or
   * Backspace asks to delete the selection, and Escape clears it. **A pane that
   * can only be deleted from with a mouse is a pane whose keyboard model was
   * finished and then not extended** — this tree went to some trouble for the
   * arrows and it would be strange to stop here.
   *
   * Delete opens the confirmation and never deletes: there is no keystroke in
   * this pane that removes a file without Rust naming it first.
   */
  const onRowKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>, node: TreeNodeRow) => {
      const index = nodes.findIndex((candidate) => candidate.key === node.key);
      const step = (target: number) => {
        const next = nodes[Math.min(Math.max(target, 0), nodes.length - 1)];
        if (next !== undefined) {
          event.preventDefault();
          focusRow(next.key);
          if (event.shiftKey) {
            select(next, "extend");
          }
        }
      };
      switch (event.key) {
        case "ArrowDown":
          step(index + 1);
          break;
        case "ArrowUp":
          step(index - 1);
          break;
        case "Home":
          step(0);
          break;
        case "End":
          step(nodes.length - 1);
          break;
        case "ArrowRight":
          if (!node.isFolder) {
            break;
          }
          if (node.open) {
            if (nodes[index + 1]?.parentKey === node.key) {
              step(index + 1);
            }
          } else {
            event.preventDefault();
            setRememberedKey(node.key);
            toggle(node.profileId, node.subpath);
          }
          break;
        case "ArrowLeft":
          if (node.isFolder && node.open) {
            event.preventDefault();
            setRememberedKey(node.key);
            toggle(node.profileId, node.subpath);
          } else if (node.parentKey !== null) {
            event.preventDefault();
            focusRow(node.parentKey);
          }
          break;
        case "Enter":
          if (node.isFolder) {
            event.preventDefault();
            setRememberedKey(node.key);
            toggle(node.profileId, node.subpath);
          }
          break;
        case " ":
          // Space is the selection key on a multi-select tree. It keeps the
          // folder toggle it has had since 43.8 only when it carries no
          // modifier, so the two meanings never collide.
          event.preventDefault();
          if (event.metaKey || event.ctrlKey) {
            select(node, "toggle");
          } else if (node.isFolder) {
            setRememberedKey(node.key);
            toggle(node.profileId, node.subpath);
          } else {
            select(node, "replace");
          }
          break;
        case "Delete":
        case "Backspace": {
          event.preventDefault();
          // A row that is not in the selection is what the person means by
          // pressing Delete on it, so it becomes the selection and the
          // confirmation is asked about it — one keystroke, one meaning.
          const targets = selected.has(node.key) ? selection : [node];
          if (!selected.has(node.key)) {
            select(node, "replace");
          }
          requestDelete(targets);
          break;
        }
        case "Escape":
          if (selected.size > 0) {
            event.preventDefault();
            setSelected(new Set());
            setAnchorKey(null);
          }
          break;
        default:
          break;
      }
    },
    [focusRow, nodes, requestDelete, select, selected, selection, toggle],
  );

  /**
   * What a row's own click means (Story 45.1, AD-90).
   *
   * `null` for every row that is not a file this pane can open: a profile root
   * has no entry, and a folder's click is expand/collapse — a folder is not a
   * panel target, so clicking one must not replace what the panel beside the
   * tree is showing.
   *
   * Two guards, both of them the difference between a gesture and a surprise:
   *
   * - A modifier click belongs to the selection model (Story 45.3), never to
   *   the panel. Somebody assembling a five-file selection to delete does not
   *   want five panels, and the last Shift-click of a range is not the file
   *   they were looking at.
   * - A click that landed on one of the row's own controls — the folder toggle,
   *   Open, Reveal, Copy path — is that control's click. It bubbles to the row,
   *   and without this every Copy path would also open a panel.
   */
  const clickTarget = useCallback(
    (event: ReactMouseEvent<HTMLDivElement>, node: TreeNodeRow): PanelTargetVm | null => {
      if (event.metaKey || event.ctrlKey || event.shiftKey) {
        return null;
      }
      if (event.target instanceof Element && event.target.closest("button") !== null) {
        return null;
      }
      return rowTarget(node);
    },
    [],
  );

  /**
   * Single click: select, and show this file in the panel beside the tree.
   *
   * Two things at once because they are one gesture. The selection branch runs
   * for every click, including the modified ones; the panel branch runs only
   * for an unmodified click on a file, which is {@link clickTarget}'s rule.
   * That split is the point: a person building a five-file selection to delete
   * does not want five panels, and the last Shift-click is not the file they
   * meant to open.
   *
   * A click that landed on one of the row's own buttons changes neither —
   * Copy path is not a selection gesture.
   */
  const handleRowClick = useCallback(
    (event: ReactMouseEvent<HTMLDivElement>, node: TreeNodeRow) => {
      if (!(event.target instanceof Element && event.target.closest("button") !== null)) {
        let mode: "replace" | "toggle" | "extend" = "replace";
        if (event.metaKey || event.ctrlKey) {
          mode = "toggle";
        } else if (event.shiftKey) {
          mode = "extend";
        }
        select(node, mode);
      }
      const target = clickTarget(event, node);
      if (target !== null) {
        panelsStore.getState().setActiveTarget(target);
      }
    },
    [clickTarget, select],
  );

  /** Double click: open this file BESIDE what is already open. The single click
   *  that necessarily preceded it is undone by the store, so the file that was
   *  showing comes back rather than being replaced by a second copy of this one. */
  const handleRowDoubleClick = useCallback(
    (event: ReactMouseEvent<HTMLDivElement>, node: TreeNodeRow) => {
      const target = clickTarget(event, node);
      if (target !== null) {
        panelsStore.getState().openPanel(target);
      }
    },
    [clickTarget],
  );

  const renderNode = (node: TreeNodeRow) => {
    const active = node.key === activeKey;
    // Only the active row's actions join the tab order, so Tab moves *into* the
    // focused row rather than through every action of every row in the tree.
    const actionTabIndex = active ? 0 : -1;
    const entry = node.entry;
    // The glyph, from one table and never from an extension (Story 45.5,
    // FR-178, AD-87).
    //
    // A configured role wins over everything: "which of these forty folders is
    // my vault" is worth more at a glance than whether that folder happens to
    // be expanded, and the chevron immediately beside it already says the
    // second thing. Otherwise a folder shows open or closed, and every file
    // asks the viewer registry — the only thing that knows what renders a
    // `.csv`, and therefore the only thing that should say what a `.csv` looks
    // like. Before this story a local table keyed on the five-value attachment
    // vocabulary drew a blank page for every text file, source file, CSV, JSON
    // and PDF alike.
    const role = entry?.folderRole ?? null;
    let Icon: LucideIcon;
    if (role !== null) {
      Icon = FOLDER_ROLE_ICON[role];
    } else if (node.isFolder || entry === null) {
      Icon = node.open ? FolderOpen : Folder;
    } else {
      Icon = VIEWER_ICON[resolveViewer({ name: entry.name, kind: entry.kind }).icon];
    }
    // Derived from the row's own key, which is already unique per row and
    // stable across a re-render. Percent-encoded because the key joins two
    // user-supplied strings with a NUL, and an `aria-describedby` value is a
    // space-separated list of ids — a raw path with a space in it would name
    // two ids, neither of which exists.
    const countId = `files-count-${encodeURIComponent(node.key)}`;
    const sizeId = `files-size-${encodeURIComponent(node.key)}`;
    const mtimeId = `files-mtime-${encodeURIComponent(node.key)}`;
    const releaseId = `files-release-${encodeURIComponent(node.key)}`;
    const syncId = `files-sync-${encodeURIComponent(node.key)}`;
    const roleId = `files-role-${encodeURIComponent(node.key)}`;
    // When this file was last written (Story 56.7, FR-340), relative under a day
    // and an absolute date beyond it — `formatDraftAge`'s split, taken whole so
    // the Files row and the session tree age a file the same way.
    //
    // **THE GUARD IS THE FORMATTED STRING, NOT THE FIELD.** `formatDraftAge`
    // answers `""` for anything it cannot render honestly — non-finite, zero, or
    // negative — and `browse::mtime_ms` deliberately carries a pre-1970 mtime as
    // a negative rather than as an absence, so asking the field would put "" in
    // an element and name an empty id in `aria-describedby`. A date keeper cannot
    // render honestly renders as NOTHING, for the reason a directory shows no
    // size rather than "0 B".
    //
    // `!= null` and not `> 0` as the session tree writes it: `SessionEntryVm`
    // carries a `0` sentinel for "no mtime", `FilesEntryVm.mtimeMs` is
    // `number | null`, and a `> 0` test here would silently agree with the
    // sentinel while dropping the negative the string check catches anyway.
    //
    // The future is refused HERE and not in the cell, so the painted figure, the
    // cell's id and the row's description cannot come to disagree about whether
    // this row has a date — see {@link FILES_MTIME_FUTURE_GRACE_MS} for why
    // `formatDraftAge`'s own clamp is not enough on its own.
    const modified =
      entry?.mtimeMs == null || entry.mtimeMs > nowMs + FILES_MTIME_FUTURE_GRACE_MS
        ? ""
        : formatDraftAge(entry.mtimeMs, nowMs);
    // How long the content behind this row will still be here, or Rust's word for
    // why it is on no clock at all (Story 56.9, FR-343).
    //
    // **THE FORMATTED STRING IS THE GUARD, NOT THE FIELD** — the rule `modified`
    // states four lines above, applied to a second cell for the same reason.
    // `formatReleaseIn` answers `""` for any instant it cannot render honestly:
    // non-finite, at or before the epoch, or past `MAX_DATE_MS`. A deadline this
    // pane cannot render honestly renders as NOTHING at all, and because the same
    // `releaseShort !== ""` test decides the cell, its id's membership in
    // `aria-describedby` and whether the row is charged for it in the width plan,
    // those three cannot come to disagree about whether this row has a release
    // standing.
    //
    // **`hold` and `releasesAfterMs` are asked ONE way, and it is a defence.**
    // The wire says exactly one of them is present — proven over every
    // `ReleaseSchedule` variant in `keeper-sync` — but this pane is downstream of
    // that proof and behaves sanely without it, so the word is normalized once
    // (`releaseHold`) and both strings below read that one form. They used to ask
    // it two different ways, nullish here and strict there, which is two answers
    // for a malformed `hold: ""` and no way for a reader to tell which was
    // intended. `?? Number.NaN` for the instant is the same defence: a pair with
    // neither field reaches the one guard that already refuses everything
    // unrenderable, rather than a branch reachable only by the invariant
    // breaking.
    //
    // The eye and the ear get different strings. `"23 hr"` is right in a column
    // of figures and says nothing at all read aloud in a list of one row's facts,
    // so the spoken form is a phrase that stands on its own — and a COUNTING row
    // speaks Rust's sentence after it. `detail` exists to carry the caveat that
    // reaching zero makes the content eligible and not gone, and reaching it only
    // through the `title` left it unsaid: a reader with the row's description
    // already in hand is not read a tooltip. A held row speaks the sentence
    // alone, because "Pinned" does not say what being pinned did.
    const release = entry?.release ?? null;
    const releaseHold = release?.hold ?? null;
    const releaseAt = release?.releasesAfterMs ?? Number.NaN;
    const releaseShort = release === null ? "" : (releaseHold ?? formatReleaseIn(releaseAt, nowMs));
    const releaseSpoken =
      release === null || releaseShort === ""
        ? ""
        : releaseHold !== null
          ? release.detail
          : `${formatReleaseSpoken(releaseAt, nowMs)}. ${release.detail}`;
    // Everything that DESCRIBES the row, in the order a person would say it.
    // Each of these is visible-but-unspeakable on its own: `aria-label` on the
    // row replaces its subtree's contribution to the name, so a size or a
    // vault marker rendered only as a child would be on screen and absent from
    // the accessibility tree entirely (Story 44.11's finding, applied to two
    // more facts).
    //
    // **The sync mark is in this list (story 56.14).** It was the one fact in the
    // row that carried its own `aria-label` and was named by nothing: the mark is
    // `role="img"` with the sentence Rust composed as its accessible name, which
    // is exactly the shape that reads as present in a tree dump and is silent
    // under the rule the paragraph above states. So the whole point of story
    // 56.7's three virtual states — that a placeholder is not a missing file and
    // not an excluded one — was on screen and never spoken. It sits after the
    // size and before the release standing because the size is the CONTENT's and
    // the mark is what says whether those bytes are here, and the release
    // standing is a consequence of that answer rather than a peer of it.
    //
    // Guarded on `entry`, not on `sync`: `FilesEntrySyncVm` is non-optional on an
    // entry and the mark renders for every one of them, so the guard is the same
    // `entry !== null` the mark itself uses (a profile root has no entry and
    // takes no mark). One test — the row's description names the mark's id — is
    // what keeps the two conditions from drifting apart.
    const describedBy =
      [
        node.count === null ? null : countId,
        entry?.size == null ? null : sizeId,
        modified === "" ? null : mtimeId,
        entry === null ? null : syncId,
        releaseShort === "" ? null : releaseId,
        role === null ? null : roleId,
      ]
        .filter((id) => id !== null)
        .join(" ") || undefined;
    // Story 46.13, FR-215: what this row can be opened as. Derived once — the
    // menu's items and the row's own click gestures must be about the same
    // target or the two gestures mean different things on the same row.
    const target = rowTarget(node);
    const rowJob = entry === null ? undefined : transcriptionJobs[entry.absolutePath];
    const rowJobRunning = rowJob !== undefined && transcriptionRunning(rowJob);
    /**
     * Every verb this row has, in the order it matters.
     *
     * A profile root has none: it is a configured folder, and what can be done
     * to one is the Sync pane's business. Everything else has at least Copy
     * path — the row's own text, which is worth having on a clipboard whatever
     * else the platform will or will not do.
     *
     * **The order is the promotion rule (Story 69.1, AD-219, FR-497).** The
     * cluster paints a PREFIX of this list, so where a verb sits is whether a
     * person at the shipped 360px column ever sees it. Story 56.9 APPENDED the
     * state verbs after Copy path so that no existing row's cluster moved, and
     * the owner's report is what that bought: Fetch was fourth on a virtual
     * file, the default column promotes three, and the one verb that row
     * exists for was in a menu he did not open. So:
     *
     * 1. `Fetch` — first, where the content is away. The row is ABOUT the
     *    content not being here, and the verb that changes that outranks the
     *    verbs that act on a file that is here; Open on a pointer now fetches
     *    too (AD-223), but a button that says so is the deliverable. On a
     *    folder it is the same verb over everything beneath, and a folder has
     *    no Open to outrank.
     * 2. `Open` — a file's primary verb once the content is here.
     * 3. `Release`, `Pin` — the state verbs of content that IS here. After Open,
     *    because opening is what a person came to a fetched file to do; before
     *    Reveal and Copy path, because those act on the NAME and these on the
     *    bytes, and at 320px a materialized row's two verbs are now Open and
     *    Release rather than Open and Reveal in Finder.
     * 4. `Reveal in Finder`, `Copy path` — about the name, one click away in
     *    the menu at every width, which is what the whole budget is licensed
     *    by.
     *
     * Fetch and Release/Pin never share a row, so this one list states both
     * halves of AD-219 without a branch: at 360px a virtual file paints Fetch,
     * Open, Reveal; a materialized file whose countdown cell is painted
     * promotes one verb, Open, and the cell IS its state; a materialized file
     * without a countdown paints Open, Release, Pin. A plain file and a
     * `materializing` row are exactly where they were.
     */
    const actions: readonly FilesRowAction[] =
      entry === null
        ? []
        : [
            // Each state verb's glyph is chosen so no verb repeats the sync mark
            // drawn on the same row — `sync-status-mark` spends Check, Clock,
            // Ban, Cloud, ArrowDownToLine, HardDrive, CircleDashed and
            // CircleAlert — two identical marks in one row read as one mark
            // drawn twice. So Fetch is `Download` and not `ArrowDownToLine`, the
            // mark a materializing row already carries.
            //
            // A `materializing` row offers none of them, because the work it
            // would ask for is already in flight: the only honest verb there
            // would be a cancel, and Story 56.9 was not asked for one.
            //
            // **Fetch is the one verb with options** (story 56.17): the same
            // request, narrowed to a duration the person names. `onSelect` sends
            // no duration, because that is what a promoted icon can honestly
            // mean and what this verb has meant since 56.3; the four choices
            // ride along in `options` and only the menu reads them. Each goes
            // through `runRowVerb` exactly as the default does, so a refusal
            // reaches the pane's one alert and two presses in one burst still do
            // not overlap.
            //
            // On a FOLDER (Story 69.1, FR-498) the same verb, the same options
            // and the same id, over every virtual entry beneath — offered only
            // where Rust's count says there is one, so a folder with nothing
            // away has no dead control (AD-27). See {@link fetchFolder}.
            ...(entry.sync.status === "virtual" || (node.isFolder && entry.virtualChildren > 0)
              ? [
                  {
                    id: "materialize",
                    label: FILES_FETCH_LABEL,
                    icon: Download,
                    onSelect: () =>
                      runRowVerb(node, () =>
                        node.isFolder
                          ? fetchFolder(node.profileId, entry.relativePath)
                          : syncMaterializeEntry(node.profileId, entry.relativePath),
                      ),
                    options: FILES_FETCH_DURATIONS.map((choice) => ({
                      id: choice.id,
                      label: choice.label,
                      onSelect: () =>
                        runRowVerb(node, () =>
                          node.isFolder
                            ? fetchFolder(node.profileId, entry.relativePath, choice.keepForMs)
                            : syncMaterializeEntry(
                                node.profileId,
                                entry.relativePath,
                                choice.keepForMs,
                              ),
                        ),
                    })),
                  },
                ]
              : []),
            // A file's primary verb, and the one that leaves keeper. Absent on a
            // folder, whose own gesture is expand/collapse.
            ...(node.isFolder
              ? []
              : [
                  {
                    id: "open",
                    label: FILES_OPEN_LABEL,
                    icon: ExternalLink,
                    onSelect: () => {
                      void syncOpenEntry(node.profileId, entry.relativePath).catch(
                        sayFailure("files.open", "keeper couldn't open the file."),
                      );
                    },
                  },
                ]),
            // Release before Pin, because releasing is what a person came to this
            // row to do and pinning is how they say "not this one".
            //
            // **Release is withheld when Rust's word already says no** (story
            // 56.14). `entry.sync.status === "materialized"` alone was the gate,
            // while the same row was holding `release.hold` — so a pinned row and
            // a row in a folder whose mode releases nothing both offered a control
            // whose only possible outcome was the red alert below. See
            // {@link FILES_RELEASE_REFUSED_HOLDS} for which words those are and
            // why the word rather than the sentence decides it.
            //
            // Withheld, not disabled: the pane's standing convention for a verb
            // whose target cannot accept it (the `reveal` and create controls
            // below), and the reason is not lost by hiding it — the release cell
            // on this very row draws the word and speaks Rust's sentence for it,
            // which is a better explanation than a disabled button's tooltip.
            ...(entry.sync.status === "materialized" &&
            !(releaseHold !== null && FILES_RELEASE_REFUSED_HOLDS.includes(releaseHold))
              ? [
                  {
                    id: "release",
                    label: FILES_RELEASE_LABEL,
                    icon: Eraser,
                    onSelect: () =>
                      runRowVerb(node, () => syncReleaseEntry(node.profileId, entry.relativePath)),
                  },
                ]
              : []),
            // **Pin only ever sends `true`, and that is not an oversight.**
            // Nothing on the wire says whether a path is pinned — the row learns
            // it as Rust's own word in `release.hold` — so a toggle could not tell
            // the person which way it was about to go, and a control whose effect
            // depends on a fact it cannot show is worse than no control. Pin is
            // idempotent in Rust, so pressing it twice is pressing it once, and
            // `keeper-syncd unpin` is the door back out.
            //
            // Deliberately NOT gated by the release words above: a pinned row
            // pressing Pin is a no-op rather than a refusal, and the rows whose
            // folder keeps content are exactly the rows someone wants to mark.
            ...(entry.sync.status === "materialized"
              ? [
                  {
                    id: "pin",
                    label: FILES_PIN_LABEL,
                    icon: Pin,
                    onSelect: () =>
                      runRowVerb(node, () =>
                        syncPinEntry(node.profileId, entry.relativePath, true),
                      ),
                  },
                ]
              : []),
            // Transcription reads the bytes, so it sits with the state verbs'
            // side of the list rather than ahead of Fetch: a pointer row is not
            // `transcribable` (Rust says so), and a fetched one still promotes
            // Open first. Open transcript reads a file that already exists, so
            // it needs no models and is offered wherever one is.
            ...(canTranscribe && entry.transcribable
              ? [
                  {
                    id: "transcribe",
                    // Where a transcript exists the verb replaces it, and asks
                    // first: the corrections in it are about to go.
                    label: rowJobRunning
                      ? transcriptionShortLine(rowJob)
                      : entry.transcript
                        ? `${TRANSCRIBE_AGAIN_LABEL}…`
                        : "Transcribe",
                    icon: AudioLines,
                    disabled: rowJobRunning,
                    ring: rowJobRunning ? rowJob.fraction : undefined,
                    onSelect: () => {
                      // The new transcript's row (and this row's Open transcript)
                      // only exist once the listing is read again.
                      const reread = () => {
                        load(
                          node.profileId,
                          nodeKeySubpath(node.parentKey ?? nodeKey(node.profileId, "")),
                        );
                        if (node.isFolder) load(node.profileId, nodeKeySubpath(node.key));
                      };
                      if (entry.transcript) {
                        setReplacing({ path: entry.absolutePath, reread });
                        return;
                      }
                      setTranscriptionPath(entry.absolutePath);
                      void startTranscription(entry.absolutePath, reread);
                    },
                  },
                ]
              : []),
            ...(entry.transcript
              ? [
                  {
                    id: "open-transcript",
                    label: "Open transcript",
                    icon: AudioLines,
                    onSelect: () => setTranscriptPath(entry.transcript),
                  },
                ]
              : []),
            // `FolderSearch` and not `FolderOpen`, which is the glyph
            // `properties-panel` gives this same verb. There the glyph decorates
            // a menu item that also spells the words; here it IS the control, on
            // a row whose own leading glyph is `FolderOpen` for every expanded
            // folder in the tree — two identical marks in one row read as one
            // mark drawn twice, which is half of what the owner photographed.
            ...(canReveal
              ? [
                  {
                    id: "reveal",
                    label: FILES_REVEAL_LABEL,
                    icon: FolderSearch,
                    onSelect: () => {
                      void revealPath(entry.absolutePath).catch(
                        sayFailure("files.reveal", "keeper couldn't reveal the file."),
                      );
                    },
                  },
                ]
              : []),
            {
              id: "copy",
              // The confirmation is the label and the glyph together, because the
              // control has no words on it to change: a tick says the press
              // landed, and the name says so to everyone who cannot see it.
              label: copied === entry.absolutePath ? FILES_COPIED_LABEL : FILES_COPY_PATH_LABEL,
              icon: copied === entry.absolutePath ? Check : Copy,
              onSelect: () => copyPath(entry.absolutePath),
            },
          ];
    // How this row spends what it has left: which of its two yielding cells are
    // painted, and what the verb cluster gets afterwards. One call, declared
    // AFTER `actions` because the date's gate asks how many verbs this row has —
    // see {@link filesRowCellPlan} for the stated order and for why the release
    // cell is charged ahead of the verbs and the date behind them.
    //
    // The two `!== ""` tests are the same ones the cells themselves make, so a
    // row is never charged for a cell it does not render.
    const plan = filesRowCellPlan({
      column: treeWidth,
      level: node.level,
      actions: actions.length,
      release: releaseShort !== "",
      modified: modified !== "",
    });
    // How many of them are on the row, as against only in its menu. The note
    // header's own policy, applied to a narrower row: a PREFIX of the list, so a
    // verb is out here only if everything above it is, and the cluster never
    // reorders itself as the seam is dragged.
    //
    // Every promoted control is charged its own gap, which over-reserves the last
    // one by 4px — the group is the row's final child, so there is nothing to its
    // right. Four pixels in the name's favour is the safe direction.
    //
    // The yielding cells' pixels have already come off `plan.actions`, and off
    // nothing at all when neither is drawn: `filesRowActionsBudget` reserves the
    // cells every row has, and these two are the ones a row can decline.
    // Charging them in the reserve instead would take them from the only
    // flexible child there is — the name — which is the floor
    // {@link FILES_NAME_FLOOR_PX} exists to hold.
    const promoted = planPriorityActions({
      available: plan.actions,
      reserved: 0,
      widths: actions.map(() => FILES_ROW_ACTION_PX),
      gap: FILES_ROW_GAP_PX,
    });
    const row = (
      <div
        ref={(element) => {
          if (element === null) {
            rowRefs.current.delete(node.key);
          } else {
            rowRefs.current.set(node.key, element);
          }
        }}
        role="treeitem"
        tabIndex={active ? 0 : -1}
        aria-level={node.level}
        aria-expanded={node.isFolder ? node.open : undefined}
        aria-label={node.name}
        // Story 45.3: the selection is a fact about the row, so it is on the
        // row rather than a class the assistive layer cannot see. Every node
        // carries it — a tree that marked only the selected rows would leave a
        // screen reader unable to say "not selected" about the others.
        aria-selected={selected.has(node.key)}
        // These facts DESCRIBE the row; none is part of its name (Story 44.11,
        // Story 45.5). A tree row's name is the folder — that is what a person
        // navigating by first letter is matching against, and folding a count,
        // a size and a vault marker into it would make "Vault" stop being the
        // row called Vault. The description is where supplementary facts
        // belong, and `aria-label` would otherwise swallow all three: it
        // replaces the subtree's contribution to the name, so anything rendered
        // only as a child would be visible and unspeakable.
        aria-describedby={describedBy}
        data-testid={`${FILES_ROW_TESTID}-${entry === null ? node.profileId : node.subpath}`}
        onKeyDown={(event) => onRowKeyDown(event, node)}
        onFocus={() => setRememberedKey(node.key)}
        onClick={(event) => handleRowClick(event, node)}
        onDoubleClick={(event) => handleRowDoubleClick(event, node)}
        // Story 46.13: the phone tier's way into the very same menu the
        // right-click opens — a ≥500ms stationary press dispatches the synthetic
        // `contextmenu` the Radix trigger below is already listening for. Spread
        // only on a row that HAS a menu — which is now every row with an entry,
        // folders included, because the menu is where the verbs the row is too
        // narrow to show have gone. A profile root still has none, so a long
        // press on one is not swallowed by the click suppressor for a menu that
        // never opens. Off the phone tier every one of these is a no-op.
        {...(entry === null ? {} : longPress)}
        className={cn(
          "flex items-center gap-1 rounded-sm px-2 py-1 hover:bg-accent/50 focus-visible:outline-2 focus-visible:outline-ring",
          selected.has(node.key) && "bg-accent",
        )}
        style={{
          paddingInlineStart: `${filesRowIndent(node.level)}px`,
        }}
      >
        <RowName name={node.name} tabIndex={actionTabIndex}>
          {(nameRef) =>
            node.isFolder ? (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                tabIndex={-1}
                className={cn(
                  "h-6 min-w-0 flex-1 justify-start gap-1 px-1",
                  entry === null ? "font-medium" : "font-normal",
                )}
                onClick={() => toggle(node.profileId, node.subpath)}
              >
                {node.open ? (
                  <ChevronDown className="size-3.5 shrink-0" aria-hidden="true" />
                ) : (
                  <ChevronRight className="size-3.5 shrink-0" aria-hidden="true" />
                )}
                <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span ref={nameRef} className="truncate text-sm">
                  {node.name}
                </span>
              </Button>
            ) : (
              <span className="flex min-w-0 flex-1 items-center gap-1 px-1">
                {/* The chevron column is held open for a file so names line up with
                the folders beside them rather than stepping left. */}
                <span className="size-3.5 shrink-0" aria-hidden="true" />
                <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span ref={nameRef} className="truncate text-sm">
                  {node.name}
                </span>
              </span>
            )
          }
        </RowName>
        {/* What a role-carrying folder IS, for anyone who cannot see the glyph
            (Story 45.5). The icon alone answers "which of these forty folders
            is my vault" only for a sighted reader; this is the same answer for
            everyone else, and it is `sr-only` rather than visible because the
            glyph is already the visible form of it. */}
        {role !== null && (
          <span id={roleId} data-slot={FILES_ROLE_SLOT} className="sr-only">
            {FOLDER_ROLE_TITLE[role]}
          </span>
        )}
        {/* How many entries this open folder holds (Story 44.11, FR-166).
            The listing's own count, not the number of rows the window mounted
            under it — the tree is virtualised (Story 44.10), so what is in the
            DOM below this row is a screenful whatever the folder holds. */}
        {node.count !== null && (
          <span
            id={countId}
            data-slot={FILES_COUNT_SLOT}
            // Mono, because this is a column: the counts are read down the tree
            // against each other, and they only line up if a 1 is as wide as a 7.
            className="shrink-0 font-mono text-muted-foreground text-xs"
          >
            {node.count}
          </span>
        )}
        {/* How big this file is (Story 45.5, FR-178).
            The label is Rust's — `keeper_core::size::format_file_size`, decimal
            — so this pane, a note embed and the unknown viewer cannot come to
            print different numbers for the same bytes. Nothing here divides
            anything.

            A DIRECTORY HAS NO `size` AND SO RENDERS NOTHING. Not "0 B", not a
            dash: a folder showing a zero is a false claim about every folder
            that has anything in it, and the absence is carried as a `null` on
            the wire precisely so this cell cannot accidentally say it. */}
        {entry?.size != null && (
          <span
            id={sizeId}
            data-slot={FILES_SIZE_SLOT}
            title={`${entry.size.bytes} bytes. ${FILES_SIZE_BASE_NOTE}`}
            // A column of sizes, set in the register's face for the same reason
            // the count above it is.
            className="shrink-0 font-mono text-muted-foreground text-xs"
          >
            {entry.size.label}
          </span>
        )}
        {/* What is beneath this folder and not here (Story 69.1, AD-219).

            Where a file's size goes, because on a folder row that place is
            empty and this is the same kind of fact: how much of this row is
            bytes somewhere else. Zero renders nothing — see
            {@link filesNotFetchedSentence} for why a zero on every folder
            would hide the one that matters. */}
        {entry != null && entry.virtualChildren > 0 && (
          <span
            data-slot={FILES_NOT_FETCHED_SLOT}
            title={`${entry.virtualBytes} bytes are not on this device. ${FILES_SIZE_BASE_NOTE}`}
            className="shrink-0 font-mono text-muted-foreground text-xs"
          >
            {filesNotFetchedSentence(
              entry.virtualChildren,
              entry.virtualBytes > 0 ? formatFileSize(entry.virtualBytes) : null,
            )}
          </span>
        )}
        {/* When this file was last written (Story 56.7, FR-340).

            One line, `shrink-0`, and the session tree's own age classes — the
            two surfaces show the same fact about the same files, and a second
            geometry for it is a second thing to keep aligned. No tooltip, for
            the same reason: `formatDraftAge` is already absolute beyond a day,
            and `Intl` called here would be a second spelling of a date this
            codebase converts in one place — a second chance for two surfaces to
            disagree about one file's mtime. The session tree's age cell has none
            either.

            `modified !== ""` is the test that DECIDES that there is a date at
            all, and it is the same one `describedBy` above made, so the cell and
            its id can never disagree. `plan.modified` decides only whether it is
            PAINTED: the narrow row keeps the same element with the same id and
            the same slot and hides it from the eye alone, because the row that
            has no room for a date is still a row that can say what it is. */}
        {modified !== "" && (
          <span
            id={mtimeId}
            data-slot={FILES_MTIME_SLOT}
            className={
              plan.modified
                ? "figures w-16 shrink-0 text-right text-muted-foreground text-xs"
                : "sr-only"
            }
          >
            {modified}
          </span>
        )}
        {/* How long this content will still be here, or Rust's word for why it is
            on no clock at all (Story 56.9, FR-343).

            `figures` — tabular numerals — because this figure TICKS: a
            proportional `1` and `7` would make the cell change width once a
            second and shove the sync mark beside it about. `undo-send-pill`'s
            countdown sets its numerals the same way for the same reason.

            The eye gets the short form and a reader gets a phrase that stands on
            its own, which is why the figure is `aria-hidden` and the words are
            `sr-only`: "23 hr", read out in a list of one row's facts, says
            nothing at all. Rust's whole sentence is the `title` — the size cell's
            own idiom on this row — because it is the only place the caveat fits
            that a deadline reaching zero means ELIGIBLE and not gone.

            **There is deliberately no `aria-live` region here.** The rule that a
            per-second tick must never announce itself is met by having nothing to
            announce from: the Files tree is a windowed list of hundreds of rows,
            so a live region per counting row would announce on every scroll,
            which is worse than the per-second announcement the rule exists to
            prevent. The fact is spoken ON DEMAND through the row's
            `aria-describedby`, exactly as its size, its count and its date
            already are.

            **And there is deliberately no animation.** No `animate-` class, no
            `transition-`, no ring and no spinner — so `motion-reduce` needs no
            branch here and the countdown reads as plain text under any motion
            preference. A test asserts the absence, which is the mechanical form
            of that rule.

            `releaseShort !== ""` DECIDES that there is a standing to show at all,
            and it is the same test `describedBy` and the width plan both made.
            `plan.release` decides only whether it is PAINTED. */}
        {release !== null && releaseShort !== "" && (
          <span
            id={releaseId}
            data-slot={FILES_RELEASE_SLOT}
            title={release.detail}
            className={
              plan.release
                ? "figures w-16 shrink-0 text-right text-muted-foreground text-xs"
                : "sr-only"
            }
          >
            <span aria-hidden="true">{releaseShort}</span>
            <span className="sr-only">{releaseSpoken}</span>
          </span>
        )}
        {/* Between the name and the actions: what this file's sync state is.
        Never focusable — see {@link SyncStatusMark}. A profile root has no
        entry of its own and takes no mark; its children answer for themselves.

        The `id` is what puts the mark's sentence in the row's `aria-describedby`
        (story 56.14). Without it the mark's accessible name was reachable only by
        a reader who had already navigated INTO the row's subtree, which the row's
        own `aria-label` is there to make unnecessary. */}
        {entry !== null && <SyncStatusMark id={syncId} sync={entry.sync} />}
        {/* Create a file here (Story 45.3, FR-176, AD-89).

            On an OPEN folder only, because the answer to "may keeper write in
            here" is the folder's own listing and a closed folder has none — and
            because a person creating a file in a folder they are not looking
            into is a person about to be surprised by where it went.

            Absent rather than disabled when the location is not writable: the
            listing's `write.reason` says why, and a disabled button with no
            sentence beside it is the failure this whole field exists to
            prevent. */}
        {node.open && (listings.get(node.key)?.write.writable ?? false) && (
          <Button
            type="button"
            variant="ghost"
            size="xs"
            tabIndex={actionTabIndex}
            className="shrink-0"
            onClick={() => {
              setWriteError(null);
              setCreateName("");
              setCreatingIn(node.key);
            }}
          >
            {FILES_NEW_FILE_LABEL}
          </Button>
        )}
        {/* The verbs this row is wide enough to show (see `promoted`).

            Icons, not words. Three text buttons — `Open`, `Reveal in Finder`,
            `Copy path` — were about 250px of a 360px column, so the name they
            sat beside was squeezed to roughly 30px on every file row in the
            tree. The word is gone from the surface and from nowhere else: it is
            still the accessible name and still the pointer's tooltip, and it is
            still spelled in full in the row's menu, which is where a reader goes
            to find out what a row can do. Story 48.9's treatment, applied to the
            one cluster it did not reach.

            An empty cluster is not rendered at all rather than rendered empty:
            at the column's 220px floor nothing promotes, and a `flex` box with
            no children still spends the row's gap. */}
        {actions.length > 0 && promoted > 0 && (
          <span className="flex shrink-0 items-center gap-1">
            {actions
              .slice(0, promoted)
              .map(({ id, label, icon: Icon, onSelect, disabled, ring }) => (
                <IconHint key={id} label={label}>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    tabIndex={actionTabIndex}
                    disabled={disabled}
                    // The whole visible word as the name rather than a description of
                    // it, so speech input can ask for what the menu spells even
                    // though the eye reads a picture (WCAG 2.5.3).
                    aria-label={label}
                    onClick={onSelect}
                    className={ring === undefined ? undefined : "relative"}
                  >
                    <Icon aria-hidden="true" />
                    {ring !== undefined && <TranscriptionProgressRing fraction={ring} />}
                  </Button>
                </IconHint>
              ))}
          </span>
        )}
      </div>
    );
    // A profile root has no verbs, so it gets no menu: an empty menu offered on
    // a right-click is worse than the native one it suppressed.
    if (actions.length === 0) {
      return row;
    }
    // Story 46.13, FR-215, UX-DR77. The house pattern, verbatim: one Radix
    // `ContextMenu` whose trigger is the row itself (`asChild`, so the DOM the
    // tree and the virtualiser see is unchanged), paired with `useLongPress` for
    // the phone tier — the same construction as `chat-row`, `favorites-section`,
    // `networks-group` and `pins-strip`. Not a fifth idiom.
    //
    // The first three items are the three verbs the pane already had and only
    // ever named one of: a single click replaced the active panel, a double click
    // opened a second one, and the row's button left keeper. Two of those were
    // undiscoverable and the third was called `Open`. The menu is where a reader
    // finds out that this row does three different things, so the wording is the
    // deliverable and the menu is the surface that carries it.
    //
    // **Reveal in Finder and Copy path are down here too, and this menu is now on
    // folder rows as well.** The row shows as many of its verbs as it has pixels
    // for and no more, so the menu has to hold ALL of them or a narrow column
    // would make one unreachable — and a folder, which never had a menu because
    // it is not a panel target, is exactly the row whose two verbs would go
    // missing first. The list does not change with the column's width: a menu
    // whose contents moved as the seam was dragged would be unlearnable, and a
    // verb that is also one click away is not a verb worth hiding.
    //
    // The rules separate what happens in this window from what leaves it and then
    // from what only names the file: each one is the sentence "and now something
    // different".
    return (
      <ContextMenu>
        <ContextMenuTrigger asChild>{row}</ContextMenuTrigger>
        <ContextMenuContent>
          {target !== null && (
            <>
              <ContextMenuItem onSelect={() => panelsStore.getState().setActiveTarget(target)}>
                {FILES_OPEN_HERE_LABEL}
              </ContextMenuItem>
              <ContextMenuItem onSelect={() => panelsStore.getState().openPanel(target)}>
                {FILES_OPEN_BESIDE_LABEL}
              </ContextMenuItem>
              <ContextMenuSeparator />
            </>
          )}
          {/* A verb carrying narrower answers is a SUBMENU on the same item, and
              this is `chat-row.tsx`'s construction — `ContextMenuSub` /
              `SubTrigger` / `SubContent`, the shipped idiom for exactly this
              shape — rather than a fifth one invented here. Every other verb
              renders precisely as it did before story 56.17, which is what keeps
              the item list, its order and its wording unchanged on every row that
              gained nothing.

              **A modal was refused.** The row's verbs are one typed
              `FilesRowAction[]` feeding two surfaces, and a dialog would need a
              third: its own focus trap, its own dismissal and its own place for a
              refusal to land — while the pane already has one `role="alert"` sink
              that every verb's rejection reaches. The choice belongs at the click
              that raised the question. */}
          {actions.map((action) =>
            action.options === undefined ? (
              <ContextMenuItem
                key={action.id}
                onSelect={action.onSelect}
                disabled={action.disabled}
              >
                {action.label}
              </ContextMenuItem>
            ) : (
              <ContextMenuSub key={action.id}>
                <ContextMenuSubTrigger>{action.label}</ContextMenuSubTrigger>
                <ContextMenuSubContent>
                  {action.options.map((option) => (
                    <ContextMenuItem key={option.id} onSelect={option.onSelect}>
                      {option.label}
                    </ContextMenuItem>
                  ))}
                </ContextMenuSubContent>
              </ContextMenuSub>
            ),
          )}
        </ContextMenuContent>
      </ContextMenu>
    );
  };

  /** The inline name field, rendered where the file will land. */
  const renderCreate = (row: TreeCreateRow) => (
    <div
      className="flex items-center gap-2 px-2 py-1"
      style={{ paddingInlineStart: `${(row.level - 1) * 16 + 8}px` }}
    >
      <input
        // Autofocused because the row exists only in response to pressing New
        // file: the next thing the person does is type, and a field they have
        // to click first is a field that reads as decoration.
        // biome-ignore lint/a11y/noAutofocus: the row is created by the gesture that asks for it
        autoFocus
        {...NO_TEXT_SUBSTITUTION}
        aria-label={FILES_NEW_FILE_NAME_LABEL}
        value={createName}
        onChange={(event) => setCreateName(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            createFile(row.profileId, row.subpath);
          } else if (event.key === "Escape") {
            event.preventDefault();
            setCreatingIn(null);
            setWriteError(null);
          }
        }}
        className="h-6 min-w-0 flex-1 rounded-sm border border-border bg-background px-2 text-sm"
      />
      <Button
        type="button"
        variant="outline"
        size="xs"
        onClick={() => createFile(row.profileId, row.subpath)}
      >
        {FILES_CREATE_LABEL}
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="xs"
        onClick={() => {
          setCreatingIn(null);
          setWriteError(null);
        }}
      >
        {FILES_CANCEL_LABEL}
      </Button>
    </div>
  );

  // Folded, the tree is its strip and the control that brings it back, and
  // nothing else is mounted (Story 48.1). An early return rather than a
  // conditional around the body, for the reason `PanelFrame` unmounts a folded
  // panel's body: the tree's rows, its virtualiser and its overflow probes are
  // exactly the cost the person reclaimed by folding it. Every hook above this
  // line still runs, so the tree store stays current and unfolding shows what
  // happened while it was away rather than a fresh scan.
  if (tree.folded) {
    return (
      <>
        <section {...tree.rootProps} className={FILES_COLUMN_CLASS}>
          {tree.chrome}
        </section>
        {tree.seam}
      </>
    );
  }

  return (
    <>
      <section {...tree.rootProps} className={FILES_COLUMN_CLASS}>
        {tree.chrome}
        {canTranscribe && transcriptionPath && (
          <div className="p-2">
            <TranscriptionJob path={transcriptionPath} onOpen={setTranscriptPath} />
          </div>
        )}
        <TranscriptDialog path={transcriptPath} onClose={() => setTranscriptPath(null)} />
        <TranscribeAgainDialog
          open={replacing !== null}
          onClose={() => setReplacing(null)}
          onConfirm={() => {
            if (!replacing) return;
            setTranscriptionPath(replacing.path);
            void startTranscription(replacing.path, replacing.reread, true);
          }}
        />
        {/* The heading used to sit here, over the sentence. It is one row up
            now: every foldable surface names itself in its fold row (Story
            48.3), and this pane was the only one that already had a name to
            move. What is left is the sentence and the selection's actions.

            **STACKED, and that is the whole repair.** The sentence and the
            action cluster used to be siblings in one `justify-between` row in
            which every control was `shrink-0`. The prose was therefore the only
            child that could give ground, so the flex algorithm gave it exactly
            its min-content width — the longest single word — and the owner
            photographed a paragraph running ONE WORD PER LINE down the pane
            while the buttons beside it kept their full width. It is the same
            defect the file rows had one level down, from the same cause.

            A paragraph that can only be read a word at a time is not a smaller
            version of itself, so the fix is not a better squeeze: it is to stop
            asking the prose to share a line. The actions take a row of their
            own and the sentence takes the column's full width, at EVERY width.
            One shape, no measured breakpoint, no `ResizeObserver` — nothing
            here can reflow differently on a machine whose font disagrees, and
            nothing moves as the seam is dragged.

            The action row's floor is arithmetic a reader can check: three 32px
            squares and two 8px gaps is 112px, the count badge is a figure in a
            chip, and the narrowest this column may be is 220px less the 48px
            `px-6` spends — 172. The prose below wraps into whatever is left,
            which is what a paragraph is for. */}
        <header className="flex shrink-0 flex-col gap-2 border-border border-b px-6 py-4">
          <div className="flex items-center justify-end gap-2">
            {/* What a folder-level Fetch is doing right now (Story 69.1,
              AD-219). The header, not the row: the loop walks the folder's
              children and the row it started from is the one thing on screen
              that does not move, so a line under it would jump with every
              request. `role="status"` for the selection count's reason — the
              text changes under the reader's own press. */}
            {fetching !== null && (
              <span
                role="status"
                data-testid={FILES_FETCHING_TESTID}
                className="mr-auto truncate text-muted-foreground text-xs"
              >
                {fetching}
              </span>
            )}
            {/* Delete acts on the SELECTION, which is why the count lives here
              rather than a Delete button living on every row (Story 45.3).
              A per-row button cannot answer "and the other four", and the
              confirmation's whole job is answering exactly that.

              Present only when something is selected that keeper may delete —
              a selection of read-only files offers no Delete, and each of those
              rows already carries its own reason. */}
            {deletable.length > 0 && (
              <>
                {/* A COUNT, not a sentence beside buttons — the app's own chip,
                  the way the nav rail counts pending approvals and a chat row
                  counts mentions: the figure is what is drawn, the words are
                  what is announced. It was `1 item selected` set as running
                  text, about 90px of a 172px row, and it is the second thing
                  that made this header impossible to lay out.

                  `role="status"`, which is what `RecordingsPane` gives its own
                  count, and it earns the live region here: the number changes
                  under the reader's own clicks. It is also what makes the name
                  reachable at all — an `aria-label` on a role-less `span` is
                  the trap `phone-inbox-header` already fell into once. */}
                <Badge
                  variant="secondary"
                  role="status"
                  data-testid={FILES_SELECTED_TESTID}
                  aria-label={filesSelectionSentence(deletable.length)}
                  title={filesSelectionSentence(deletable.length)}
                  className="figures mr-auto"
                >
                  {deletable.length}
                </Badge>
                {/* Still `destructive`, which since the palette pass is a red
                  label and a red hairline rather than a tint — so the one verb
                  in this row that cannot be undone still reads as itself with
                  its word taken off. */}
                <IconHint label={FILES_DELETE_LABEL}>
                  <Button
                    type="button"
                    variant="destructive"
                    size="icon-sm"
                    aria-label={FILES_DELETE_LABEL}
                    className="shrink-0"
                    onClick={() => requestDelete(deletable)}
                  >
                    <Trash2 aria-hidden="true" />
                  </Button>
                </IconHint>
              </>
            )}
            {/* Story 45.13's entry point, on the SAME selection Delete acts on
              (Story 45.3) — there is one selection model in this pane and this
              does not add a second. Offered whenever files are selected and a
              vault is open, and never for a selection of only folders: a note
              embeds a file, and there is no element for a directory.

              Deliberately not gated on `write.writable`. That flag answers "may
              keeper change this file", and attaching changes the NOTE, not the
              file — a read-only PDF on a paused drive is a perfectly good thing
              to put in a note.

              `Paperclip` is the app's attach glyph — the composer's and
              `AttachFileButton`'s — rather than `NotebookPen`, which this very
              pane already draws on every notes-vault folder in the tree below.
              A mark that means "vault" in the body cannot also mean "attach" in
              the header. */}
            {attachablePaths.length > 0 && activeVaultId !== null && (
              <IconHint label={ATTACH_TO_NOTE_LABEL}>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={ATTACH_TO_NOTE_LABEL}
                  className="shrink-0"
                  onClick={() => setAttaching(true)}
                >
                  <Paperclip aria-hidden="true" />
                </Button>
              </IconHint>
            )}
            {/* `RefreshCw` is the glyph the folded rail already spends on this
              same verb (see `tree`'s rail above). One control, one mark,
              whichever side of the fold it is drawn on. */}
            <IconHint label={FILES_REFRESH_LABEL}>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={FILES_REFRESH_LABEL}
                className="shrink-0"
                onClick={refresh}
              >
                <RefreshCw aria-hidden="true" />
              </Button>
            </IconHint>
          </div>
          <p className="text-muted-foreground text-sm">{FILES_PANE_SUBTITLE}</p>
        </header>

        {/* Rust's sentence for a write that was refused or only partly done.
          `role="alert"` because it is the answer to something the person just
          did, and it appears where they did it rather than in a toast that has
          gone by the time they look up. */}
        {writeError !== null && (
          <Alert variant="destructive" className="mx-4 mt-3 w-auto">
            <AlertDescription data-testid={FILES_WRITE_ERROR_TESTID} role="alert">
              {writeError}
            </AlertDescription>
          </Alert>
        )}

        <div {...list.viewportProps} className="min-h-0 flex-1 overflow-y-auto">
          <div className="px-4 py-3">
            {emptySentence !== null ? (
              <Alert>
                <AlertDescription>{emptySentence}</AlertDescription>
              </Alert>
            ) : (
              <div
                ref={attachTree}
                aria-label={FILES_TREE_LABEL}
                aria-multiselectable="true"
                role="tree"
                className="relative w-full"
                style={{ height: `${list.totalSize}px` }}
              >
                {list.rows.map((item) => {
                  const row = rows[item.index];
                  if (row === undefined) {
                    return null;
                  }
                  return (
                    // Presentational, so the tree still owns its `treeitem`s
                    // directly: the window needs a box to position, and a box
                    // between a tree and its items is a box with no role.
                    <div key={row.key} role="presentation" {...list.rowProps(item)}>
                      {row.kind === "node" && renderNode(row)}
                      {row.kind === "create" && renderCreate(row)}
                      {row.kind === "note" && (
                        <p
                          data-testid={row.plain === true ? undefined : FILES_STATE_DETAIL_TESTID}
                          data-state={row.state ?? undefined}
                          className={cn(
                            "px-2 py-1 text-sm",
                            row.state === null && row.text !== FILES_READING_SENTENCE
                              ? "text-destructive"
                              : "text-muted-foreground",
                          )}
                          style={{ paddingInlineStart: `${(row.level - 1) * 16 + 8}px` }}
                        >
                          {row.text}
                        </p>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
          {readOnlyRoots !== null && readOnlyRoots.length > 0 && (
            <div className="px-4 pb-3">
              <ReadOnlyRootsSection roots={readOnlyRoots} />
            </div>
          )}
        </div>

        {/* The confirmation, and every word in it is Rust's (Story 45.3,
          UX-DR66). `question` names the one file or counts the many,
          `consequence` says whether they sync, `recovery` says a copy is kept,
          and `refusals` names anything keeper will not touch. Nothing here
          paraphrases: a confirmation composed in TypeScript from a count and a
          glyph would be a second reading of the engine's answer, in the one
          place a wrong reading costs a file. */}
        <AlertDialog open={pending !== null} onOpenChange={(open) => !open && setPending(null)}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>{pending?.plan.question}</AlertDialogTitle>
              <AlertDialogDescription data-testid={FILES_CONFIRM_TESTID}>
                {pending?.plan.consequence} {pending?.plan.recovery}
              </AlertDialogDescription>
            </AlertDialogHeader>
            {pending !== null && pending.plan.files.length > 1 && (
              <ul className="max-h-40 overflow-y-auto text-muted-foreground text-sm">
                {pending.plan.files.map((file) => (
                  <li key={file}>{file}</li>
                ))}
              </ul>
            )}
            {pending !== null && pending.plan.refusals.length > 0 && (
              <ul className="text-destructive text-sm">
                {pending.plan.refusals.map((refusal) => (
                  <li key={refusal.relativePath}>{refusal.reason}</li>
                ))}
              </ul>
            )}
            <AlertDialogFooter>
              <AlertDialogCancel>{FILES_CANCEL_LABEL}</AlertDialogCancel>
              {/* Absent, not disabled, when there is nothing left to delete: the
                refusals above already say why, and a greyed-out Delete invites
                a second click at the one thing that will not happen. */}
              {pending !== null && pending.plan.files.length > 0 && (
                <AlertDialogAction variant="destructive" onClick={confirmDelete}>
                  {FILES_DELETE_LABEL}
                </AlertDialogAction>
              )}
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>

        {/* Story 45.13. Mounted only while open, like the create row: it holds
          a search and an outcome that belong to one gesture, and a person who
          closed it and selected different files must not find the old sentence
          waiting for them. */}
        {attaching && activeVaultId !== null && (
          <AttachToNoteDialog
            vaultId={activeVaultId}
            sources={attachablePaths}
            onClose={() => setAttaching(false)}
          />
        )}
      </section>
      {tree.seam}
    </>
  );
}
