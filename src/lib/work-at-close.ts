/**
 * Who still holds something unwritten in this window: asked to write it as keeper quits or locks, and asked what it is, with nothing
 * written for it, by whoever wants to know whether keeper may be closed now (`close-edits.ts`'s `countNow`).
 *
 * It knows nothing of what it is that waits: a chat's draft, a note, a page, the text typed into an agent's panel. So whoever has
 * something to write may stand here without reaching any of the others. It imports nothing, and a panel's code may import it where
 * the drafts that wait to be sent are out of its reach (`src/test/a2ui-walls.test.ts`).
 */

/** Why open surfaces are asked to write what they hold (`quit` or `lock`). */
export type FlushReason = "quit" | "lock";

/** What it is, in the words of the quit question (`keeper/src/close_work.rs`'s `Kind`). */
export type EditKind =
  | "file"
  | "page"
  | "node"
  | "comments"
  | "note"
  | "session"
  | "thread"
  | "message"
  | "attachments"
  | "transcript"
  | "recording"
  | "approval"
  | "rules"
  | "room"
  | "dictation";

export interface NotOnDisk {
  /** One text has one key, whoever speaks of it: it is counted once. */
  key: unknown;
  /** Without one it is something typed that is still to be sent, made or saved. */
  kind?: EditKind;
}

/** Answers as things are now. It writes nothing and begins nothing. */
export type Holds = () => Iterable<NotOnDisk>;

const holders = new Set<Holds>();

/** `holds` is asked whenever somebody wants to know, until the answer is called. */
export function saysWhatItHolds(holds: Holds): () => void {
  holders.add(holds);
  return () => {
    holders.delete(holds);
  };
}

/** All that anybody has. Where one cannot say it this throws, and nobody is told that there is nothing. */
export const notOnDisk = (): NotOnDisk[] => [...holders].flatMap((holds) => [...holds()]);

/**
 * WebKit has what a page stores on the disk half a second later (`transactionDuration` in its `SQLiteStorageArea.cpp`), and
 * tells nobody when it is there.
 */
const STORED_WITHIN_MS = 1_000;
const stored = new Map<string, number>();

/** A text of the person's was given to the browser's store just now, under `key`. */
export function justStored(key: string): void {
  stored.set(key, performance.now());
}

saysWhatItHolds(() => {
  const now = performance.now();
  for (const [key, at] of stored) if (now - at >= STORED_WITHIN_MS) stored.delete(key);
  return [...stored.keys()].map((key) => ({ key }));
});

/** What writes the work that somebody still waits to write, by whoever registered it. */
const waiting = new Set<(reason: FlushReason) => unknown>();

/**
 * `write` writes what its owner still waits to write, whenever {@link askEveryWriter} asks, until the answer is called. One that
 * answers `false`, or fails, says that not all of it is kept; any other answer says that it is. `holds` says without writing what
 * would have to be written.
 */
export function writesWhenAsked(write: (reason: FlushReason) => unknown, holds: Holds): () => void {
  waiting.add(write);
  const saysNoMore = saysWhatItHolds(holds);
  return () => {
    waiting.delete(write);
    saysNoMore();
  };
}

/** Ask each of {@link writesWhenAsked} at once; settles with their answers, once each that answers with a promise is over. */
export function askEveryWriter(reason: FlushReason): Promise<PromiseSettledResult<unknown>[]> {
  return Promise.allSettled([...waiting].map(async (write) => write(reason)));
}

let begunRevision = 0;
let lostRevision = 0;

/**
 * Something was begun that one of {@link writesWhenAsked} answers for: what they said before says nothing of it, and whoever
 * flushes asks again, as for a draft that was queued meanwhile.
 */
export function workBegan(): void {
  begunRevision += 1;
}

/** Monotonic revision of {@link workBegan}. */
export function begunWorkRevision(): number {
  return begunRevision;
}

/** Something that was begun came to nothing. Whoever flushes from before that until after it does not say that all is kept. */
export function workLost(): void {
  lostRevision += 1;
}

/** Monotonic revision of {@link workLost}. */
export function lostWorkRevision(): number {
  return lostRevision;
}
