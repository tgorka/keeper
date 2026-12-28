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
import { logFailure, sayFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { filesDriveOf, notesDeletePlan } from "@/lib/ipc/client";
import type { DriveOfVm } from "@/lib/ipc/gen/DriveOfVm";
import type { NoteRefVm } from "@/lib/ipc/gen/NoteRefVm";
import { type BareNote, bareLeaf, isSameLeaf, type NamedFile } from "@/lib/leaf-key";
import { nodeLink } from "@/lib/links/keeper-link";
import { isNote, type NoteId } from "@/lib/notes/gone";
import { asking, placeOnMap } from "@/lib/open-entry";
import { canLandOnRiverNow, landOnRiverNodeNow } from "@/lib/places/requested-place";
import { riverGroundStore } from "@/lib/room/river-state";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { readNoteDocument } from "@/lib/stores/notes-editor";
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
  return { vaultId, noteId, title, domain: drive?.domain, path: at?.relativePath };
}

/** The entry of the note in its drive, as its folder lists it; `null` while the drive has not got it. */
async function listed(note: NoteAt, drive: DriveOfVm | null) {
  const { path } = bareNote(note, drive);
  if (drive === null || path === undefined) return null;
  const folder = path.slice(0, Math.max(path.lastIndexOf("/"), 0));
  try {
    const listing = await filesReadonlyListAll(drive.domain, drive.drive, folder);
    const entry = listing.entries.find((one) => one.path === path);
    return { ...placeOnMap(entry, listing), entryId: entry?.id ?? null, listing };
  } catch (raw: unknown) {
    logFailure("notes.listFolder")(raw);
    return null;
  }
}

/**
 * The id of the entry of a note in an editor, once its drive has it. The editor knows where the file lies by now: a
 * title that is written renames it.
 */
export async function entryOfOpenNote({ vaultId, noteId }: NoteId): Promise<string | null> {
  const path = readNoteDocument(vaultId, noteId).path ?? undefined;
  return (await listed({ vaultId, noteId, path }, await driveOfVault(vaultId)))?.entryId ?? null;
}

/**
 * Whether `entryId` of `domain` is the file of this note. Where the note lies is asked by its id alone, of the plan of
 * a deletion, which reads and nothing more: the list of Notes has only what its search lets through.
 */
export async function isFileOfNote(
  { vaultId, noteId }: NoteId,
  domain: string,
  entryId: string,
): Promise<boolean> {
  const drive = await driveOfVault(vaultId);
  if (drive?.domain !== domain) return false;
  try {
    const { path } = await notesDeletePlan(vaultId, noteId);
    return (await listed({ vaultId, noteId, path }, drive))?.entryId === entryId;
  } catch (raw: unknown) {
    logFailure("notes.whereItLies")(raw);
    return false;
  }
}

/** Where the note is on the map: by its node, else as itself. */
async function named(note: NoteAt): Promise<NamedFile> {
  const drive = await driveOfVault(note.vaultId);
  const file = bareNote(note, drive);
  const { openLeaf } = leafDraftsStore.getState();
  // Open as a note, it is brought before the person as it is, whatever the map has got for it since.
  if (isSameLeaf(openLeaf, bareLeaf(file))) return { file, folder: "" };
  const at = await listed(note, drive);
  const link = (id: string | null | undefined) =>
    drive === null || id == null ? "" : nodeLink(drive.domain, id);
  return { file, link: link(at?.node), folder: link(at?.listing.collection) };
}

/** `false`: the river cannot be asked for it. */
function toTheMap({ file, folder, link }: NamedFile): boolean {
  const itself = () => landOnRiverNodeNow(folder, { open: true, bare: file });
  return link === undefined || link === ""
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
  const make = async (): Promise<NamedFile | null> => {
    const ref = await journalToday();
    return ref && named({ ...ref, noteId: ref.id });
  };
  landOnRiverNodeNow("", { open: true, bare: said("notes.journal", make) });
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
  // Open in the room they are in, it is not opened a second time over the map.
  const { panels, openPanel } = panelsStore.getState();
  if (
    primaryViewStore.getState().view === "notes" &&
    panels.some((panel) => sameTarget(panel.target, target))
  ) {
    openPanel(target);
    return;
  }
  const still = asking();
  await ensureNotesVaultsHydrated();
  const file = await named({ ...ref, noteId: ref.id });
  if (still()) toTheMap(file);
}

/** Another note, which one that is open over the map links to. */
export async function openLinkedNote(note: NoteId): Promise<void> {
  const still = asking();
  const bare = bareNote(note, await driveOfVault(note.vaultId));
  if (still()) landOnRiverNodeNow("", { open: true, bare });
}

/**
 * Leads to the note where the map's file frame has it open, as the note it is or as the file of a drive.
 * `false`: it has not.
 */
export async function leadToOpenNote(note: NoteAt): Promise<boolean> {
  const { openLeaf } = leafDraftsStore.getState();
  if (openLeaf === null || !riverGroundStore.getState().mounted) return false;
  const drive = await driveOfVault(note.vaultId);
  const file = bareNote(note, drive);
  if (isNote(openLeaf.note, note)) return toTheMap({ file, folder: "" });
  const { entryId, place } = openLeaf;
  const { domain, path } = file;
  if (entryId === undefined || domain !== place.drive.domain || path === undefined) return false;
  if ((await listed(note, drive))?.entryId !== entryId) return false;
  return toTheMap({ file: { domain, path, entryId }, folder: "" });
}

provideNoteLead(leadToOpenNote);
