/**
 * The one way to a note from outside the map (all-in-river Epic 3, Story 3.4: E03-REQ-08): `New Note` and
 * `Today's Journal` of the palette and their shortcuts, and what the tray made or lists.
 *
 * On a healthy desktop River it opens in the file frame over the map. A new note opens over the stone the person
 * stands on, in the note editor, and waits for no entry of a drive, no node and no network. Any other whose file the
 * map has is opened as every named file is (`open-entry.ts`), and else as a new one, over its folder's stone where
 * that is known. Where there is no such river, and where no vault is active, Notes has it as before.
 *
 * As `open-setting.ts`: nothing happens before the person has let go of the room and of the file they are in, and
 * whoever stays has no note made. What makes a note, where it goes and that an empty one goes again are Rust's rules.
 */
import { createNote, journalToday, makeNote, openJournalToday } from "@/hooks/use-notes-actions";
import { letNoteGo } from "@/hooks/use-notes-body";
import { isOpenNow, linkOf } from "@/lib/bare-leaf";
import { logFailure, sayFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { filesDriveOf, notesDeletePlan } from "@/lib/ipc/client";
import type { DriveOfVm } from "@/lib/ipc/gen/DriveOfVm";
import type { NoteRefVm } from "@/lib/ipc/gen/NoteRefVm";
import type { BareFile, BareNote, NamedFile } from "@/lib/leaf-key";
import { nodeLink, pathLink } from "@/lib/links/keeper-link";
import type { NoteId } from "@/lib/notes/gone";
import { asking, placeOnMap } from "@/lib/open-entry";
import { canLandOnRiverNow, landOnRiverNodeNow } from "@/lib/places/requested-place";
import { riverGroundStore } from "@/lib/room/river-state";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { notesEditorStore, readNoteDocument } from "@/lib/stores/notes-editor";
import {
  ensureNotesVaultsHydrated,
  notesVaultsStore,
  setActiveVault,
} from "@/lib/stores/notes-vaults";
import { panelsStore, sameTarget } from "@/lib/stores/panels";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { filePathForNote, provideNoteLead } from "@/lib/vault-link";

/** A note, and where it lies in its vault as far as whoever names it knows. */
export interface NoteAt extends NoteId {
  path?: string;
  title?: string;
}

const vaultOf = (id: string) =>
  notesVaultsStore.getState().vaults?.find((vault) => vault.id === id) ?? null;

/** The drive a vault is a folder of here; `null` where it is in none, or that cannot be said. */
async function driveOfVault(vaultId: string): Promise<DriveOfVm | null> {
  const vault = vaultOf(vaultId);
  return vault === null
    ? null
    : filesDriveOf(vault.profileId).catch((raw: unknown) => {
        logFailure("notes.driveOf")(raw);
        return null;
      });
}

function bareNote(
  { vaultId, noteId, path, title = "" }: NoteAt,
  drive: DriveOfVm | null,
): BareNote {
  const vault = vaultOf(vaultId);
  const at = vault === null || path === undefined ? null : filePathForNote(vault, path);
  const { domain } = drive ?? {};
  return { vaultId, noteId, title, inVault: path, domain, path: at?.relativePath };
}

/** What the folder it lies in says of a note's file; `null` where that cannot be asked. */
async function listed({ path }: BareNote, drive: DriveOfVm | null) {
  if (drive === null || path === undefined) return null;
  const folder = path.slice(0, Math.max(path.lastIndexOf("/"), 0));
  try {
    const listing = await filesReadonlyListAll(drive.domain, drive.drive, folder);
    const entry = listing.entries.find((one) => one.path === path);
    return { ...placeOnMap(entry, listing), entryId: entry?.id, listing };
  } catch (raw: unknown) {
    logFailure("notes.listFolder")(raw);
    return null;
  }
}

/**
 * The id of the entry of a note in an editor, once its drive has it. The editor knows where the file lies by now: a
 * title that is written renames it.
 */
export async function entryOfOpenNote({ vaultId, noteId, path }: NoteAt): Promise<string | null> {
  const now = readNoteDocument(vaultId, noteId).path ?? path;
  const drive = await driveOfVault(vaultId);
  return (await listed(bareNote({ vaultId, noteId, path: now }, drive), drive))?.entryId ?? null;
}

/**
 * Tells the link of the file of a note in an editor, each time it lies elsewhere: once its body has come, and as a
 * title renames it. Answers what ends it.
 */
export function onNoteFile({ vaultId, noteId }: NoteId, heard: (link: string) => void): () => void {
  let was: string | null = null;
  const look = () => {
    const { path } = readNoteDocument(vaultId, noteId);
    if (path === null || path === was) return;
    was = path;
    void driveOfVault(vaultId).then((drive) => {
      const at = bareNote({ vaultId, noteId, path }, drive);
      if (was === path) heard(at.domain && at.path ? pathLink(at.domain, at.path) : "");
    });
  };
  const off = notesEditorStore.subscribe(look);
  look();
  return () => {
    was = null;
    off();
  };
}

/** The note by all it is known by: its entry and its node too, where its drive has it. */
async function named(note: NoteAt): Promise<NamedFile> {
  const drive = await driveOfVault(note.vaultId);
  const file = bareNote(note, drive);
  // Open as a note, it is brought before the person as it is, whatever the map has got for it since.
  const at = isOpenNow(file) ? null : await listed(file, drive);
  if (at === null || drive === null) return { file, folder: "" };
  const { collection } = at.listing;
  return {
    file: { ...file, entryId: at.entryId, node: at.node ?? undefined },
    folder: collection ? nodeLink(drive.domain, collection) : "",
  };
}

/**
 * The note as the map has it open, by whatever name; `null`: it has not. Where the note lies is asked by its id alone,
 * of the plan of a deletion, which reads and nothing more: the list of Notes has only what its search lets through.
 */
async function openAs(note: NoteAt): Promise<BareFile | null> {
  const { openLeaf } = leafDraftsStore.getState();
  if (openLeaf === null || !riverGroundStore.getState().mounted) return null;
  const drive = await driveOfVault(note.vaultId);
  const itself = bareNote(note, drive);
  if (isOpenNow(itself)) return itself;
  // Another note is open, or a file of another drive.
  if (openLeaf.note !== undefined || drive?.domain !== openLeaf.place.drive.domain) return null;
  try {
    const path = note.path ?? (await notesDeletePlan(note.vaultId, note.noteId)).path;
    const { file } = await named({ ...note, path });
    return isOpenNow(file) ? file : null;
  } catch (raw: unknown) {
    logFailure("notes.whereItLies")(raw);
    return null;
  }
}

/** Whether the map's file frame has the note open, as the note it is or as the file of a drive. */
export const isNoteOpen = async (note: NoteAt): Promise<boolean> => (await openAs(note)) !== null;

/** Leads to the note where the map has it open, also under an answer; `false`: it has not. */
export async function leadToOpenNote(note: NoteAt): Promise<boolean> {
  const file = await openAs(note);
  return file !== null && toTheMap({ file, folder: "" });
}

/** `false`: the river cannot be asked for it. */
function toTheMap({ file, folder }: NamedFile): boolean {
  const itself = () => landOnRiverNodeNow(folder, { open: true, bare: file });
  const link = linkOf(file);
  return link === null || isOpenNow(file)
    ? itself()
    : landOnRiverNodeNow(link, { open: true, onMissing: () => void itself() });
}

/** In Notes, as before there was a river: the view first, or the note would be made behind what is on screen. */
const inNotes = async (make: () => Promise<unknown>): Promise<void> => {
  if (goToView("notes")) await make();
};

/** Whether a note can be made on the map now; a vault that nobody has read yet is read first. */
async function hasVault(): Promise<boolean> {
  await ensureNotesVaultsHydrated();
  return notesVaultsStore.getState().activeVaultId !== null;
}

/** An empty note, with the cursor in it. */
export async function newNote(): Promise<void> {
  if (!viewIsThere("notes")) return;
  if (!canLandOnRiverNow()) return inNotes(createNote);
  const still = asking();
  if (!(await hasVault())) return inNotes(createNote);
  if (!still()) return;
  const make = async (): Promise<NamedFile | null> => {
    const vaultId = notesVaultsStore.getState().activeVaultId;
    if (vaultId === null) return null;
    const [created, drive] = await Promise.all([makeNote(null, vaultId), driveOfVault(vaultId)]);
    if (created === null) return null;
    const { id, path, title } = created.note;
    const { notices } = created;
    return {
      file: { ...bareNote({ vaultId, noteId: id, path, title }, drive), notices },
      folder: "",
      unseen: () => void letNoteGo(vaultId, id).catch(logFailure("notes.letGo")),
    };
  };
  landOnRiverNodeNow("", { open: true, bare: said("notes.new", make) });
}

/** Today's journal, made from its template where it is not there yet. */
export async function todaysJournal(): Promise<void> {
  if (!viewIsThere("notes")) return;
  if (!canLandOnRiverNow()) return inNotes(openJournalToday);
  const still = asking();
  if (!(await hasVault())) return inNotes(openJournalToday);
  if (!still()) return;
  // Notes keeps what is written in it by itself and lets everybody go. It may have the journal open.
  if (primaryViewStore.getState().view === "notes") {
    const ref = await journalToday();
    if (ref !== null) await openNote(ref);
    return;
  }
  // So may the map, as a file of the drive: nobody is asked to leave what they asked for. Only Rust knows which note
  // it is, and makes it where it is not there, so it is looked up first where such a file is open, and nowhere else.
  let ref: NoteRefVm | null = null;
  if (await hasFileOfVault()) {
    ref = await journalToday().catch((raw: unknown) => {
      logFailure("notes.journal")(raw);
      return null;
    });
    if (!still()) return;
    if (ref !== null && (await leadToOpenNote({ ...ref, noteId: ref.id }))) return;
    if (!still()) return;
  }
  const make = async (): Promise<NamedFile | null> => {
    const made = ref ?? (await journalToday());
    return made && named({ ...made, noteId: made.id });
  };
  landOnRiverNodeNow("", { open: true, bare: said("notes.journal", make) });
}

/** Whether the map has a file open that may be a note of the active vault, opened as a file of its drive. */
async function hasFileOfVault(): Promise<boolean> {
  const { openLeaf } = leafDraftsStore.getState();
  const { activeVaultId } = notesVaultsStore.getState();
  if (openLeaf === null || openLeaf.note !== undefined || activeVaultId === null) return false;
  return (await driveOfVault(activeVaultId))?.domain === openLeaf.place.drive.domain;
}

const said =
  (source: string, make: () => Promise<NamedFile | null>) => (): Promise<NamedFile | null> =>
    make().catch((raw: unknown) => {
      sayFailure(source, "keeper couldn't make the note.")(raw);
      return null;
    });

/** A note that is there: one the shell made this moment, or a recent one. */
export async function openNote(ref: NoteRefVm): Promise<void> {
  const target = { kind: "note", vaultId: ref.vaultId, noteId: ref.id } as const;
  if (!canLandOnRiverNow()) {
    goToView("notes", () => {
      if (notesVaultsStore.getState().activeVaultId !== ref.vaultId) {
        // Tells Rust first and mirrors the answer, so the webview never holds
        // an active vault the shell disagrees with. A rejection leaves the
        // previous vault active and the selection below simply does not
        // render — the note is still on disk and still in the list, but the
        // person asked to see it, so they hear why they don't.
        void setActiveVault(ref.vaultId).catch(
          sayFailure("notes.openNote", "keeper couldn't open the note."),
        );
      }
      panelsStore.getState().setActiveTarget(target);
    });
    return;
  }
  if (!viewIsThere("notes")) return;
  const note = { ...ref, noteId: ref.id };
  const still = asking();
  await ensureNotesVaultsHydrated();
  // Open in the room they are in, it is not opened a second time over the map; open there, not here either.
  const { panels, openPanel } = panelsStore.getState();
  const isHere =
    primaryViewStore.getState().view === "notes" &&
    panels.some((panel) => sameTarget(panel.target, target)) &&
    !(await isNoteOpen(note));
  const file = isHere ? null : await named(note);
  if (!still()) return;
  if (file === null) openPanel(target);
  else toTheMap(file);
}

/** Another note, which one that is open over the map links to. */
export async function openLinkedNote(note: NoteId): Promise<void> {
  const still = asking();
  const bare = bareNote(note, await driveOfVault(note.vaultId));
  if (still()) landOnRiverNodeNow("", { open: true, bare });
}

provideNoteLead(leadToOpenNote);
