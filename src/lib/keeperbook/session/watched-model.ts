/**
 * The page model as the surface gets it: what this person does on it reaches the session as the exact
 * splices, without the surface knowing of a session.
 */
import type { PageModel, TextSplice } from "../types";

/** One act of this person: the text before it and what it changed there. */
export type LocalChange = (before: string, splices: readonly TextSplice[]) => void;

export function watchedModel(
  inner: PageModel,
  onLocal: LocalChange,
  mayWrite: () => boolean,
  /** Takes what may not be sent any more; without it nothing is kept (an older version of a page). */
  onKept?: LocalChange,
): PageModel {
  const act = (what: () => readonly TextSplice[]): readonly TextSplice[] => {
    if (!mayWrite()) return [];
    const before = inner.text;
    const splices = what();
    if (splices.length > 0) onLocal(before, splices);
    return splices;
  };
  const keep: PageModel["keep"] =
    onKept === undefined
      ? undefined
      : (op) => {
          if (mayWrite()) return act(() => inner.apply(op));
          const before = inner.text;
          const splices = inner.apply(op);
          if (splices.length > 0) onKept(before, splices);
          return splices;
        };
  return {
    get doc() {
      return inner.doc;
    },
    get text() {
      return inner.text;
    },
    get canUndo() {
      return inner.canUndo;
    },
    get canRedo() {
      return inner.canRedo;
    },
    apply: (op) => act(() => inner.apply(op)),
    keep,
    undo: () => act(() => inner.undo()),
    redo: () => act(() => inner.redo()),
    acceptRemote: (next, splices) => inner.acceptRemote(next, splices),
    subscribe: (listener) => inner.subscribe(listener),
  };
}
