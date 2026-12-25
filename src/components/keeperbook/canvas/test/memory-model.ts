import {
  type Band,
  NEW_PAGE_BANDS,
  type PageChange,
  type PageDoc,
  type PageElement,
  type PageMeta,
  type PageModel,
  type PageOp,
} from "@/lib/keeperbook/types";

let count = 0;
const freshId = () => {
  count += 1;
  return `m${count.toString(36).padStart(9, "0")}`;
};

const RANK = { marker: 1, text: 2, pen: 3, shape: 3, image: 0 } as const;
const rank = (e: PageElement) => RANK[e.type === "stroke" ? e.kind : e.type];

interface Act {
  readonly before: PageDoc;
  readonly after: PageDoc;
}

/**
 * A page in memory for the surface's tests and its study in `dev/`: the contract of `PageModel` without a file. Its undo is a
 * snapshot, which is enough for one person; undo beside others is the real model's to prove.
 */
export class MemoryModel implements PageModel {
  doc: PageDoc;
  readonly text = "";
  /** Every call of `apply`, as it came. */
  readonly acts: (readonly PageOp[])[] = [];
  private past: Act[] = [];
  private future: Act[] = [];
  private readonly listeners = new Set<(change: PageChange) => void>();

  constructor(meta: Partial<PageMeta> = {}, bands = NEW_PAGE_BANDS) {
    this.doc = {
      meta: { title: "Page", template: "dots", width: 1200, ...meta },
      bands: Array.from({ length: bands }, () => ({ id: freshId() })),
      elements: new Map(),
    };
  }

  get canUndo() {
    return this.past.length > 0;
  }
  get canRedo() {
    return this.future.length > 0;
  }

  private run(ops: readonly PageOp[]): { doc: PageDoc; touched: Set<string> } {
    let { meta, bands } = this.doc;
    const elements = new Map(this.doc.elements);
    const touched = new Set<string>();
    for (const op of ops) {
      switch (op.kind) {
        case "add":
        case "replace":
          for (const element of op.elements) {
            if (!bands.some((b) => b.id === element.band)) {
              throw new Error(`no band ${element.band}`);
            }
            const old = elements.get(element.id);
            if ((op.kind === "add") === (old !== undefined)) {
              throw new Error(`${op.kind} of ${element.id}`);
            }
            elements.set(element.id, { ...element, rev: (old?.rev ?? 0) + 1 });
            touched.add(element.id);
          }
          break;
        case "remove":
          for (const id of op.ids) {
            elements.delete(id);
            touched.add(id);
          }
          break;
        case "room": {
          const at = op.before === null ? bands.length : bands.findIndex((b) => b.id === op.before);
          const more: Band[] = Array.from({ length: op.count }, () => ({ id: freshId() }));
          bands = [...bands.slice(0, at), ...more, ...bands.slice(at)];
          break;
        }
        case "close": {
          const used = new Set([...elements.values()].map((e) => e.band));
          bands = bands.filter((b) => !op.bands.includes(b.id) || used.has(b.id));
          break;
        }
        case "meta":
          meta = { ...meta, ...op.meta };
          break;
        case "text": {
          const old = elements.get(op.id);
          if (old?.type === "text") {
            elements.set(op.id, { ...old, html: op.html });
            touched.add(op.id);
          }
          break;
        }
      }
    }
    // The file's order: by layer, then by band.
    const row = new Map(bands.map((b, i) => [b.id, i]));
    const sorted = [...elements.values()].sort(
      (a, b) => rank(a) - rank(b) || (row.get(a.band) ?? 0) - (row.get(b.band) ?? 0),
    );
    return { doc: { meta, bands, elements: new Map(sorted.map((e) => [e.id, e])) }, touched };
  }

  private show(doc: PageDoc, touched: Set<string> | null, origin: PageChange["origin"]) {
    const bandsChanged = doc.bands !== this.doc.bands;
    this.doc = doc;
    for (const listener of [...this.listeners]) {
      listener({ doc, touched, bandsChanged, origin });
    }
  }

  apply(op: PageOp | readonly PageOp[]) {
    const ops = "kind" in op ? [op] : op;
    this.acts.push(ops);
    const before = this.doc;
    const { doc, touched } = this.run(ops);
    this.past.push({ before, after: doc });
    this.future = [];
    this.show(doc, touched, "local");
    return [];
  }

  private step(from: Act[], to: Act[], pick: (act: Act) => PageDoc) {
    const act = from.pop();
    if (act) {
      to.push(act);
      const doc = pick(act);
      const ids = [...new Set([...this.doc.elements.keys(), ...doc.elements.keys()])];
      const touched = ids.filter((id) => this.doc.elements.get(id) !== doc.elements.get(id));
      this.show(doc, new Set(touched), "undo");
    }
    return [];
  }

  undo() {
    return this.step(this.past, this.future, (act) => act.before);
  }

  redo() {
    return this.step(this.future, this.past, (act) => act.after);
  }

  /** Somebody else's act. */
  remote(...ops: PageOp[]) {
    const { doc, touched } = this.run(ops);
    this.show(doc, touched, "remote");
  }

  acceptRemote() {
    throw new Error("a page in memory has no text");
  }

  subscribe(listener: (change: PageChange) => void) {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}
