/**
 * Who still holds something unwritten in this window, asked as keeper quits or locks.
 *
 * It knows nothing of what it is that waits: a chat's draft, a note, a page, the text typed into an agent's panel. So whoever has
 * something to write may stand here without reaching any of the others. It imports nothing, and a panel's code may import it where
 * the drafts that wait to be sent are out of its reach (`src/test/a2ui-walls.test.ts`).
 */

/** Why open surfaces are asked to write what they hold (`quit` or `lock`). */
export type FlushReason = "quit" | "lock";

/** What writes the work that somebody still waits to write, by whoever registered it. */
const waiting = new Set<(reason: FlushReason) => unknown>();

/**
 * `write` writes what its owner still waits to write, whenever {@link askEveryWriter} asks, until the answer is called. One that
 * answers `false`, or fails, says that not all of it is kept; any other answer says that it is.
 */
export function writesWhenAsked(write: (reason: FlushReason) => unknown): () => void {
  waiting.add(write);
  return () => {
    waiting.delete(write);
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
