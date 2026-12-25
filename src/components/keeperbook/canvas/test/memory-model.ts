import { newPageText } from "@/lib/keeperbook/format";
import { createPageModel } from "@/lib/keeperbook/page-model";
import {
  NEW_PAGE_BANDS,
  type PageChange,
  type PageDoc,
  type PageMeta,
  type PageModel,
  type PageOp,
} from "@/lib/keeperbook/types";

let pages = 0;

/** The real page model over a page of its own, for the surface's tests and its study in `dev/`: it also says what was asked of it. */
export class MemoryModel implements PageModel {
  /** Every call of `apply` that changed something, as it came. */
  readonly acts: (readonly PageOp[])[] = [];
  private readonly inner: PageModel;

  constructor(meta: Partial<PageMeta> = {}, bands = NEW_PAGE_BANDS) {
    pages += 1;
    const page = pages.toString(36);
    let count = 0;
    const newId = () => {
      count += 1;
      return `b${page}x${count.toString(36)}`.padEnd(10, "0");
    };
    this.inner = createPageModel(newPageText({ title: "Page", ...meta, bands }, newId));
  }

  get doc(): PageDoc {
    return this.inner.doc;
  }
  get text() {
    return this.inner.text;
  }
  get canUndo() {
    return this.inner.canUndo;
  }
  get canRedo() {
    return this.inner.canRedo;
  }

  apply(op: PageOp | readonly PageOp[]) {
    const splices = this.inner.apply(op);
    if (splices.length > 0) {
      this.acts.push("kind" in op ? [op] : op);
    }
    return splices;
  }

  undo() {
    return this.inner.undo();
  }

  redo() {
    return this.inner.redo();
  }

  /** Somebody else's act, on a page of theirs; its text then comes here. */
  remote(...ops: PageOp[]) {
    const theirs = createPageModel(this.text);
    theirs.apply(ops);
    this.inner.acceptRemote(theirs.text);
  }

  acceptRemote(text: string) {
    this.inner.acceptRemote(text);
  }

  subscribe(listener: (change: PageChange) => void) {
    return this.inner.subscribe(listener);
  }
}
