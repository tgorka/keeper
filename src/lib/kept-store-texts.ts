/**
 * Texts that a store of this page holds, whether an editor shows them or not. As those of an editor they are on this device once
 * keeper quits or locks, among the unsaved texts of whoever typed them (`kept-texts.ts`), and nothing is written before.
 */
import { workBegan, writesWhenAsked } from "@/lib/draft-writes";
import { HeldWords, keptTextsStore } from "@/lib/kept-texts";

export interface StoreText {
  /** What it belongs to, as no other text does. */
  of: string;
  /** What the person reads above it in the list of unsaved texts. */
  name: string;
  text: string;
  /** What stood there before the person changed it. */
  base?: string;
}

/**
 * Answers what the store calls with all it holds, at every change of it. A text that is there no more was sent, saved or given up.
 * `forget` empties the store, because somebody else may work here from now on: what stood in it stays with whoever typed it.
 */
export function keepsTextsOf(forget: () => void): (now: readonly StoreText[]) => void {
  const held = new Map<string, StoreText & { words: HeldWords; version: number }>();
  const rescue = (isHere: boolean) => {
    for (const { words, text, version, base } of held.values()) {
      words.rescue(text, version, isHere, base);
    }
  };
  writesWhenAsked(() => rescue(true));
  keptTextsStore.subscribe((now, before) => {
    if (now.editors === before.editors || held.size === 0) return;
    rescue(false);
    held.clear();
    forget();
  });
  return (now) => {
    const stands = new Set(now.map(({ of }) => of));
    for (const [of, { words, version }] of held) {
      if (stands.has(of)) continue;
      held.delete(of);
      words.saved(version);
    }
    for (const one of now) {
      const last = held.get(one.of);
      if (last?.text === one.text && last.name === one.name) continue;
      const words =
        last?.words ?? new HeldWords("typed", one.of, () => held.get(one.of)?.name ?? one.name);
      // Decided with the first word: these are of whoever works here now.
      void words.turn;
      held.set(one.of, { ...one, words, version: (last?.version ?? 0) + 1 });
      workBegan();
    }
  };
}
