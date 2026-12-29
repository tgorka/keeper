/**
 * The page model as the surface gets it: what this person does on it reaches the session as the exact
 * splices and as an act that can be done again, without the surface knowing of a session.
 */
import { actBetween, type PageAct } from "../acts";
import type { PageChange, PageModel, PageOp, TextSplice } from "../types";

/** One act of this person: the text before it, what it changed there, and what it did to the page. */
export type LocalChange = (
  before: string,
  splices: readonly TextSplice[],
  act: PageAct,
  /** It may not be sent any more: it stays on this device. */
  kept: boolean,
) => void;

export function watchedModel(
  inner: PageModel,
  onLocal: LocalChange,
  mayWrite: () => boolean,
  /** Whether what may not be sent any more is kept (an older version of a page keeps nothing). */
  keeps = false,
): PageModel {
  let last: PageChange | null = null;
  inner.subscribe((change) => {
    last = change;
  });
  const act = (what: () => readonly TextSplice[], kept: boolean): readonly TextSplice[] => {
    const { text, doc } = inner;
    last = null;
    const splices = what();
    if (splices.length > 0) {
      const { touched = null, moved, taken } = (last as PageChange | null) ?? {};
      const movedFrom = taken === undefined ? undefined : [...taken.keys()];
      onLocal(text, splices, actBetween(doc, inner.doc, touched, moved, movedFrom), kept);
    }
    return splices;
  };
  const written = (what: () => readonly TextSplice[]) => (mayWrite() ? act(what, false) : []);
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
    apply: (op) => written(() => inner.apply(op)),
    keep: keeps
      ? (op: PageOp | readonly PageOp[]) => act(() => inner.apply(op), !mayWrite())
      : undefined,
    takeIn: () => written(() => inner.takeIn?.() ?? []),
    undo: () => written(() => inner.undo()),
    redo: () => written(() => inner.redo()),
    acceptRemote: (next, splices) => inner.acceptRemote(next, splices),
    subscribe: (listener) => inner.subscribe(listener),
  };
}

/** The same page for somebody who may only read: nothing they do reaches it. */
export function readingModel(inner: PageModel): PageModel {
  const nothing = () => [];
  return {
    get doc() {
      return inner.doc;
    },
    get text() {
      return inner.text;
    },
    canUndo: false,
    canRedo: false,
    apply: nothing,
    undo: nothing,
    redo: nothing,
    acceptRemote: nothing,
    subscribe: (listener) => inner.subscribe(listener),
  };
}
