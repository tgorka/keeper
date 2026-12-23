import { readFileSync } from "node:fs";
import { within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ATLAS_CARD_PAGE } from "../../vite.atlas-card.config";
import { NOT_OPENED, NOT_TAKEN, OPENED, SESSION_OVER, startCard } from "./card";
import vectors from "./card.vectors.json";
import { PAGE_METHODS, readCard } from "./contract";
import { NO_CARD, NO_TITLE, NOT_AVAILABLE, READING } from "./view";

interface Sent {
  jsonrpc: "2.0";
  id?: number | string;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
}

const link = (end: string) => `keeper://d/harbor/node/01JH00000000000000000000${end}`;
const vector = (name: string) => {
  const found = vectors.cards.find((one) => one.name === name);
  if (found === undefined) throw new Error(`no vector "${name}"`);
  return found.card;
};
const LIST = "a collection with its first members";

/** The card in a frame of its own, with this test as its host. */
let frame: HTMLIFrameElement;
let sent: Sent[];
/** The page's resize observer: what it watches, and how to make it see a change. */
let watched: Element[];
let resized: (() => void)[];

function cardWindow(): Window & typeof globalThis {
  return frame.contentWindow as Window & typeof globalThis;
}
const page = () => within(cardWindow().document.body);
const shown = () => cardWindow().document.getElementById("card")?.textContent ?? "";
const said = () => cardWindow().document.getElementById("said")?.textContent;

/** A message as T3 relays it: made inside the frame, so not `isTrusted`, with a `source` it sets. */
function post(message: object, source: unknown = cardWindow().parent): void {
  const event = new (cardWindow().MessageEvent)("message", {
    data: { jsonrpc: "2.0", ...message },
  });
  Object.defineProperty(event, "source", { value: source });
  cardWindow().dispatchEvent(event);
}

const settled = () => new Promise((resolve) => setTimeout(resolve, 0));
const asked = (method: string) => sent.filter((message) => message.method === method);
async function answer(message: Sent | undefined, reply: object): Promise<void> {
  if (message === undefined) throw new Error("nothing was asked");
  post({ id: message.id, ...reply });
  await settled();
}
const take = (message: Sent | undefined) => answer(message, { result: {} });
const refuse = (message: Sent | undefined) =>
  answer(message, { error: { code: -32000, message: "Request failed." } });
const last = (method: string) => asked(method).pop();
const lastPick = () => last("ui/update-model-context");

const result = (structuredContent: unknown) =>
  post({ method: "ui/notifications/tool-result", params: { content: [], structuredContent } });
async function show(card: unknown): Promise<void> {
  await answer(asked("ui/initialize")[0], { result: { hostContext: { theme: "dark" } } });
  result(card);
}
const button = (name: string) => page().getByRole("button", { name });
const pressed = (name: string) => button(name).getAttribute("aria-pressed");

beforeEach(() => {
  vi.stubGlobal("CSS", { supports: () => true });
  sent = [];
  watched = [];
  resized = [];
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly seen: () => void) {}
      observe(element: Element) {
        watched.push(element);
        resized.push(this.seen);
      }
    },
  );
  frame = document.createElement("iframe");
  document.body.append(frame);
  const view = cardWindow();
  // The frame's real parent: under Vitest the global `window` is another object.
  vi.spyOn(view.parent, "postMessage").mockImplementation(((message: Sent) => {
    sent.push(message);
  }) as typeof view.parent.postMessage);
  view.document.body.innerHTML = '<main id="card"></main><p id="said" role="status"></p>';
  view.matchMedia = (() => ({ matches: false })) as unknown as typeof view.matchMedia;
  startCard(view);
});

