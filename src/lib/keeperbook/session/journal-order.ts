/** The places of journals, by itself: the store of the browser and the one of the tests give them alike. */
import type { JournalHead } from "./journal-store";

/** `heads` with their places among all that are `there`: a journal keeps its own, under another id too, a new one is last. */
export function inOrder(
  heads: readonly JournalHead[],
  there: readonly JournalHead[],
): JournalHead[] {
  const placeOf = new Map(there.map(({ writer, order }) => [writer, order]));
  let last = there.reduce((most, { order }) => Math.max(most, order ?? 0), 0);
  return heads.map((head) => {
    let order = placeOf.get(head.writer);
    if (order === undefined) {
      last += 1;
      order = last;
    }
    return { ...head, order };
  });
}
