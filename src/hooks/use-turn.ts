import { useRef } from "react";
import { useStore } from "zustand";
import { keptTextsStore } from "@/lib/kept-texts";

/**
 * The key of whatever a person writes in: files, nodes, notes, chats, sessions, in each window. Put it on
 * the element that all of those stand under. It is another one when somebody else may be here, and then
 * nothing that was mounted goes on into their time (`keeper/src/authors.rs`).
 *
 * `holds` while what stands there is Settings: people sign in there, and it holds nobody's words. It goes
 * down as soon as something else is shown.
 *
 * `src/test/turn-roots.test.ts` names the places, and fails where an editor stands outside them.
 */
export function useEditorsKey(holds = false): number {
  const now = useStore(keptTextsStore, (state) => state.editors);
  const shown = useRef(now);
  if (!holds) shown.current = now;
  return shown.current;
}
