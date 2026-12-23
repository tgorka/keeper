/**
 * keeper quits (`keeper/src/quitting.rs`): what a composer still waits to write goes to Rust now. Rust
 * holds the quit for a moment, and does not wait for an answer.
 */
import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { writeAllNow } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";

export const QUITTING_EVENT = "keeper://quitting";

export function useQuitting(): void {
  useEffect(() => {
    let left = false;
    let unlisten: (() => void) | null = null;
    // Outside keeper there is nobody to say it.
    (async () => await listen(QUITTING_EVENT, writeAllNow))().then((stop) => {
      if (left) stop();
      else unlisten = stop;
    }, logFailure("quitting.listen"));
    return () => {
      left = true;
      unlisten?.();
    };
  }, []);
}
