/** Rust's word that the notes vaults of this device changed. Apart from the other calls, so that a page without vaults takes no listener in. */
import { listen } from "@tauri-apps/api/event";

/** Mirrors `NOTES_VAULTS_CHANGED_EVENT` in `notes_vault.rs`. */
export const NOTES_VAULTS_CHANGED_EVENT = "keeper://notes-vaults-changed";

/** Subscribe to {@link NOTES_VAULTS_CHANGED_EVENT}; resolves with an unlisten function. */
export async function listenNotesVaultsChanged(onChanged: () => void): Promise<() => void> {
  return await listen(NOTES_VAULTS_CHANGED_EVENT, () => {
    onChanged();
  });
}
