/**
 * The Notes primary view (Epic 37, Story 37.1, UX-DR36, UX-DR37, UX-DR41).
 *
 * Three columns in the frame keeper already has: a scope column, the note list,
 * and the editor. Notes is a top-level view inside the existing frame, not a
 * second app, which is why this adds no layout model and no navigation model of
 * its own — the pane the eye already uses for "the list of things" holds notes,
 * and the pane it uses for "the thing" holds the editor.
 *
 * The scope column lives here rather than in `sidebar-pane.tsx` because the app
 * sidebar is global: it carries the same rows in every view, and folding a
 * per-view tree into it would make a global control's contents depend on which
 * view happens to be open. So the column renders at the head of this surface,
 * with the account switcher's affordance for the vault row (UX-DR36) and the
 * sidebar's own type scale for everything below it.
 *
 * **Every row in the scope column is a filter, never a navigation** (UX-DR41).
 * Selecting a tag, a space, a folder or a different vault changes what pane 2
 * lists and leaves pane 3 alone. Two consequences are implemented rather than
 * hoped for:
 *
 *   - A filter that excludes the open note does NOT close it. The editor keeps
 *     the note; the list simply stops carrying its row.
 *   - Switching vault does not close it either. The open note is remembered with
 *     the vault it belongs to, so pane 3 shows nothing while you are over in
 *     another vault and the note is still open when you come back. A vault
 *     switch is a filter that happens to be wide.
 *
 * **Every row in the column is a space, a tag or a folder** (Story 44.3,
 * AD-79). There is no fixed rail above them: Inbox, Journal, Pinned and
 * Recordings are seeded notes under `spaces/`, listed by {@link SpaceList} with
 * every other space, editable and deleteable like every other space. Today is
 * gone (AD-80) — it never filtered anything, and opening today's journal entry
 * is still `⌘⌥J`, the tray and the palette.
 *
 * **A note can be created from the column** (Story 44.6, FR-160). Two places,
 * and they mean different things: the button at the head of the column makes a
 * note in the vault, and the `+` on a space row makes a note *that space will
 * list* — which is a promise about where it turns up, so Rust reads the
 * space's query and gives the note the tags, folder and flags it needs. When it
 * cannot, the create still happens and the sentence Rust composed is shown
 * above the list. Nothing here parses a query; the surface sends a space id.
 */

import { FilterX, Folder, Layers, NotebookPen, NotebookText, Search, Tags } from "lucide-react";
import {
  type CSSProperties,
  Fragment,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useStore } from "zustand";
import { ShareSelection, type ViewPairing } from "@/components/context-view/share-selection";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { PanelStrip } from "@/components/layout/panel-strip";
import { type SurfaceRail, useSurfaceColumn } from "@/components/layout/surface-column";
import { NoteDeleteDialog } from "@/components/notes/note-delete-dialog";
import { NoteFilterBar, SAVE_UNION_REFUSED } from "@/components/notes/note-filter-bar";
import { NoteList } from "@/components/notes/note-list";
import { NotesAgentDock } from "@/components/notes/notes-agent-dock";
import {
  type NotesEmptyKind,
  NotesEmptyState,
  NotesNotRead,
} from "@/components/notes/notes-empty-state";
import { NotesRoom } from "@/components/notes/notes-room";
import { PhysicalTree } from "@/components/notes/physical-tree";
import { SpaceList } from "@/components/notes/space-list";
import { SpaceNamePopover } from "@/components/notes/space-name-popover";
import { TagTree } from "@/components/notes/tag-tree";
import { VaultSwitcher } from "@/components/notes/vault-switcher";
import { readCookies } from "@/components/ui/cookie-writer";
import {
  captureSpaceDraft,
  createNote,
  type SpaceSaveDraft,
  saveFilterAsSpace,
  useNotesActions,
} from "@/hooks/use-notes-actions";
import { useNotesChanges } from "@/hooks/use-notes-changes";
import { readChord } from "@/lib/chord";
import { countLabel, NOTES } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import type { NoteRailVaultVm, NoteRowVm, NoteSpaceVm } from "@/lib/ipc/client";
import { notesSubscribeSearch, notesUnsubscribeChanges } from "@/lib/ipc/client";
import { ALL_SPACE_ID } from "@/lib/notes/all-spaces";
import { STONE_BAR_PX } from "@/lib/places/stone-room";
import { viewIsUnderMap } from "@/lib/room/river-state";
import { useRoom } from "@/lib/room/room";
import { columnFoldStore } from "@/lib/stores/column-fold";
import { documentKey, notesEditorStore } from "@/lib/stores/notes-editor";
import {
  emptyFilterReason,
  hydrateHideServiceFiles,
  hydrateIncludePrivate,
  isFiltered,
  isScopeOnly,
  notesFiltersStore,
  persistHideServiceFiles,
  persistIncludePrivate,
  scopeLabel,
  scopeSpaces,
  useNotesFiltersStore,
} from "@/lib/stores/notes-filters";
import { notesListStore, useNotesListStore } from "@/lib/stores/notes-list";
import {
  hydrateNotesRailFold,
  type NotesRailGroup,
  notesRailFoldStore,
  useNotesRailFold,
} from "@/lib/stores/notes-rail-fold";
import { notesSearchStateStore } from "@/lib/stores/notes-search-state";
import {
  ensureNotesVaultsHydrated,
  useActiveVault,
  useNotesVaultsStore,
} from "@/lib/stores/notes-vaults";
import { activePanel, panelsStore, usePanelsStore } from "@/lib/stores/panels";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";

