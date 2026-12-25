/**
 * Test-only: a page model of whole lines, for tests of the session alone. An added element is written
 * at the end of its band; `replace` raises the revision; undo takes the last own act back by id.
 */
import type { PageChange, PageDoc, PageModel, PageOp, TextSplice } from "../types";
import { applySplices, stroke } from "./page-fixture";
import { readPageLine } from "./page-lines";

const doc = (text: string): PageDoc => ({
  meta: { title: /<title>(.*?)<\/title>/.exec(text)?.[1] ?? "", template: "ruled", width: 1200 },
  bands: text
    .split("\n")
    .map(readPageLine)
    .flatMap((line) => (line.kind === "band" && line.id !== null ? [{ id: line.id }] : [])),
  elements: new Map(),
});

export function fakeModel(first: string): PageModel {
  let text = first;
  const added: string[] = [];
  const listeners = new Set<(change: PageChange) => void>();
  const tell = (origin: PageChange["origin"]) => {
    const change = { doc: doc(text), touched: null, bandsChanged: true, origin };
    for (const listener of listeners) listener(change);
  };
  const commit = (splices: TextSplice[], origin: PageChange["origin"]) => {
    text = applySplices(text, splices);
    tell(origin);
    return splices;
  };
  const lineOf = (id: string): { from: number; to: number; rev: number } | null => {
    let from = 0;
    for (const raw of text.split("\n")) {
      const line = readPageLine(raw);
      if (line.id === id) return { from, to: from + raw.length + 1, rev: line.rev };
      from += raw.length + 1;
    }
    return null;
  };
  const splicesFor = (op: PageOp): TextSplice[] => {
    switch (op.kind) {
      case "add":
        return op.elements.map((element) => {
          const open = lineOf(element.band);
          if (open === null) throw new Error(`no band ${element.band}`);
          const at = text.indexOf("</section>", open.from);
          added.push(element.id);
          return { from: at, to: at, insert: `${stroke(element.id)}\n` };
        });
      case "replace":
        return op.elements.map((element) => {
          const line = lineOf(element.id);
          if (line === null) throw new Error(`no element ${element.id}`);
          return { from: line.from, to: line.to, insert: `${stroke(element.id, line.rev + 1)}\n` };
        });
      case "remove":
        return op.ids.flatMap((id) => {
          const line = lineOf(id);
          return line === null ? [] : [{ from: line.from, to: line.to, insert: "" }];
        });
      default:
        throw new Error(`the fake model does not know ${op.kind}`);
    }
  };
  return {
    get doc() {
      return doc(text);
    },
    get text() {
      return text;
    },
    get canUndo() {
      return added.length > 0;
    },
    canRedo: false,
    apply(op) {
      const one = Array.isArray(op) ? op[0] : op;
      return commit(splicesFor(one as PageOp), "local");
    },
    undo() {
      const id = added.pop();
      return id === undefined ? [] : commit(splicesFor({ kind: "remove", ids: [id] }), "undo");
    },
    redo: () => [],
    acceptRemote(next) {
      text = next;
      tell("remote");
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}
