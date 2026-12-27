/** What an open page has in hand and not on the page yet: a stroke under the pen, words, a picture that is being made ready. */

/** Puts it on the page, begun in the task it is called in; whether nothing is in hand any more once it settles. */
export type Finish = () => Promise<boolean>;

const hands = new Set<Finish>();

/** `finish` is called by {@link finishAll}, until the answer is. */
export function inHand(finish: Finish): () => void {
  hands.add(finish);
  return () => void hands.delete(finish);
}

/** Has every open page put down what it has in hand; whether it is all on the pages. Whether those are kept is another question. */
export async function finishAll(): Promise<boolean> {
  const ended = await Promise.allSettled([...hands].map(async (finish) => finish()));
  return ended.every((one) => one.status === "fulfilled" && one.value);
}