/** What a failed verb reads as when the rejection carries no message. */
const NOTES_ACTION_FAILED = "keeper could not do that to this note.";

/**
 * What the folded list column's way into the notes reads as, and the carrier of
 * the count while the list itself is unmounted. Not the column's own name —
 * "Expand note list" is the fold; this is the notes.
 */
export const NOTES_RAIL_LIST_LABEL = "Note list";

/** The name a saved space gets when it is promoted from the chip bar. */
export const UNTITLED_SPACE_NAME = "Untitled space";

/**
 * Test id for the line that says how many notes this lens holds (Story 44.11).
 * A slot rather than a text match, so a test asserts the NUMBER rather than
 * re-deriving the sentence the label module composes.
 */
export const NOTES_COUNT_SLOT = "notes-count";

/**
 * Test id for a sentence Rust composed about a create it could not fully
 * honour (Story 44.6). A slot rather than a text match, because the wording is
 * Rust's and asserting it here would put a second copy of the sentence in the
 * language that cannot produce it.
 */
export const NOTES_NOTICE_SLOT = "notes-create-notice";

/**
 * What an empty panel says on the Notes surface (Story 46.12).
 *
 * `PanelStrip`'s own default names the gesture that fills a panel in Files —
 * "Click a file to open it" — and beside a list of notes that is an instruction
 * to do something this surface does not offer. The sentence is the first thing
 * a fresh keeper shows on this tab, so it is the one place where naming the
 * wrong noun is most expensive.
 */
export const NOTES_PANEL_EMPTY_SENTENCE = "Nothing is open here yet. Click a note to open it.";

/** The host keys refs with documentKey(vaultId, noteId), including for combined lists. */
function NotesSelection({ pairing, rows }: { pairing: ViewPairing; rows: NoteRowVm[] }) {
  const documents = useStore(notesEditorStore, (state) => state.documents);
  const visible = rows.flatMap((row) => {
    const id = documentKey(row.vaultId, row.id);
    const doc = documents[id];
    if (
      !pairing.refs.has(id) ||
      row.unresolvedTarget ||
      row.conflict ||
      doc?.dirty ||
      doc?.pending ||
      doc?.gone ||
      doc?.saving
    )
      return [];
    return [{ id, label: row.title }];
  });
  return <ShareSelection surface="notes" pairing={pairing} rows={visible} />;
}

