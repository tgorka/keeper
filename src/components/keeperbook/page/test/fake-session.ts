/** Test-only: an open page on the real model, with a session that answers as a test tells it to. */
import { newPageText } from "@/lib/keeperbook/format";
import { createPageModel } from "@/lib/keeperbook/page-model";
import type {
  PageElement,
  PageModel,
  PageSession,
  PageSessionState,
  PageTemplate,
} from "@/lib/keeperbook/types";

export interface FakeSession extends PageSession {
  tell(change: Partial<PageSessionState>): void;
  readonly touched: (string | null)[];
  readonly added: string[];
  flushed: number;
  /** What `imageUrl` answers for each address; `null` for the rest. */
  readonly images: Map<string, string>;
  /** Applies something as another person does: to a model of their own, whose text then comes here. */
  elsewhere(act: (model: PageModel) => void): void;
}

export function fakeSession(
  elements: readonly PageElement[] = [],
  options: { readonly template?: PageTemplate; readonly title?: string } = {},
): FakeSession {
  let count = 0;
  const newId = () => {
    count += 1;
    return `b${String(count).padStart(9, "0")}`;
  };
  const model = createPageModel(
    newPageText(
      { title: options.title ?? "North ridge", template: options.template ?? "dots" },
      newId,
    ),
  );
  if (elements.length > 0) {
    const bands = model.doc.bands;
    const placed = elements.map((element) => ({
      ...element,
      // `band` counts rows here, so that a test needs no ids of bands.
      band: /^\d+$/.test(element.band) ? bands[Number(element.band)].id : element.band,
    }));
    const other = createPageModel(model.text);
    other.apply({ kind: "add", elements: placed });
    model.acceptRemote(other.text);
  }
  let state: PageSessionState = {
    save: "saved",
    live: true,
    writable: true,
    peers: [],
    bytes: 1000,
    message: null,
  };
  const listeners = new Set<(state: PageSessionState) => void>();
  const session: FakeSession = {
    model,
    get state() {
      return state;
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    tell(change) {
      state = { ...state, ...change };
      for (const listener of listeners) listener(state);
    },
    touched: [],
    added: [],
    flushed: 0,
    images: new Map(),
    touch(id) {
      session.touched.push(id);
    },
    imageUrl: async (src) => session.images.get(src) ?? null,
    async addImage(_file, name) {
      session.added.push(name);
      return `assets/picture${session.added.length}.png`;
    },
    async flush() {
      session.flushed += 1;
    },
    close: async () => undefined,
    elsewhere(act) {
      const other = createPageModel(model.text);
      act(other);
      model.acceptRemote(other.text);
    },
  };
  return session;
}

export const textOn = (row: number, html: string, id = "t000000001"): PageElement => ({
  type: "text",
  id,
  rev: 1,
  band: String(row),
  x: 80,
  y: 0,
  w: 480,
  ink: "ink",
  size: "body",
  html,
});

export const strokeOn = (row: number, x: number, id = "s000000001"): PageElement => ({
  type: "stroke",
  id,
  rev: 1,
  band: String(row),
  x,
  y: 4,
  kind: "pen",
  ink: "ink",
  width: 2.4,
  points: [0, 0, 100, 50, 200, 0],
  pressure: null,
});

export const imageOn = (row: number, src: string, alt = "", id = "i000000001"): PageElement => ({
  type: "image",
  id,
  rev: 1,
  band: String(row),
  x: 100,
  y: 0,
  w: 300,
  h: 200,
  src,
  alt,
});
