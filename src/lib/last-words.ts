/**
 * keeper ends (`keeper/src/last_words.rs`): this page writes what still waits in it, the drafts of its
 * chats and its notes, and says when it is done. Rust waits for that for a while.
 *
 * Once keeper ends for certain, the texts of files nobody saved are handed over beside it. None of the two
 * waits for the other: a note that is slow keeps no text from the disk.
 */
import {
  beginWriteAllDrain,
  draftsWritten,
  hasPendingRegisteredWrites,
  writeAllNow,
} from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { windowEndFollow, windowEndKeep, windowEndSaid } from "@/lib/ipc/client";
import type { EndingVm } from "@/lib/ipc/gen/EndingVm";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

const AGAIN_MS = 5_000;
const MAX_SHUTDOWN_REDRAINS = 64;

/** What others wrote in a live file is in the file's own document. */
const unsaved = () =>
  leafDraftsStore
    .getState()
    .listDrafts()
    .filter(({ others }) => others !== true)
    .map(({ domain, entryId, nodeId, name, draft, baseText }) => ({
      domain,
      entryId,
      nodeId,
      name,
      text: draft,
      baseText,
    }));

async function heard({ page, token, keep }: EndingVm) {
  const finalize = beginWriteAllDrain();
  const [written] = await Promise.allSettled([
    writeAllNow().then(async (confirmed) => {
      await draftsWritten();
      return confirmed;
    }),
    keep ? windowEndKeep(page, token, unsaved()) : null,
  ]);
  if (written.status !== "fulfilled" || !written.value) {
    return;
  }
  for (let round = 0; round < MAX_SHUTDOWN_REDRAINS && hasPendingRegisteredWrites(); round += 1) {
    const confirmed = await writeAllNow();
    await draftsWritten();
    if (!confirmed) {
      return;
    }
  }
  if (!finalize()) {
    return;
  }
  await windowEndSaid(page, token);
}

/** Answer keeper's word for as long as the page is there. */
export function followEnd(): () => void {
  let left = false;
  let again: ReturnType<typeof setTimeout> | undefined;
  const follow = () => {
    windowEndFollow((word) => {
      if (!left) heard(word).catch(logFailure("lastWords.heard"));
    }).catch((error: unknown) => {
      logFailure("lastWords.follow")(error);
      if (!left) again = setTimeout(follow, AGAIN_MS);
    });
  };
  follow();
  return () => {
    left = true;
    clearTimeout(again);
  };
}
