/**
 * Mirrors the names of files with unsaved text (`leafDraftsStore`) to Rust, so that a person who quits is
 * asked before it is discarded (INV-3). What a page still writes when keeper ends is `use-last-words.ts`'s.
 */
import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { windowUnsavedFilesSet } from "@/lib/ipc/client";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

const logUnsavedFiles = logFailure("quitting.unsavedFiles");

export function useQuitting(): void {
  useEffect(() => {
    let lastKey = "";
    const syncUnsaved = () => {
      const names = leafDraftsStore
        .getState()
        .listDrafts()
        .map((entry) => entry.name);
      const nextKey = names.join("\0");
      if (nextKey === lastKey) return;
      lastKey = nextKey;
      void windowUnsavedFilesSet(names).catch(logUnsavedFiles);
    };
    syncUnsaved();
    return leafDraftsStore.subscribe(syncUnsaved);
  }, []);
}
