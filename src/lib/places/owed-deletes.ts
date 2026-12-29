/**
 * The deletes that were sent and that the drive's listing on this device has not heard of. The answer may not come, or come before the
 * row goes: until then such a file is neither there nor gone, so it counts as no version that stays, and nothing is offered of it.
 *
 * What became of one without an answer is asked of the server's own history, a while after it was sent and until that says so. It is
 * kept by the revision it was sent for: a file that has another one was not deleted by it. All of it is this window's alone, the one
 * that has the stone of Sync.
 */
import { createStore } from "zustand/vanilla";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { entryKey } from "@/lib/leaf-key";

/** `asked`: nobody said yet what became of it. */
export type Owed = "asked" | "deleted";

export interface SentDelete {
  server: string;
  domain: string;
  entry: Pick<ReadOnlyEntryVm, "id" | "revision">;
}

interface Kept {
  revision: string;
  is: Owed;
}

/** By `entryKey`. Whoever draws the rows of a file in two versions hears of it. */
export const owedStore = createStore<Readonly<Record<string, Kept>>>(() => ({}));

/** A request that was lost on its way does not come in after this long, so what the history has not got by then was not done. */
export const ASK_AFTER_MS = 60_000;
const EVENTS = 100;

export const owedOf = (domain: string, { id, revision }: SentDelete["entry"]): Owed | null => {
  const kept = owedStore.getState()[entryKey(domain, id)];
  return kept?.revision === revision ? kept.is : null;
};

const keep = ({ domain, entry }: SentDelete, is: Owed | null): void =>
  owedStore.setState((all) => {
    const { [entryKey(domain, entry.id)]: _, ...others } = all;
    return is === null
      ? others
      : { ...others, [entryKey(domain, entry.id)]: { revision: entry.revision, is } };
  }, true);

const textIn = (from: unknown, key: string): unknown =>
  typeof from === "object" && from !== null ? (from as Record<string, unknown>)[key] : undefined;

/** Whether the server's history has the delete of `entry` as it was at its revision. */
async function wasDeleted({ server, domain, entry }: SentDelete): Promise<boolean> {
  let after = "0";
  for (;;) {
    const page = await coreClient().call("files.history", {
      target: { server, domain },
      entity: entry.id,
      after,
      limit: EVENTS,
    });
    const ops = page.events.flatMap((event) => textIn(event, "ops") ?? []) as unknown[];
    const next = ops.find(
      (op) =>
        textIn(op, "entity_id") === entry.id && textIn(op, "before_revision") === entry.revision,
    );
    if (next !== undefined) return textIn(next, "operation") === "delete";
    if (page.events.length < EVENTS || page.scanned_through === after) return false;
    after = page.scanned_through;
  }
}

/** Asks what became of `sent` while nobody said; `settled` runs once that is known. */
function askLater(sent: SentDelete, settled: () => void): void {
  setTimeout(async () => {
    if (owedOf(sent.domain, sent.entry) !== "asked") return;
    const done = await wasDeleted(sent).catch((raw: unknown) => {
      logFailure("places.versions.owed")(raw);
      return null;
    });
    if (owedOf(sent.domain, sent.entry) !== "asked") return;
    if (done === null) {
      askLater(sent, settled);
      return;
    }
    keep(sent, done ? "deleted" : null);
    settled();
  }, ASK_AFTER_MS);
}

/**
 * What is so with the delete `sent`: it goes out now (`asked`), it was done (`deleted`), or it was refused (`null`). `settled` runs once
 * that is known where the answer did not say it.
 */
export function owe(sent: SentDelete, is: Owed | null, settled: () => void): void {
  keep(sent, is);
  if (is === "asked") askLater(sent, settled);
}
