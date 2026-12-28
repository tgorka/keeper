/**
 * Who finishes the close of a node's own window (`journey_window.rs`): its page, for as long as somebody here holds it, and the system
 * alone where nobody does. A window has one hold, so of several who ask for it one is heard: the file that has a question of its own
 * before the page, which only has words to hand over.
 */
import { logFailure } from "@/lib/failure";
import { anyWords, followWords } from "@/lib/hand-over";
import { journeyHoldClose } from "@/lib/ipc/client";

const holders: (() => void)[] = [];

const tell = () => {
  journeyHoldClose(holders[0] ?? null).catch(logFailure("journey.holdClose"));
};

function hold(asked: () => void, isFirst: boolean): () => void {
  const before = holders[0];
  if (isFirst) holders.unshift(asked);
  else holders.push(asked);
  if (holders[0] !== before) tell();
  return () => {
    const was = holders[0];
    holders.splice(holders.indexOf(asked), 1);
    if (holders[0] !== was) tell();
  };
}

/** `asked` is called when the person closes the window, and closes it itself, until the answer is called. */
export const holdsClose = (asked: () => void) => hold(asked, true);

/** Hold the close, for `closes`, while an editor of this page has words that nobody sent or saved; until the answer is called. */
export function holdsCloseForWords(closes: () => void): () => void {
  let release: (() => void) | null = null;
  const look = () => {
    if (anyWords() === (release !== null)) return;
    release?.();
    release = release === null ? hold(closes, false) : null;
  };
  look();
  const unfollow = followWords(look);
  return () => {
    unfollow();
    release?.();
  };
}