export function NotesPane({ pairing }: { pairing?: ViewPairing }) {
  const vaults = useNotesVaultsStore((s) => s.vaults);
  const vaultsError = useNotesVaultsStore((s) => s.error);
  const activeVaultId = useNotesVaultsStore((s) => s.activeVaultId);
  const activeVault = useActiveVault();
  const selectedVaultIds = useNotesFiltersStore((s) => s.vaultIds);
  const [railVaults, setRailVaults] = useState<NoteRailVaultVm[]>([]);
  const scope = useNotesFiltersStore((s) => s.scope);
  const tagTerms = useNotesFiltersStore((s) => s.tagTerms);
  const searchText = useNotesFiltersStore((s) => s.text);
  const agentOnly = useNotesFiltersStore((s) => s.agentOnly);
  const filtered = useNotesFiltersStore(isFiltered);
  // A string, so subscribing to it re-renders on value rather than on identity.
  const filterReason = useNotesFiltersStore(emptyFilterReason);
  const scopeOnly = useNotesFiltersStore(isScopeOnly);
  const searchNonce = useNotesFiltersStore((s) => s.searchNonce);
  const rows = useNotesListStore((s) => s.rows);
  const total = useNotesListStore((s) => s.total);
  const matched = useNotesListStore((s) => s.matched);
  const hidden = useNotesListStore((s) => s.hidden);
  const privateCount = useNotesListStore((s) => s.private);
  const count = `${countLabel(total, NOTES, { of: matched })}${hidden > 0 ? ` · ${hidden.toLocaleString()} hidden` : ""}${privateCount > 0 ? ` · ${privateCount.toLocaleString()} private` : ""}`;
  const loaded = useNotesListStore((s) => s.loaded);
  const searchError = useNotesListStore((s) => s.searchError);
  // Which rail sections are folded (Story 47.3). Read here so the folded
  // COLUMN's rail can open the section it names: unfolding the column into a
  // section the user left folded would be a control that lands you nowhere.
  const railGroups = useNotesRailFold((s) => s.groups);
  // The note this pane is showing: the active panel's target, when it is a note.
  const activeNote = usePanelsStore((s) => {
    const active = activePanel(s);
    return active.target?.kind === "note" ? active.target : null;
  });
  const actions = useNotesActions(activeVaultId);
  const searchRef = useRef<HTMLTextAreaElement | null>(null);
  const [naming, setNaming] = useState<{
    anchor: HTMLButtonElement;
    name: string;
    draft: SpaceSaveDraft;
  } | null>(null);
  const [savedSpace, setSavedSpace] = useState<{ vaultId: string; space: NoteSpaceVm } | null>(
    null,
  );
  // A verb's failure belongs to the surface that asked for it, so it is shown
  // here rather than swallowed or pushed into the read mirror.
  const [actionError, setActionError] = useState<string | null>(null);
  const [visibilityReady, setVisibilityReady] = useState(false);
  // What Rust had to say about a create that succeeded and still did not do
  // what was asked — a note in a space whose query no new note can satisfy.
  // Separate from `actionError` because it is not a failure: the note exists,
  // and rendering it as an error would send someone looking for a broken write.
  const [notices, setNotices] = useState<string[]>([]);
  // The row a confirmation is open for. The id alone, not the row: the list
  // re-streams constantly, and a held row object would keep a stale title on
  // screen while the dialog names what it is about to delete.
  const [deletingId, setDeletingId] = useState<{ id: string; vaultId: string } | null>(null);

  useEffect(() => {
    void ensureNotesVaultsHydrated();
  }, []);

  // Restore which rail sections were folded (Story 47.3). Here and not in
  // `AppShell`, unlike the chat sidebar's fold: Spaces, Tags and Files render
  // nowhere but this pane, and this pane is unmounted whenever another primary
  // view is showing. Idempotent, so the double-invoked development effect and
  // every later remount restore exactly once and never overwrite a fold the
  // user has changed since.
  useEffect(() => {
    hydrateNotesRailFold(readCookies());
  }, []);

  // The list mirror follows the active vault and the chip set; this is the only
  // thing in the view that reads or subscribes.
  useNotesChanges(activeVaultId, visibilityReady);

  useEffect(() => {
    let cancelled = false;
    void Promise.all([hydrateHideServiceFiles(), hydrateIncludePrivate()])
      .catch((error: unknown) => {
        logFailure("notes.hydrateVisibility")(error);
        if (!cancelled)
          setActionError(syncErrorMessage(error, "Could not restore service-file visibility."));
      })
      .finally(() => {
        if (!cancelled) setVisibilityReady(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (activeVaultId === null) return;
    let cancelled = false;
    let subscriptionId: string | null = null;
    void notesSubscribeSearch(activeVaultId, (vm) => {
      if (!cancelled && vm.vaultId === activeVaultId) notesSearchStateStore.getState().apply(vm);
    })
      .then((id) => {
        if (cancelled) void notesUnsubscribeChanges(id);
        else subscriptionId = id;
      })
      .catch((error: unknown) => {
        logFailure("notes.subscribeSearch")(error);
        if (!cancelled) setActionError(syncErrorMessage(error, "Search status is unavailable."));
      });
    return () => {
      cancelled = true;
      if (subscriptionId !== null) void notesUnsubscribeChanges(subscriptionId);
    };
  }, [activeVaultId]);

  // The palette's Open Note… and Search Notes both land here: the vault's one
  // find surface is the field, and routing both to it beats two entries that
  // pretend to be different surfaces.
  useEffect(() => {
    if (searchNonce > 0) {
      searchRef.current?.focus();
    }
  }, [searchNonce]);

  const report = useCallback((raw: unknown) => {
    setActionError(syncErrorMessage(raw, NOTES_ACTION_FAILED));
  }, []);

  const onHideServiceFilesChange = useCallback(
    (hidden: boolean) => {
      setActionError(null);
      void persistHideServiceFiles(hidden).catch(report);
    },
    [report],
  );

  /**
   * Make a note and open it (FR-160, Story 44.6).
   *
   * `spaceId` is `null` from the rail's own button — a note in the vault, which
   * the default list shows — and a space's id from that space's `+`. The
   * difference is Rust's to act on; this only says which.
   *
   * Rust's notices are adopted whatever they are, including the empty list, so
   * a second create clears the first one's sentence rather than leaving a
   * stale explanation over a note it is not about.
   */
  const onCreate = useCallback(
    (spaceId: string | null, vaultId?: string) => {
      setActionError(null);
      void createNote(spaceId, vaultId)
        .then((created) => setNotices(created?.notices ?? []))
        .catch(report);
    },
    [report],
  );

  // AD-271 narrows the no-dialog rule: a non-modal naming popover captures
  // this query once, and the acknowledged save refreshes the mounted rail.
  const onSaveAsSpace = useCallback(
    (trigger?: HTMLButtonElement) => {
      const anchor =
        trigger ?? document.querySelector<HTMLButtonElement>('button[aria-label="Save as space"]');
      // The button says why it is disabled; the chord has no button to say it,
      // so it says it here rather than doing nothing.
      if (scopeSpaces(scope).length > 1) {
        setActionError(SAVE_UNION_REFUSED);
        return;
      }
      const draft = captureSpaceDraft();
      if (anchor === null || draft === null) return;
      const parts = [
        scope.kind === "all" ? null : scopeLabel(scope),
        ...tagTerms.map((chip) => (chip.term === "exclude" ? `not ${chip.tag}` : chip.tag)),
        agentOnly ? "Changed by agent" : null,
        searchText.trim() === "" ? null : `"${searchText.trim()}"`,
      ].filter((part): part is string => part !== null && part !== "");
      const name = parts.length === 0 ? UNTITLED_SPACE_NAME : parts.join(" · ");
      setNaming({ anchor, name, draft });
    },
    [scope, tagTerms, agentOnly, searchText],
  );

  // Two chords are scoped to this view by being mounted with it — nothing else
  // mounts this listener, so neither can fire from another surface.
  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      const { mod, option } = readChord(event);
      // Under the list of places or the unfolded search nobody sees what it would do.
      if (!mod || option || viewIsUnderMap()) {
        return;
      }
      // Something closer to the keystroke already answered it — an open editor
      // taking `⌘F` for its own find (FR-267). This listener is on `window` and
      // so is always last; standing down is how a pane-wide chord yields to the
      // focused document without either side knowing the other exists.
      if (event.defaultPrevented) {
        return;
      }
      if (!event.shiftKey && event.key === "f") {
        event.preventDefault();
        searchRef.current?.focus();
        return;
      }
      if (event.shiftKey && event.key.toLowerCase() === "s") {
        event.preventDefault();
        onSaveAsSpace();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onSaveAsSpace]);

  /**
   * A row's own click: the active panel now shows this note (Story 45.1).
   *
   * Single click replaces, double click opens beside — AD-90's gesture pair,
   * the same one the Files tree uses, and deliberately not a second contract of
   * this pane's own. Before Story 46.12 there was no twin here at all, because
   * the model refused a second note panel; the store handles the interleaving
   * (a double click is always preceded by a real single click, and `openPanel`
   * puts back what that click displaced).
   */
  const openRow = useCallback((row: NoteRowVm) => {
    panelsStore.getState().setActiveTarget({
      kind: "note",
      vaultId: row.vaultId,
      noteId: row.id,
    });
  }, []);

  /** Double click: open this note BESIDE what is already open (Story 46.12). */
  const openRowBeside = useCallback((row: NoteRowVm) => {
    panelsStore.getState().openPanel({
      kind: "note",
      vaultId: row.vaultId,
      noteId: row.id,
    });
  }, []);

  const runVerb = useCallback(
    (row: NoteRowVm, verb: "e" | "p" | "u" | "r" | "d") => {
      // `d` is the one verb that does not act. It asks, and the confirmation
      // is what acts — so it is handled here rather than joining the chain of
      // actions below, where every other entry runs on the keystroke.
      if (verb === "d") {
        setDeletingId({ id: row.id, vaultId: row.vaultId });
        return;
      }
      const run =
        verb === "e"
          ? actions.archive
          : verb === "p"
            ? actions.pin
            : verb === "u"
              ? actions.markRead
              : actions.reveal;
      void run(row).catch(report);
    },
    [actions, report],
  );

  // Esc walks the bar down one chip per press before it gives focus up, so the
  // last chip added is the first undone. Handled at the column so it works from
  // a row as well as from the chips.
  const onColumnKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape" && filtered) {
      event.preventDefault();
      notesFiltersStore.getState().dropLastChip();
    }
  };

  const noVault = vaults !== null && vaults.length === 0;
  // The open note is the active panel's target, and it is shown only while its
  // own vault is the active one. It is not forgotten in the meantime — that is
  // the whole of "a vault switch is a filter" — and it is the panel list rather
  // than a cursor of this pane's own, so the Files surface and this one cannot
  // disagree about what is open (Story 45.1).
  const openNoteId = activeNote?.noteId ?? null;

  // A cold scan in progress is why the list can be empty and the vault not be.
  const scanning = activeVault !== null && !activeVault.indexed;

  let emptyKind: NotesEmptyKind | null = null;
  if (noVault) {
    emptyKind = "no-vault";
  } else if (loaded && rows.length === 0 && !scanning && !searchError) {
    // "Nothing here" and "nothing matches" are different facts and get different
    // sentences; a search that matched nothing gets a third, because the way out
    // of it is the field rather than the chips, and an empty lens a fourth,
    // because nothing the user can clear will fill it. None of them may be shown
    // while the vault is still being read — "this vault is empty" said over a
    // scan in flight is simply false, and it is false for exactly as long as the
    // user is waiting to find out otherwise.
    // The Recordings sentence follows the *space*, not a scope kind that no
    // longer exists: `defaultKey` is the identity keeper wrote into the note, so
    // renaming the seeded Recordings space to anything at all keeps it, and a
    // space of the user's own that happens to be called Recordings does not
    // borrow it.
    emptyKind =
      searchText.trim() !== ""
        ? "no-search-matches"
        : scope.kind === "space" &&
            scope.spaces.length === 1 &&
            scope.spaces[0].defaultKey === "recordings" &&
            scopeOnly
          ? "no-recordings"
          : filtered
            ? "no-matches"
            : "empty-vault";
  }

  // Which terms are narrowing, for the two states a filter can cause. The empty
  // vault and the empty lens are facts about the vault, not about the bar, so
  // naming terms under them would answer a question nobody asked — except the
  // vault's own reason when keeper knows it: a drive vault whose notes are in
  // the drive but not on this device and not pinned (119.4).
  const emptyDetail =
    emptyKind === "no-matches" || emptyKind === "no-search-matches"
      ? filterReason
      : emptyKind === "empty-vault"
        ? (activeVault?.emptyReason ?? null)
        : null;

  const onEmptyAction = () => {
    switch (emptyKind) {
      case "no-vault":
        return;
      case "empty-vault":
        onCreate(null);
        return;
      case "no-search-matches":
        notesFiltersStore.getState().setText("");
        return;
      default:
        // The chips stay visible above the state, so this clears everything and
        // the one-chip walk-back stays available for the smaller correction.
        notesFiltersStore.getState().clearAll();
    }
  };

  /**
   * What the scope column still offers with its body unmounted (Story 48.1,
   * second cut). The order is the column's own, read top to bottom.
   *
   * The vault entry and the three sections are "unfold, and put me at the thing
   * I named" — the honest behaviour for a switcher and three trees at 48px, and
   * the section entries do the second half of it by opening a section the user
   * had folded. New note is not: it makes a note in the active vault and opens
   * it in the strip beside, which is exactly as true folded as unfolded.
   *
   * The three sections are DECLARED, not discovered. `TagTree` renders nothing
   * for a vault with no tags and `PhysicalTree` nothing for a vault it cannot
   * read, and the rail is not going to run a second tag read to find that out
   * before offering the way in. Unfolding then shows what is actually there,
   * which is the same answer the unfolded column gives — and the alternative,
   * a rail whose controls appear and disappear as trees load, is a strip that
   * changes shape under the cursor.
   */
  const openSection = (group: NotesRailGroup) => {
    columnFoldStore.getState().toggleColumn("notes-rail");
    if (railGroups[group]) {
      notesRailFoldStore.getState().toggleGroup(group);
    }
  };
  const railRail: SurfaceRail = [
    {
      id: "vault",
      icon: NotebookPen,
      label: "Vaults",
      // Which vault is active is the first thing the strip hid. It rides the
      // control that leads to the switcher rather than a caption of its own.
      detail: activeVault?.name ?? null,
      onSelect: () => columnFoldStore.getState().toggleColumn("notes-rail"),
    },
    { id: "spaces", icon: Layers, label: "Spaces", onSelect: () => openSection("spaces") },
    { id: "tags", icon: Tags, label: "Tags", onSelect: () => openSection("tags") },
    { id: "files", icon: Folder, label: "Files", onSelect: () => openSection("files") },
  ];

  /**
   * What the list column still offers folded.
   *
   * The count is the fact a strip destroys most completely — folded, there is
   * nothing on screen to say the lens holds forty notes or none — so it rides
   * the entry into the list, as digits for the eye and as words in the name.
   * Clear filters is on the rail because a filter you cannot see and cannot
   * clear is worse than one you can: the chips are unmounted, and until this
   * the only way back to an unfiltered list was to unfold first.
   */
  const listRail: SurfaceRail = [
    {
      id: "search",
      icon: Search,
      label: "Search notes",
      // The pane already focuses the field on this nonce, for the palette's
      // Search Notes. Unfolding and bumping it in one click lands the caret in
      // the field the same render the field comes back.
      onSelect: () => {
        columnFoldStore.getState().toggleColumn("notes-list");
        notesFiltersStore.getState().requestSearchFocus();
      },
    },
    {
      id: "notes",
      icon: NotebookText,
      label: NOTES_RAIL_LIST_LABEL,
      detail: loaded && !noVault && !searchError ? count : null,
      count: total,
      onSelect: () => columnFoldStore.getState().toggleColumn("notes-list"),
    },
    ...(filtered
      ? [
          {
            id: "clear-filters",
            icon: FilterX,
            label: "Clear filters",
            detail: filterReason === "" ? null : filterReason,
            onSelect: () => notesFiltersStore.getState().clearAll(),
          },
        ]
      : []),
  ];

  // Both of this surface's fixed columns fold and resize (Story 48.1). The
  // panel strip does not: it is the flexible one, and a surface where every
  // column has a width is a surface with a gap in it. Called here rather than
  // at the top of the component because a column's rail is made of the same
  // state its body is.
  const rail = useSurfaceColumn("notes-rail", { rail: railRail });
  const list = useSurfaceColumn("notes-list", { rail: listRail });

  // Multi-stone layout over the River (D-123): position the exact same flat siblings directly
  // onto `room.faces` without adding wrappers or changing keys, so `<PanelStrip />` / the note
  // editor stays mounted once across 3 stones <-> 2 stones <-> 1 stone <-> full screen.
  const room = useRoom();
  const faces =
    room.size === "stone" &&
    room.faces !== null &&
    room.faces.list !== undefined &&
    room.faces.editor !== undefined
      ? room.faces
      : null;

  let railStyle: CSSProperties = rail.rootProps.style;
  let listStyle: CSSProperties = list.rootProps.style;
  let editorStyle: CSSProperties | undefined;
  let dockStyle: CSSProperties | undefined;

  if (faces !== null) {
    const stripPx = FOLD_STRIP.widthPx;
    const listFace = faces.list;
    const editorFace = faces.editor;
    if (faces.rail !== undefined) {
      railStyle = {
        position: "absolute",
        left: faces.rail.left,
        top: faces.rail.top,
        width: rail.folded ? stripPx : faces.rail.width,
        height: faces.rail.height,
        minWidth: 0,
      };
      listStyle = {
        position: "absolute",
        left: listFace.left,
        top: listFace.top,
        width: list.folded ? stripPx : listFace.width,
        height: listFace.height,
        minWidth: 0,
      };
    } else if (!rail.folded && list.folded) {
      const railWidth = Math.max(0, listFace.width - stripPx);
      railStyle = {
        position: "absolute",
        left: listFace.left,
        top: listFace.top,
        width: railWidth,
        height: listFace.height,
        minWidth: 0,
      };
      listStyle = {
        position: "absolute",
        left: listFace.left + railWidth,
        top: listFace.top,
        width: stripPx,
        height: listFace.height,
        minWidth: 0,
      };
    } else if (rail.folded && list.folded) {
      railStyle = {
        position: "absolute",
        left: listFace.left,
        top: listFace.top,
        width: stripPx,
        height: listFace.height,
        minWidth: 0,
      };
      listStyle = {
        position: "absolute",
        left: listFace.left + stripPx,
        top: listFace.top,
        width: stripPx,
        height: listFace.height,
        minWidth: 0,
      };
    } else {
      railStyle = {
        position: "absolute",
        left: listFace.left,
        top: listFace.top,
        width: stripPx,
        height: listFace.height,
        minWidth: 0,
      };
      listStyle = {
        position: "absolute",
        left: listFace.left + stripPx,
        top: listFace.top,
        width: Math.max(0, listFace.width - stripPx),
        height: listFace.height,
        minWidth: 0,
      };
    }
    const editorTop = editorFace.top + STONE_BAR_PX;
    const editorHeight = Math.max(0, editorFace.height - STONE_BAR_PX);
    const editorWidth = Math.max(0, editorFace.width - stripPx);
    editorStyle = {
      position: "absolute",
      left: editorFace.left,
      top: editorTop,
      width: editorWidth,
      height: editorHeight,
      minWidth: 0,
    };
    dockStyle = {
      position: "absolute",
      left: editorFace.left + editorWidth,
      top: editorTop,
      width: stripPx,
      height: editorHeight,
      minWidth: 0,
    };
  }

  return (
    // `min-w-0` is the whole of this surface fitting its window, and it is not
    // defensive: measured in Chromium against this exact chain at a 1000px
    // viewport, this row came out **1235px** without it and 1000px with it.
    //
    // Notes is the only surface that puts a row of its own between the shell and
    // its columns — Files and Sessions hand their columns straight to the shell
    // row (`app-shell.tsx`), so their columns are flex items of a box the window
    // already sized. This row is a flex ITEM of that box, and a flex item's
    // `min-width` defaults to `auto`, which means its content-based minimum:
    // the two column bases plus a panel wide enough for its toolbar. Flexbox
    // then refuses to shrink the row below that floor, the row overflows the
    // window, and every box inside it is laid out at the wider width and
    // clipped by the window — the open note's toolbar cut mid-row, and prose
    // wrapped somewhere off screen so each line ended mid-word.
    //
    // Two earlier fixes went to the wrong element: `min-w-0` on the note column
    // (`NOTE_COLUMN_CLASS`, whose parent is a block box, so it changed nothing)
    // and a `ResizeObserver` re-measure (which cannot help a box that was never
    // given a smaller width). The floor belongs on the item that has the
    // content-based minimum, and that is this row.
    <div className={cn("flex min-h-0 min-w-0 flex-1", faces !== null && "relative")}>
      {/* Pane 1 — the scope column (Story 48.1: it folds, and it resizes). */}
      <nav
        // No `aria-label` here: the column's own chrome draws the visible name
        // and `rootProps` points this region's `aria-labelledby` at it, so the
        // region and the heading a reader hears are one string (Story 48.3).
        {...rail.rootProps}
        style={railStyle}
        data-face={faces === null ? undefined : faces.rail !== undefined ? "rail" : "list"}
        data-face-end={faces?.rail !== undefined ? "" : undefined}
        className="flex h-full min-h-0 flex-col overflow-hidden border-border border-r bg-sidebar last:border-r-0"
      >
        {rail.chrome}
        {!rail.folded && (
          <>
            <div className="shrink-0 p-2">
              <VaultSwitcher />
            </div>
            {/* Every group below is unbounded — spaces as much as tags, now that
                the four fixed rows are spaces too — so they share one scroll
                container and everything in it stays reachable at every size
                (AD-34-4). */}
            <div className="flex min-h-0 flex-1 flex-col overflow-y-auto pt-1">
              <SpaceList
                vaultId={activeVaultId}
                vaultIds={selectedVaultIds}
                onVaults={setRailVaults}
                onNewNote={(space) =>
                  onCreate(space.id === ALL_SPACE_ID ? null : space.id, space.vaultId)
                }
                savedSpace={savedSpace?.space ?? null}
              />
              {railVaults
                .filter((drive) => drive.available)
                .map((drive) => (
                  <Fragment key={drive.vaultId}>
                    <TagTree
                      vaultId={drive.vaultId}
                      driveName={railVaults.length > 1 ? drive.vaultName : undefined}
                    />
                    <PhysicalTree
                      vaultId={drive.vaultId}
                      driveName={railVaults.length > 1 ? drive.vaultName : undefined}
                    />
                  </Fragment>
                ))}
            </div>
          </>
        )}
      </nav>
      {faces === null ? rail.seam : null}

      {/* Pane 2 — the list. The primary surface (UX-DR37). */}
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the column hosts the Esc chip-walk so it works from a row as well as from the bar; every control inside stays independently operable. */}
      <div
        onKeyDown={onColumnKeyDown}
        {...list.rootProps}
        style={listStyle}
        data-face={faces === null ? undefined : "list"}
        data-face-end={faces !== null ? "" : undefined}
        className="flex h-full min-h-0 flex-col overflow-hidden border-border border-r bg-background last:border-r-0"
      >
        {list.chrome}
        {!list.folded && (
          <>
            {!noVault && (
              <NoteFilterBar
                onSaveAsSpace={onSaveAsSpace}
                searchRef={searchRef}
                onHideServiceFilesChange={onHideServiceFilesChange}
                onCreateNotices={setNotices}
              />
            )}
            {pairing && (
              <NotesSelection
                pairing={pairing}
                rows={loaded && !searchError && !noVault && total > 0 ? rows : []}
              />
            )}
            {actionError !== null && (
              <p role="alert" className="shrink-0 px-3 py-2 text-destructive text-xs">
                {actionError}
              </p>
            )}
            {/* What Rust said about a create that could not be what the space asked
                for. `status` and not `alert`: the note was written, and the only
                thing wrong is where it is not. Each sentence is composed in Rust,
                because the reason names query terms and this surface does not read
                queries. */}
            {notices.map((notice) => (
              <p
                key={notice}
                role="status"
                data-slot={NOTES_NOTICE_SLOT}
                className="shrink-0 border-border border-b px-3 py-2 text-muted-foreground text-xs"
              >
                {notice}
              </p>
            ))}
            {/* How many notes this lens selects (Story 44.11, FR-166).

                Above the list rather than inside it, and a sibling of the empty
                state rather than a child of `NoteList`, because an empty set has to
                say zero. `NoteList` is not rendered at all when the vault or the
                filter comes up empty, and a count that vanishes exactly when the
                answer is "none" is a count that never answers the question anyone
                asks it.

                `total` and never `rows.length`: the list is windowed and the page
                is 200, so the array on screen is a screenful of a vault. */}
            {!noVault && loaded && !searchError && (
              <p
                role="status"
                data-slot={NOTES_COUNT_SLOT}
                className="shrink-0 border-border border-b px-3 py-1 text-muted-foreground text-xs"
              >
                <span className="whitespace-nowrap">
                  {countLabel(total, NOTES, { of: matched })}
                </span>
                {hidden > 0 && (
                  <span className="whitespace-nowrap">{` · ${hidden.toLocaleString()} hidden`}</span>
                )}
                {privateCount > 0 && (
                  <span className="whitespace-nowrap">{` · ${privateCount.toLocaleString()} private`}</span>
                )}
              </p>
            )}
            {loaded && total === 0 && privateCount > 0 ? (
              <div className="flex flex-col items-center gap-2 p-4 text-sm">
                <p>Matching private notes are excluded from this search.</p>
                <button
                  type="button"
                  className="underline"
                  onClick={() => void persistIncludePrivate(true).catch(report)}
                >
                  Include private notes
                </button>
              </div>
            ) : loaded && total === 0 && hidden > 0 ? (
              <div className="flex flex-col items-center gap-2 p-4 text-sm">
                <p>Matching notes are hidden by the service-file preference.</p>
                <button
                  type="button"
                  className="underline"
                  onClick={() => onHideServiceFilesChange(false)}
                >
                  Show service files
                </button>
              </div>
            ) : vaults === null && vaultsError !== null ? (
              <NotesNotRead why={vaultsError} />
            ) : emptyKind !== null ? (
              <NotesEmptyState kind={emptyKind} detail={emptyDetail} onAction={onEmptyAction} />
            ) : (
              <NoteList
                rows={rows}
                total={total}
                selectedId={openNoteId}
                selectedVaultId={activeNote?.vaultId ?? null}
                onSelect={openRow}
                onSelectBeside={openRowBeside}
                tagTerms={tagTerms}
                onSetTagTerm={(tag, term) => notesFiltersStore.getState().setTagTerm(tag, term)}
                onVerb={runVerb}
                onGrow={() => notesListStore.getState().growWindow()}
              />
            )}
          </>
        )}
      </div>
      {faces === null ? list.seam : null}

      {/* Pane 3 — the panels (Story 46.12).

          It used to be one `NoteEditor` and a note id, which is the shape that
          could hold exactly one note. It is the same strip the Files surface
          hosts, because "N targets side by side" is a solved problem in this
          codebase and a second strip would be a second answer to it — with its
          own gesture contract, its own focus rule and its own cookie, all of
          which would drift.

          The panel list is global and singular, and that is the point rather
          than a compromise: a note opened here is still open when you go to
          Files, and the file its `Show in Files` opened is still open when you
          come back. Switching surfaces changes the browser beside the panels,
          never the panels — and a vault switch is the same act one level down,
          so a note panel is NOT hidden when its vault stops being the active
          one. Before this story it was, because a single editor slot had to be
          told which note; now the panel holds the note and the rail filters the
          list. `NotePanelBody` says so out loud if the vault is actually gone. */}
      <PanelStrip
        emptySentence={NOTES_PANEL_EMPTY_SENTENCE}
        face={faces === null ? undefined : "editor"}
        style={editorStyle}
      />
      {/* Pane 4 — the assistant (UX-DR130, 109.28): the default agent's chat
          on the note's drive, docked right of the panels so the note stays in
          the middle. Its seam is on its left, and it starts folded: opening it
          is what ticks the note's drive for the agent, and what you send from
          it tells the agent which note is in front of you. */}
      <NotesAgentDock
        face={faces === null ? undefined : "editor"}
        style={dockStyle}
        hideSeam={faces !== null}
      />
      <NotesRoom />
      {naming !== null && (
        <SpaceNamePopover
          anchor={naming.anchor}
          initialName={naming.name}
          onClose={() => setNaming(null)}
          onSave={async (name, options) => {
            const saved = await saveFilterAsSpace(name, options, naming.draft);
            if (saved !== null) setSavedSpace({ vaultId: naming.draft.vaultId, space: saved });
          }}
        />
      )}

      {/* The list's `Delete` key, confirmed. The same dialog and the same
          command the editor's actions menu and the sidebar's space rows use:
          three doors, one removal (Story 45.17). Keyed on the id so pressing
          Delete on a second row after cancelling the first asks about the
          second rather than re-rendering the first's plan. */}
      {deletingId !== null && (
        <NoteDeleteDialog
          key={`${deletingId.vaultId}:${deletingId.id}`}
          vaultId={deletingId.vaultId}
          noteId={deletingId.id}
          onClose={() => setDeletingId(null)}
          // Nothing else to do: `deleteNote` closes any panel showing it, and
          // the list mirror is driven by the index, which the trash announced.
          onDeleted={() => setDeletingId(null)}
        />
      )}
    </div>
  );
}