afterEach(() => {
  frame.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the atlas card", () => {
  it.each(vectors.cards)("draws $name as text, and posts only what the contract lists", async ({
    card,
  }) => {
    await show(card);
    for (const stone of readCard(card)?.stones ?? []) {
      if (stone.state === "unavailable") {
        expect(shown()).toContain(NOT_AVAILABLE);
        continue;
      }
      const members = (stone.members ?? []).flatMap(({ kind, title }) => [kind, title]);
      for (const text of [stone.kind, stone.title, ...stone.path, stone.date ?? "", ...members]) {
        expect(shown()).toContain(text);
      }
    }
    const { document } = cardWindow();
    expect(document.querySelector("#card :is(img, script, a, b, [href], [src], form)")).toBeNull();
    for (const one of document.querySelectorAll("button")) one.click();
    await settled();
    for (const { method } of sent) expect(PAGE_METHODS).toContain(method);
  });

  it.each(vectors.refused)("draws nothing of $name", async ({ card }) => {
    await show(card);
    expect(shown()).toBe(NO_CARD);
  });

  it("keeps the order given, and offers no act on an unavailable stone", async () => {
    const card = vector("twelve stones, two unavailable");
    await show(card);
    const items = page().getAllByRole("listitem");
    expect(items).toHaveLength(12);
    items.forEach((item, index) => {
      const stone = card.stones[index];
      expect(item.textContent).toContain(stone?.title ?? NOT_AVAILABLE);
      expect(within(item).queryAllByRole("button")).toHaveLength(stone?.title ? 2 : 0);
    });
  });

  it("names each act of a stone the answer had no room to name", async () => {
    await show(vector("twelve of the longest links with nothing left to cut"));
    expect(page().getAllByText(NO_TITLE)).toHaveLength(12);
    for (const act of ["Pick stone 12 for the agent", "Open stone 1 in keeper"]) button(act);
    const names = page()
      .getAllByRole("button")
      .map((one) => one.getAttribute("aria-label"));
    expect(new Set(names).size).toBe(24);
  });

  it("says what a collection holds, how many members are not shown and when it was read", async () => {
    await show(vector(LIST));
    expect(shown()).toContain("27 entries, 3 collections");
    expect(shown()).toContain("and 22 more");
    const time = cardWindow().document.querySelector("time");
    expect(time?.dateTime).toBe(new Date(vector(LIST).as_of_ms).toISOString());
  });

  it("holds a place for each different link until the answer comes, and draws it once", async () => {
    await answer(asked("ui/initialize")[0], { result: {} });
    const links = [link("01"), link("02"), link("01")];
    post({ method: "ui/notifications/tool-input", params: { arguments: { links } } });
    expect(shown()).toBe(READING);
    expect(cardWindow().document.querySelectorAll(".place")).toHaveLength(2);
    result(vector("one stone"));
    expect(shown()).toContain("Tide tables");
    result(vector(LIST));
    expect(shown()).not.toContain("Boat 1");
    expect(shown()).toContain("Tide tables");
  });

  it("marks a pick only once the host took it, and clears the last one taken back", async () => {
    await show(vector(LIST));
    button("Pick Boats for the agent").click();
    expect(pressed("Pick Boats for the agent")).toBe("false");
    await take(lastPick());
    expect(pressed("Pick Boats for the agent")).toBe("true");
    button("Pick Boat 1 for the agent").click();
    await take(lastPick());
    expect(said()).toBe("The agent gets 2 picks with your next message.");
    button("Pick Boats for the agent").click();
    await take(lastPick());
    button("Pick Boat 1 for the agent").click();
    await take(lastPick());
    expect(pressed("Pick Boat 1 for the agent")).toBe("false");
    expect(asked("ui/update-model-context").map(({ params }) => params)).toEqual([
      { structuredContent: { keeper_picked: [link("02")] } },
      { structuredContent: { keeper_picked: [link("02"), link("10")] } },
      { structuredContent: { keeper_picked: [link("10")] } },
      {},
    ]);
  });

  it("sends one update at a time, so that the last the host takes is the person's last", async () => {
    await show(vector(LIST));
    button("Pick Boats for the agent").click();
    button("Pick Boat 1 for the agent").click();
    button("Pick Boats for the agent").click();
    expect(asked("ui/update-model-context")).toHaveLength(1);
    await take(lastPick());
    expect(asked("ui/update-model-context")).toHaveLength(2);
    expect(lastPick()?.params).toEqual({ structuredContent: { keeper_picked: [link("10")] } });
    await take(lastPick());
    expect(asked("ui/update-model-context")).toHaveLength(2);
    expect(pressed("Pick Boats for the agent")).toBe("false");
    expect(pressed("Pick Boat 1 for the agent")).toBe("true");
  });

  it("marks nothing the host refused, says so, and can pick again", async () => {
    await show(vector("one stone"));
    const name = "Pick Tide tables for the agent";
    button(name).click();
    await refuse(lastPick());
    expect(pressed(name)).toBe("false");
    expect(shown()).toContain(NOT_TAKEN);
    expect(said()).toBe(NOT_TAKEN);
    button(name).click();
    await take(lastPick());
    expect(pressed(name)).toBe("true");
    expect(shown()).not.toContain(NOT_TAKEN);
  });

  it("says on each stone whose pick was lost, and on no other, that it was", async () => {
    await show(vector(LIST));
    const items = page().getAllByRole("listitem");
    const boats = cardWindow().document.querySelector(".stone > .row");
    button("Pick Boats for the agent").click();
    button("Pick Boat 1 for the agent").click();
    await take(lastPick());
    await refuse(lastPick());
    expect(pressed("Pick Boats for the agent")).toBe("true");
    expect(boats?.textContent).not.toContain(NOT_TAKEN);
    expect(items[1]?.textContent).toContain(NOT_TAKEN);
    button("Pick Boat 2 for the agent").click();
    expect(shown()).not.toContain(NOT_TAKEN);
    button("Pick Boat 1 for the agent").click();
    await refuse(lastPick());
    expect(items[1]?.textContent).toContain(NOT_TAKEN);
    expect(items[2]?.textContent).toContain(NOT_TAKEN);
    expect(pressed("Pick Boats for the agent")).toBe("true");
  });

  it("reports its height once for each change", async () => {
    const main = cardWindow().document.getElementById("card") as HTMLElement;
    const measured = vi.spyOn(main, "getBoundingClientRect");
    const tall = (height: number) => {
      measured.mockReturnValue({ height } as DOMRect);
      for (const seen of resized) seen();
    };
    tall(100);
    expect(asked("ui/notifications/size-changed")).toHaveLength(0);
    await show(vector("one stone"));
    tall(100);
    tall(140.2);
    tall(140.2);
    const heights = asked("ui/notifications/size-changed").map(({ params }) => params);
    expect(heights).toEqual([{ height: 100 }, { height: 141 }]);
    expect(watched).toEqual([main]);
  });

  it("asks keeper to open the one link, once, and says what came of it", async () => {
    await show(vector("one stone"));
    const open = button("Open Tide tables in keeper");
    const call = () => last("tools/call");
    open.click();
    open.click();
    expect(asked("tools/call").map(({ params }) => params)).toEqual([
      { name: "open_in_atlas", arguments: { link: link("01") } },
    ]);
    await answer(call(), { result: { content: [], structuredContent: { opened: true } } });
    expect(shown()).toContain(OPENED);

    const failed = (text: string) => ({ result: { isError: true, content: [{ text }] } });
    open.click();
    await answer(call(), failed("unavailable: keeper is not running with its wire on"));
    expect(shown()).toContain("keeper is not running with its wire on");
    expect(shown()).not.toContain("unavailable:");
    open.click();
    await answer(call(), failed("x".repeat(500)));
    expect(shown()).toContain(NOT_OPENED);

    open.click();
    await refuse(call());
    expect(shown()).toContain(SESSION_OVER);
    expect(shown()).toContain("Tide tables");
    expect(shown()).toContain("Read ");
  });

  it("hears its parent alone, and answers the teardown it waits for", async () => {
    await show(vector("one stone"));
    const before = sent.length;
    post({ id: "t3-host-0", method: "ui/resource-teardown", params: {} }, cardWindow());
    expect(sent).toHaveLength(before);
    post({ id: "t3-host-0", method: "ui/resource-teardown", params: {} });
    expect(sent[sent.length - 1]).toEqual({ jsonrpc: "2.0", id: "t3-host-0", result: {} });
  });

  it("follows a change of the host's theme", async () => {
    await show(vector("one stone"));
    const { style } = cardWindow().document.documentElement;
    expect(style.colorScheme).toBe("dark");
    post({ method: "ui/notifications/host-context-changed", params: { theme: "light" } });
    expect(style.colorScheme).toBe("light");
  });
});

it("is built with no way to say, open, save or read anything else, and no address", () => {
  const built = readFileSync(ATLAS_CARD_PAGE, "utf8");
  for (const method of PAGE_METHODS) expect(built).toContain(method);
  for (const word of [
    ...["ui/message", "ui/open-link", "ui/download-file", "resources/read"],
    ...["innerHTML", "fetch(", "XMLHttpRequest", "WebSocket", "http:", "https:", "url("],
  ]) {
    expect(built, word).not.toContain(word);
  }
});
