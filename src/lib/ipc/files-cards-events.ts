/** Rust's word that what a phone's rounds found in the drives' folders changed: a save waits, or has gone. */
import { listen } from "@tauri-apps/api/event";

/** Mirrors `FILES_CARDS_CHANGED_EVENT` in `files_phone.rs`. */
export const FILES_CARDS_CHANGED_EVENT = "keeper://files-cards-changed";

/** Subscribe to {@link FILES_CARDS_CHANGED_EVENT}; resolves with an unlisten function. */
export async function listenFilesCardsChanged(onChanged: () => void): Promise<() => void> {
  return await listen(FILES_CARDS_CHANGED_EVENT, () => {
    onChanged();
  });
}
