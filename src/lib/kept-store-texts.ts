/**
 * Texts that a store of this page holds, whether an editor shows them or not. As those of an editor they are on this device soon after
 * the person pauses, and before the window goes (`hand-over.ts`): among the unsaved texts of whoever typed them (`kept-texts.ts`).
 */
import { workBegan, writesWhenAsked } from "@/lib/draft-writes";
import { handsOver, typedOn } from "@/lib/hand-over";
import { ofAccounts } from "@/lib/kept-accounts";
import { HeldWords, keptTextsStore, TYPED } from "@/lib/kept-texts";

export interface StoreText {
  /** What it belongs to, as no other text does. */
  of: string;
  /** What the person reads above it in the list of unsaved texts. */
  name: string;
  text: string;
  /** What stood there before the person changed it. */
  base?: string;
  /** The Matrix accounts it is for, by keeper's ids. */
  accounts?: readonly string[];
}

export interface StoreTexts {
  /** What the store holds now, said at every change of it. A text that is there no more was sent, saved or given up. */
  now(texts: readonly StoreText[]): void;
  /** This one goes from the store though nobody said that it is over: from here on it waits with the other unsaved texts. */
  leave(of: string): void;
}

/** `forget` empties the store, because somebody else may work here from now on: what stood in it stays with whoever typed it. */
export function keepsTextsOf(forget: () => void): StoreTexts {
  const held = new Map<string, StoreText & { words: HeldWords; version: number }>();
  const rescue = (
    { words, text, version, base, accounts }: StoreText & { words: HeldWords; version: number },
    isHere: boolean,
  ) => {
    if (accounts !== undefined && accounts.length > 0) words.nodeId = ofAccounts(accounts);
    words.rescue(text, version, isHere, base);
  };
  const give = () => {
    for (const one of held.values()) rescue(one, true);
  };
  writesWhenAsked(give, () =>
    [...held].flatMap(([key, { words, version }]) => (words.isOnDisk(version) ? [] : [{ key }])),
  );
  handsOver(give);
  keptTextsStore.subscribe((now, before) => {
    if (now.editors === before.editors || held.size === 0) return;
    for (const one of held.values()) rescue(one, false);
    held.clear();
    forget();
  });
  return {
    now: (texts) => {
      const stands = new Set(texts.map(({ of }) => of));
      for (const [of, { words, version }] of held) {
        if (stands.has(of)) continue;
        held.delete(of);
        words.saved(version);
      }
      for (const one of texts) {
        const last = held.get(one.of);
        if (last?.text === one.text && last.name === one.name) continue;
        const words =
          last?.words ?? new HeldWords(TYPED, one.of, () => held.get(one.of)?.name ?? one.name);
        // Decided with the first word: these are of whoever works here now.
        void words.turn;
        held.set(one.of, { ...one, words, version: (last?.version ?? 0) + 1 });
        workBegan();
        typedOn();
      }
    },
    leave: (of) => {
      const one = held.get(of);
      held.delete(of);
      if (one !== undefined) rescue(one, false);
    },
  };
}
