/**
 * A text whose editor went and will come back: an answer in a thread that was closed, while its words wait for the thread to be opened
 * again (`outbox.ts`). It goes on as the one text it is: on the disk where it was there, asked for while nobody shows it, and taken up
 * by its editor again under the same id.
 */
import { writesWhenAsked } from "@/lib/draft-writes";
import { handsOver, typedOn } from "@/lib/hand-over";
import { type HeldWords, keptTextsStore, turnNow } from "@/lib/kept-texts";

/** The value that has a text's words, and what they are. */
export interface Held {
  words: HeldWords;
  version: number;
  text: string;
}

const between = new Map<string, Held & { accountId: string }>();
/** The accounts that signed out since this page began: an editor of theirs may go only afterwards. */
const left = new Set<string>();

/** What an answer in this thread is kept as; `thread` is keeper's name for it. */
export const threadText = (accountId: string, roomId: string, thread: string | null): string =>
  JSON.stringify(["thread", accountId, roomId, thread]);

/** It waits with the other unsaved texts, for whoever typed it. */
function loosen({ words, text, version }: Held) {
  words.rescue(text, version, false);
}

/** The editor of `of` went, with this text in it. */
export function goesOn(of: string, held: Held, accountId: string): void {
  // Nor does it come back for the next person who works here.
  if (left.has(accountId) || held.words.turn !== turnNow()) loosen(held);
  else {
    between.set(of, { ...held, accountId });
    typedOn();
  }
}

/** The editor of `of` is there again: what it had, if it had anything. */
export function comesBack(of: string): Held | null {
  const held = between.get(of) ?? null;
  between.delete(of);
  return held;
}

/** The text of `of` went out after its editor had gone. */
export function wasSent(of: string): void {
  const held = comesBack(of);
  held?.words.saved(held.version);
}

/** The account signed out: its threads are not opened again here. */
export function accountLeft(accountId: string): void {
  left.add(accountId);
  for (const [of, held] of between) {
    if (held.accountId !== accountId) continue;
    between.delete(of);
    loosen(held);
  }
}

const give = () => {
  for (const { words, text, version } of between.values()) words.rescue(text, version, true);
};
writesWhenAsked(give, () =>
  [...between].flatMap(([key, { words, version }]) => (words.isOnDisk(version) ? [] : [{ key }])),
);
handsOver(give);
keptTextsStore.subscribe((now, before) => {
  // Somebody else works here: none of it comes back to them.
  if (now.editors === before.editors) return;
  for (const held of between.values()) loosen(held);
  between.clear();
});

/** Test-only. */
export function resetKeptBetweenForTest(): void {
  between.clear();
  left.clear();
}
