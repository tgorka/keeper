/**
 * keeper quits (`keeper/src/quitting.rs`): what a composer still waits to write goes to Rust now. Rust
 * holds the quit for a moment, and does not wait for an answer. Also mirrors open/kept unsaved file
 * draft names (`leafDraftsStore`) to Rust so quitting asks before discarding unsaved edits (INV-3).
 */
import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { writeAllNow } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { windowUnsavedFilesSet } from "@/lib/ipc/client";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

export const QUITTING_EVENT = "keeper://quitting";

const logUnsavedFiles = logFailure("quitting.unsavedFiles");

export function useQuitting(): void {
  useEffect(() => {
    let left = false;
    let unlisten: (() => void) | null = null;
    let lastKey = "";
    const syncUnsaved = (force: boolean) => {
      const names = leafDraftsStore
        .getState()
        .listDrafts()
        .filter((file) => file.others !== true)
        .map((entry) => entry.name);
      const nextKey = names.join("\0");
      if (!force && nextKey === lastKey) return;
      if (nextKey === "" && lastKey === "") return;
      lastKey = nextKey;
      void windowUnsavedFilesSet(names).catch(logUnsavedFiles);
    };
    const onQuitting = () => {
      writeAllNow();
      syncUnsaved(true);
    };
    // Outside keeper there is nobody to say it.
    (async () => await listen(QUITTING_EVENT, onQuitting))().then((stop) => {
      if (left) stop();
      else unlisten = stop;
    }, logFailure("quitting.listen"));

    syncUnsaved(false);
    const offDrafts = leafDraftsStore.subscribe(() => syncUnsaved(false));

    return () => {
      left = true;
      unlisten?.();
      offDrafts();
    };
  }, []);
}
