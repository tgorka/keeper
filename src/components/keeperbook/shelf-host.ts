/** What the shelf needs of keeper around it: its data, and the ways out to a note and to the drives. */
import { toast } from "sonner";
import { coreClient } from "@/lib/core";
import { sayFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import { filesDriveOf } from "@/lib/ipc/client";
import { createShelf } from "@/lib/keeperbook/session";
import type { OrdinaryNote, PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import { notesIndex, withPrivacy } from "@/lib/notes/one/notes-index";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { ensureNotesVaultsHydrated, notesVaultsStore } from "@/lib/stores/notes-vaults";
import { FILE_HAS_NO_NOTE_SENTENCE, openNoteForFile } from "@/lib/vault-link";
import { keepSending } from "./keep-sending";
import { placeOfEntry } from "./place-of-entry";

let shelf: Shelf | null = null;

/** The window's one shelf. */
export function keeperbookShelf(): Shelf {
  const index = notesIndex(coreClient());
  shelf ??= createShelf(coreClient(), {
    markPrivate: (notes, place) => withPrivacy(notes, place, index),
  });
  keepSending();
  return shelf;
}

export const openShelfPage = (page: PageEntry): void =>
  keeperbookStore.getState().openPage(placeOfEntry(page));

/** Where the drives of this device are, and what is missing for one. */
export const chooseDrive = (): void => {
  goToView("sync");
};

/** The note in keeper's own editor, in the vault that is this part of the drive. */
export function editNote({ domain, drive, path }: OrdinaryNote): void {
  const open = async (): Promise<string | null> => {
    await ensureNotesVaultsHydrated();
    const vaults = notesVaultsStore.getState().vaults ?? [];
    for (const profileId of new Set(vaults.map((one) => one.profileId))) {
      const at = await filesDriveOf(profileId);
      if (at?.domain === domain && at.drive === drive) {
        return openNoteForFile(vaults, profileId, path);
      }
    }
    return FILE_HAS_NO_NOTE_SENTENCE;
  };
  open().then(
    (why) => {
      if (why !== null) toast(why);
    },
    sayFailure("keeperbook.editNote", "keeper could not open this note."),
  );
}
