import { readFileSync } from "node:fs";
import { within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ATLAS_CARD_PAGE } from "../../vite.atlas-card.config";
import {
  NO_ANSWER,
  NOT_OPENED,
  NOT_TAKEN,
  OPENED,
  SESSION_OVER,
  startCard,
  UNANSWERED_OPEN,
  UNANSWERED_PICK,
} from "./card";
import vectors from "./card.vectors.json";
import { PAGE_METHODS, readCard } from "./contract";
import { NO_CARD, NO_TITLE, NOT_AVAILABLE, READING } from "./view";

interface Sent {
  /** Where it was posted: the `targetOrigin`. */
  to: string;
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

/** The origin of the page that holds the card. */
const HOST = "https://conversation.example";

/** A message as T3 relays it: made inside the frame, so not `isTrusted`, with its page's origin and a `source` it sets. */
function post(message: object, source: unknown = cardWindow().parent, origin = HOST): void {
  const event = new (cardWindow().MessageEvent)("message", {
    data: { jsonrpc: "2.0", ...message },
    origin,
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
const refuse = (message: Sent | undefined, why = "Request failed.") =>
  answer(message, { error: { code: -32000, message: why } });
/** What T3 0.1.17 answers a card whose agent's session is over. */
const T3_SESSION_OVER =
  "The app's thread is not running. Send a message in the thread that created it to use the app again.";
const last = (method: string) => asked(method).pop();
const lastPick = () => last("ui/update-model-context");

const result = (structuredContent: unknown) =>
  post({ method: "ui/notifications/tool-result", params: { content: [], structuredContent } });
async function show(card: unknown): Promise<void> {
  await answer(asked("ui/initialize")[0], { result: { hostContext: { theme: "dark" } } });
  result(card);
}
const button = (name: string) => page().getByRole("button", { name });
/** Every sentence the card shows about an act. */
const notes = () =>
  [...cardWindow().document.querySelectorAll(".note")].map((one) => one.textContent);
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
  vi.spyOn(view.parent, "postMessage").mockImplementation(((
    message: Omit<Sent, "to">,
    to: string,
  ) => {
    sent.push({ ...message, to });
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
    // Only the hello, which holds nothing, goes to whoever is there.
    expect(sent.filter(({ to }) => to !== HOST).map(({ method }) => method)).toEqual([
      "ui/initialize",
    ]);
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

  it.each([
    ["2026-12-21T14:30:00+02:00", "2026-12-21 14:30 +02:00"],
    ["2026-12-21T14:30:59.123Z", "2026-12-21 14:30 UTC"],
    ["2026-12-21 14:30", "2026-12-21 14:30"],
    ["2026-12-21", "2026-12-21"],
    ["2026-12-21T14", "2026-12-21T14"],
    ["the week after the frost", "the week after the frost"],
  ])("says the time %s for people, and whole on hover", async (date, said) => {
    const card = vector("one stone");
    await show({ ...card, stones: card.stones.map((one) => ({ ...one, date })) });
    const counts = cardWindow().document.querySelector<HTMLElement>(".counts");
    expect(counts?.textContent).toBe(said);
    expect(counts?.title).toBe(date);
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
    expect(said()).toBe(`Tide tables: ${NOT_TAKEN}`);
    button(name).click();
    await take(lastPick());
    expect(pressed(name)).toBe("true");
    expect(shown()).not.toContain(NOT_TAKEN);
  });

  it("says in one line which picks were lost, at the first of them", async () => {
    await show(vector(LIST));
    const items = page().getAllByRole("listitem");
    button("Pick Boats for the agent").click();
    button("Pick Boat 1 for the agent").click();
    await take(lastPick());
    await refuse(lastPick());
    expect(pressed("Pick Boats for the agent")).toBe("true");
    expect(notes()).toEqual([`Boat 1: ${NOT_TAKEN}`]);
    expect(items[1]?.textContent).toContain(NOT_TAKEN);
    button("Pick Boat 2 for the agent").click();
    expect(notes()).toEqual([]);
    button("Pick Boat 1 for the agent").click();
    await refuse(lastPick());
    expect(notes()).toEqual([`Boat 1 and 1 more: ${NOT_TAKEN}`]);
    expect(pressed("Pick Boats for the agent")).toBe("true");
  });

  it("keeps one line however many picks and opens are refused late", async () => {
    const card = vector("twelve of the longest links");
    await show({ ...card, stones: card.stones.map((one, n) => ({ ...one, title: `Quay ${n}` })) });
    const acts = page().getAllByRole("button");
    expect(acts).toHaveLength(24);
    for (const act of acts) act.click();
    expect(asked("tools/call")).toHaveLength(12);
    await refuse(lastPick());
    expect(notes()).toEqual([`Quay 0 and 11 more: ${NOT_TAKEN}`]);
    for (const [n, call] of asked("tools/call").entries()) {
      await refuse(call, T3_SESSION_OVER);
      expect(notes()).toEqual([`Quay ${n}: ${SESSION_OVER}`]);
      expect(said()).toBe(`Quay ${n}: ${SESSION_OVER}`);
      const row = button(`Open Quay ${n} in keeper`).closest(".row");
      expect(row?.textContent).toContain(SESSION_OVER);
    }
  });

  it("tells two stones of one title apart by their place", async () => {
    const card = vector("twelve stones, two unavailable");
    const title = "Tide tables";
    const same = (n: number) => n === 1 || n === 4;
    const stones = card.stones.map((one, n) => (same(n) ? { ...one, title } : one));
    await show({ ...card, stones });
    for (const act of [
      "Pick Tide tables, stone 2 for the agent",
      "Open Tide tables, stone 5 in keeper",
    ])
      button(act);
    button("Pick Stone 1 for the agent");
    const names = page()
      .getAllByRole("button")
      .map((one) => one.getAttribute("aria-label"));
    expect(new Set(names).size).toBe(names.length);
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
    expect(notes()).toEqual([`Tide tables: ${OPENED}`]);

    const failed = (text: string) => ({ result: { isError: true, content: [{ text }] } });
    open.click();
    await answer(call(), failed("UNAVAILABLE: keeper is not running with its wire on"));
    expect(notes()).toEqual(["Tide tables: keeper is not running with its wire on"]);
    // A stone that is gone since: the door's words are for a program.
    open.click();
    await answer(call(), failed("NOT_FOUND: no such operation, domain or entity"));
    expect(notes()).toEqual([`Tide tables: ${NOT_OPENED}`]);
    open.click();
    await answer(call(), failed("x".repeat(500)));
    expect(shown()).toContain(NOT_OPENED);

    // T3 answers this for a tool error of keeper's that Claude Code reports: its sentence is lost.
    open.click();
    await refuse(call(), "The app's MCP server request failed.");
    expect(notes()).toEqual([`Tide tables: ${NO_ANSWER}`]);
    open.click();
    await refuse(call(), T3_SESSION_OVER);
    expect(notes()).toEqual([`Tide tables: ${SESSION_OVER}`]);
    expect(shown()).toContain("Tide tables");
    expect(shown()).toContain("Read ");
  });

  it.each([
    [{}, NO_ANSWER],
    [{ result: null }, NO_ANSWER],
    [{ result: "opened" }, NO_ANSWER],
    [{ error: null }, NO_ANSWER],
    [{ result: {} }, NOT_OPENED],
    [{ result: { content: [] } }, NOT_OPENED],
    [{ result: { content: [], structuredContent: { opened: false } } }, NOT_OPENED],
    [{ result: { content: [], structuredContent: { opened: "true" } } }, NOT_OPENED],
  ])("says that a stone opened only when keeper does: %j", async (reply, sentence) => {
    await show(vector("one stone"));
    button("Open Tide tables in keeper").click();
    await answer(last("tools/call"), reply);
    expect(notes()).toEqual([`Tide tables: ${sentence}`]);
  });

  describe("with a host that does not answer", () => {
    beforeEach(() => void vi.useFakeTimers());
    afterEach(() => void vi.useRealTimers());
    /** The card for `stones`, and time gone by after it. */
    const shownFor = async (card: unknown) => {
      post({ id: asked("ui/initialize")[0]?.id, result: {} });
      await vi.advanceTimersByTimeAsync(0);
      result(card);
    };
    const pass = (seconds: number) => vi.advanceTimersByTimeAsync(seconds * 1000);
    /** An answer too late to be heard. */
    const late = async (message: Sent | undefined, reply: object) => {
      post({ id: message?.id, ...reply });
      await pass(0);
    };

    it("stops waiting for an open, says what it knows, and can open again", async () => {
      await shownFor(vector("one stone"));
      const open = button("Open Tide tables in keeper");
      open.click();
      // keeper's own door takes up to ten seconds: its sentence is waited for.
      await pass(15);
      expect(open.getAttribute("aria-busy")).toBe("true");
      expect(notes()).toEqual([]);
      await pass(20);
      expect(open.getAttribute("aria-busy")).toBeNull();
      expect(notes()).toEqual([`Tide tables: ${UNANSWERED_OPEN}`]);
      const first = last("tools/call");
      open.click();
      expect(asked("tools/call")).toHaveLength(2);
      await late(first, { result: { content: [], structuredContent: { opened: true } } });
      expect(open.getAttribute("aria-busy")).toBe("true");
      expect(notes()).toEqual([]);
      await late(last("tools/call"), { result: { structuredContent: { opened: true } } });
      expect(notes()).toEqual([`Tide tables: ${OPENED}`]);
    });

    it("stops waiting for a pick, so that the next one is sent and counts", async () => {
      await shownFor(vector(LIST));
      button("Pick Boats for the agent").click();
      button("Pick Boat 1 for the agent").click();
      expect(asked("ui/update-model-context")).toHaveLength(1);
      await pass(30);
      expect(notes()).toEqual([`Boats and 1 more: ${UNANSWERED_PICK}`]);
      const first = lastPick();
      button("Pick Boat 2 for the agent").click();
      expect(asked("ui/update-model-context")).toHaveLength(2);
      await late(first, { result: {} });
      expect(pressed("Pick Boats for the agent")).toBe("false");
      await late(lastPick(), { result: {} });
      expect(pressed("Pick Boat 2 for the agent")).toBe("true");
      expect(pressed("Pick Boats for the agent")).toBe("false");
    });
  });

  it("takes an answer with no result as no answer to a pick", async () => {
    await show(vector("one stone"));
    button("Pick Tide tables for the agent").click();
    await answer(lastPick(), {});
    expect(pressed("Pick Tide tables for the agent")).toBe("false");
    expect(notes()).toEqual([`Tide tables: ${NOT_TAKEN}`]);
  });

  const input = () =>
    post({ method: "ui/notifications/tool-input", params: { arguments: { links: [link("01")] } } });
  it.each([
    ["is cancelled", () => post({ method: "ui/notifications/tool-cancelled", params: {} })],
    ["has an answer keeper's contract does not allow", () => result({ v: 2 })],
    ["failed", () => post({ method: "ui/notifications/tool-result", params: { isError: true } })],
  ])("keeps saying so once the call %s, whatever comes late", async (_, end) => {
    await answer(asked("ui/initialize")[0], { result: {} });
    input();
    end();
    expect(shown()).toBe(NO_CARD);
    input();
    result(vector("one stone"));
    expect(shown()).toBe(NO_CARD);
    expect(cardWindow().document.getElementById("card")?.hasAttribute("aria-busy")).toBe(false);
  });

  it("speaks with the page that answered its hello, and with no other", async () => {
    // Not the answer: another number, another window.
    post({ id: 99, result: {} }, undefined, "https://other.example");
    post({ id: asked("ui/initialize")[0]?.id, result: {} }, cardWindow(), "https://other.example");
    await settled();
    expect(sent).toHaveLength(1);
    await show(vector("one stone"));
    const other = "https://other.example";
    post({ id: "t3-host-0", method: "ui/resource-teardown", params: {} }, undefined, other);
    expect(last("tools/call")).toBeUndefined();
    button("Pick Tide tables for the agent").click();
    post({ id: lastPick()?.id, result: {} }, undefined, other);
    await settled();
    expect(pressed("Pick Tide tables for the agent")).toBe("false");
    await take(lastPick());
    expect(pressed("Pick Tide tables for the agent")).toBe("true");
    expect(sent.slice(1).every(({ to }) => to === HOST)).toBe(true);
  });

  it.each([
    "null",
    "",
  ])("tells a host with the origin %j nothing, and shows no stone", async (origin) => {
    const hello = asked("ui/initialize")[0];
    post({ id: hello?.id, result: { hostContext: {} } }, undefined, origin);
    await settled();
    post(
      {
        method: "ui/notifications/tool-result",
        params: { structuredContent: vector("one stone") },
      },
      undefined,
      origin,
    );
    expect(sent).toHaveLength(1);
    expect(shown()).toBe(NO_CARD);
  });

  it("hears its parent alone, and answers the teardown it waits for", async () => {
    await show(vector("one stone"));
    const before = sent.length;
    post({ id: "t3-host-0", method: "ui/resource-teardown", params: {} }, cardWindow());
    expect(sent).toHaveLength(before);
    post({ id: "t3-host-0", method: "ui/resource-teardown", params: {} });
    expect(sent[sent.length - 1]).toEqual({
      to: HOST,
      jsonrpc: "2.0",
      id: "t3-host-0",
      result: {},
    });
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
