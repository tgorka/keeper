/** What an open page has in hand and not on the page yet: a stroke under the pen, words, a picture that is being made ready. */

import { type Holds, saysWhatItHolds } from "@/lib/work-at-close";

/** Puts it on the page, begun in the task it is called in; settles with whether all of it came there. */
export type Finish = () => Promise<boolean>;

const hands = new Set<Finish>();

/** `finish` is called by {@link finishAll}, until the answer is; `holds` says without ending it whether there is anything. */
export function inHand(finish: Finish, holds: Holds): () => void {
  hands.add(finish);
  const saysNoMore = saysWhatItHolds(holds);
  return () => {
    hands.delete(finish);
    saysNoMore();
  };
}

/** Has every open page put down what it has in hand; whether it is all on the pages. Whether those are kept is another question. */
export async function finishAll(): Promise<boolean> {
  const ended = await Promise.allSettled([...hands].map(async (finish) => finish()));
  return ended.every((one) => one.status === "fulfilled" && one.value);
}
