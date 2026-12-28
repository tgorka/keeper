/**
 * Typed words that are written nowhere until they are sent or saved: a form's, an edited message's, an answer's in a thread. There are
 * ends that ask no page (the system's own Quit, a window that closes, a phone that puts keeper away), so whoever has such words says that
 * the person types, and hands them over when they are asked for: `close-report.ts` asks after a pause in the typing and before its
 * window goes. It imports nothing, and at a key it only says so.
 */
const hands = new Set<() => void>();
const typists = new Set<() => void>();

/** `give` gives what it has to `kept-texts.ts`, whenever {@link handOver} asks, until the answer is called. */
export function handsOver(give: () => void): () => void {
  hands.add(give);
  return () => {
    hands.delete(give);
  };
}

/** Have everybody hand over what they have now. What was saved, sent or given up they have no more. */
export function handOver(): void {
  for (const give of hands) give();
}

/** The person typed words that somebody will hand over. */
export function typedOn(): void {
  for (const hear of typists) hear();
}

/** `hear` hears of {@link typedOn}, until the answer is called. */
export function followTyping(hear: () => void): () => void {
  typists.add(hear);
  return () => {
    typists.delete(hear);
  };
}

/** The editors that have words nobody sent or saved. */
let editors = 0;
const watchers = new Set<() => void>();

/** An editor has such words from now on, until the answer is called. */
export function hasWords(): () => void {
  const say = (more: number) => {
    editors += more;
    for (const watch of watchers) watch();
  };
  say(1);
  return () => say(-1);
}

/** Whether any editor of this page has. */
export const anyWords = (): boolean => editors > 0;

export function followWords(watch: () => void): () => void {
  watchers.add(watch);
  return () => {
    watchers.delete(watch);
  };
}
