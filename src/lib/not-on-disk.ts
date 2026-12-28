/**
 * What this page has that is not safe on this disk at this moment, said by whoever has it. `keeper-cli app safe-to-close` asks for
 * it (`close-edits.ts`'s `countNow`): what is on the disk, and offered again after the next start, is nobody's to say here.
 *
 * It imports nothing, so that everybody may use it.
 */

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
