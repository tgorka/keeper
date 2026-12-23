/**
 * Drives `dev/atlas-card-study.html` in a headless Chromium (companion E04 S3): a screenshot of each
 * state, and a check of what the card posted, where the keyboard goes, that nothing scrolls
 * sideways, that a vector's markup stays text and that the page asked the network for nothing.
 *
 *   chromium --headless=new --disable-features=IsolateSandboxedIframes \
 *     --remote-debugging-port=9333 --user-data-dir=<a scratch folder> &
 *   bun run dev
 *   OUT=<a folder outside every checkout> CDP_URL=http://127.0.0.1:9333 \
 *     APP_URL=http://127.0.0.1:1420 bun run dev/atlas-card-review.ts
 */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import vectors from "../src/atlas-card/card.vectors.json";
import { PAGE_METHODS } from "../src/atlas-card/contract";
import type { AtlasStudy } from "./atlas-card-study";

const { OUT, CDP_URL = "http://127.0.0.1:9222", APP_URL = "http://127.0.0.1:1420" } = process.env;
if (OUT === undefined) throw new Error("OUT names the folder of the screenshots");

type Fields = Record<string, unknown>;
type Sent = AtlasStudy["sent"];
const problems: string[] = [];
const expect = (what: string, ok: boolean) => {
  if (!ok) problems.push(what);
};
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const target = (await (
  await fetch(`${CDP_URL}/json/new?about:blank`, { method: "PUT" })
).json()) as { id: string; webSocketDebuggerUrl: string };
const socket = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  socket.onopen = resolve;
  socket.onerror = () => reject(new Error(`no page at ${CDP_URL}`));
});

let last = 0;
const waiting = new Map<number, (message: Fields) => void>();
/** The frame's own world: it has no origin, and still runs in the page's process or its own. */
let contexts: { id: number; origin: string; frame: string }[] = [];
const requests: string[] = [];
socket.onmessage = ({ data }) => {
  const message = JSON.parse(String(data)) as Fields & { params: Fields };
  if (typeof message.id === "number") {
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);
  } else if (message.method === "Runtime.executionContextCreated") {
    const { id, origin, auxData } = message.params.context as {
      id: number;
      origin: string;
      auxData: { frameId: string };
    };
    contexts.push({ id, origin, frame: auxData.frameId });
  } else if (message.method === "Runtime.executionContextsCleared") contexts = [];
  else if (message.method === "Runtime.exceptionThrown") {
    problems.push(`a script threw: ${JSON.stringify(message.params).slice(0, 300)}`);
  } else if (message.method === "Network.requestWillBeSent") {
    const { frameId, request } = message.params as { frameId: string; request: { url: string } };
    if (frameId !== target.id) requests.push(request.url);
  }
};

async function send<T = Fields>(method: string, params: Fields = {}): Promise<T> {
  last += 1;
  const id = last;
  const reply = new Promise<Fields>((resolve) => waiting.set(id, resolve));
  socket.send(JSON.stringify({ id, method, params }));
  const { result, error } = (await reply) as { result: T; error?: { message: string } };
  if (error !== undefined) throw new Error(`${method}: ${error.message}`);
  return result;
}

async function evaluate<T>(expression: string, contextId?: number): Promise<T> {
  const { result, exceptionDetails } = await send<{
    result: { value: T };
    exceptionDetails?: unknown;
  }>("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true, contextId });
  if (exceptionDetails !== undefined) throw new Error(`${expression} threw`);
  return result.value;
}
const inHost = <T>(expression: string) => evaluate<T>(expression);
/** Runs in the card's frame, which the host cannot reach into. */
function inCard<T>(expression: string): Promise<T> {
  const context = contexts.find(({ frame }) => frame !== target.id);
  if (context === undefined) throw new Error("the card's frame has no script world");
  return evaluate<T>(expression, context.id);
}
const sent = () => inHost<Sent>("JSON.parse(JSON.stringify(atlasStudy.sent))");
const press = async (key: string, code = key, text?: string) => {
  for (const type of ["keyDown", "keyUp"]) {
    const keyCode = key === "Tab" ? 9 : key === "Enter" ? 13 : 32;
    await send("Input.dispatchKeyEvent", {
      type,
      key,
      code,
      windowsVirtualKeyCode: keyCode,
      ...(type === "keyDown" && text !== undefined ? { text } : {}),
    });
  }
  await sleep(60);
};

interface Scene {
  card?: string;
  theme?: string;
  width?: number;
  [flag: string]: string | number | undefined;
}

async function open({ width = 720, ...scene }: Scene): Promise<void> {
  const query = new URLSearchParams({ width: String(width) });
  for (const [name, value] of Object.entries(scene)) query.set(name, String(value ?? ""));
  await send("Emulation.setDeviceMetricsOverride", {
    width: width + 34,
    height: 900,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await send("Page.navigate", { url: `${APP_URL}/dev/atlas-card-study.html?${query}` });
  const done =
    "opaque" in scene ? "initialize" : "running" in scene ? "initialized" : "size-changed";
  for (let tries = 0; ; tries += 1) {
    const ready = `window.atlasStudy?.sent.some((m) => m.method?.endsWith(${JSON.stringify(done)}))`;
    if (await inHost<boolean>(`Boolean(${ready})`).catch(() => false)) break;
    if (tries > 100) throw new Error(`the card did not start: ${query}`);
    await sleep(100);
  }
  await sleep(250);
}

async function shoot(name: string): Promise<void> {
  const clip = await inHost<Fields>(
    "(({ width, height }) => ({ x: 0, y: 0, width: width + 32, height: height + 32, scale: 1 }))(document.querySelector('#study > div').getBoundingClientRect())",
  );
  const { data } = await send<{ data: string }>("Page.captureScreenshot", {
    format: "png",
    captureBeyondViewport: true,
    clip,
  });
  writeFileSync(join(OUT as string, `${name}.png`), Buffer.from(data, "base64"));
  const fits = await inCard<{ wide: boolean; tall: boolean }>(
    "(({ scrollWidth, clientWidth, scrollHeight, clientHeight }) => ({ wide: scrollWidth <= clientWidth, tall: scrollHeight <= clientHeight }))(document.documentElement)",
  );
  expect(`${name}: scrolls sideways`, fits.wide);
  expect(`${name}: is cut at the bottom`, fits.tall);
}

/** Clicks the card's button with this name. */
const click = async (label: string) => {
  const found = await inCard<boolean>(
    `(() => { const b = [...document.querySelectorAll("button")].find((b) => b.ariaLabel === ${JSON.stringify(label)}); b?.click(); return b !== undefined; })()`,
  );
  expect(`no button "${label}"`, found);
  await sleep(120);
};
const picks = async () =>
  (await sent())
    .filter(({ method }) => method === "ui/update-model-context")
    .map(({ params }) => params);
const text = () => inCard<string>("document.body.innerText");
/** Everything but the hello went to the host's own origin, and as many as were sent arrived. */
async function addressed(name: string): Promise<void> {
  const targets = await inHost<string[]>("[...atlasStudy.targets]");
  const [hello, ...rest] = targets;
  const all = rest.every((target) => target === new URL(APP_URL).origin);
  expect(`${name}: posted to ${targets.join(", ")}`, hello === "*" && all);
  expect(`${name}: a message did not arrive`, targets.length === (await sent()).length);
}

await send("Page.enable");
await send("Runtime.enable");
await send("Network.enable");

// Every vector: drawn, fits, and posts nothing outside the contract.
for (const { name, card } of vectors.cards) {
  const slug = name.replace(/[^a-z]+/g, "-");
  for (const width of [280, 760]) {
    await open({ card: name, width });
    await shoot(`vector-${slug}-${width}`);
  }
  const drawn = await text();
  for (const stone of card.stones) {
    const { title } = stone;
    if (title !== undefined) expect(`${name}: the title is drawn as given`, drawn.includes(title));
  }
  const made = await inCard<number>(
    "document.querySelectorAll('#card :is(img, script, a, b)').length",
  );
  expect(`${name}: made an element from a text`, made === 0);
  expect(`${name}: broke T3's policy`, (await inHost<number>("atlasStudy.blocked.length")) === 0);
  for (const { method } of await sent()) {
    expect(`${name}: posted ${method}`, (PAGE_METHODS as readonly unknown[]).includes(method));
  }
}

// The fullest card, with every pick and every open on its way and then refused, one after another.
await open({ card: "fullest", width: 280, session: "over", pick: "refuse", late: "" });
await inCard("for (const one of document.querySelectorAll('button')) one.click()");
await sleep(150);
await inHost("atlasStudy.release()");
await sleep(150);
expect(
  "one line says what came of twenty-four refusals",
  (await inCard<number>("document.querySelectorAll('.note').length")) === 1,
);
await shoot("fullest-280");
await addressed("fullest");
const heights = (await sent()).map(({ params }) => Number(params?.height ?? 0));
const tallest = Math.max(...heights);
expect(`the fullest card is ${tallest} pixels tall`, tallest <= 2000);

// A host with no origin is told nothing after the hello.
await open({ opaque: "" });
await shoot("opaque-host");
expect("a host with no origin gets the hello alone", (await sent()).length === 1);
expect("and no stone is shown", (await text()).includes("keeper could not show these stones."));

const LIST = "a collection with its first members";
const TWELVE = "twelve stones, two unavailable";
for (const theme of ["light", "dark"]) {
  for (const width of [320, 720]) {
    const at = `${theme}-${width}`;
    await open({ theme, width });
    await shoot(`one-${at}`);
    await open({ card: TWELVE, theme, width });
    await shoot(`twelve-${at}`);
    await open({ card: LIST, theme, width });
    await shoot(`list-${at}`);
    await open({ card: "one unavailable link", theme, width });
    await shoot(`unavailable-${at}`);
    await open({ card: TWELVE, theme, width, running: "" });
    await shoot(`running-${at}`);
    await inHost("atlasStudy.answer()");
    await sleep(200);
    expect(`running ${at}: the answer fills the places`, (await text()).includes("Stone 1"));

    // Pick two, take one back, take the last back.
    await open({ card: LIST, theme, width });
    await click("Pick Boats for the agent");
    await click("Pick Boat 1 for the agent");
    await shoot(`picked-${at}`);
    await click("Pick Boats for the agent");
    await click("Pick Boat 1 for the agent");
    const boats = "keeper://d/harbor/node/01JH0000000000000000000002";
    const first = "keeper://d/harbor/node/01JH0000000000000000000010";
    const want = [[boats], [boats, first], [first], null].map((links) =>
      links === null ? {} : { structuredContent: { keeper_picked: links } },
    );
    expect(`picks ${at}`, JSON.stringify(await picks()) === JSON.stringify(want));
    await shoot(`taken-back-${at}`);

    // The session is over: the facts stay, an open says what to do, a pick still works.
    await open({ card: LIST, theme, width, session: "over" });
    await click("Pick Boat 2 for the agent");
    await click("Open Boats in keeper");
    await shoot(`session-over-${at}`);
    const over = await text();
    expect(`session over ${at}: says a message helps`, over.includes("Send a message"));
    expect(`session over ${at}: keeps the time`, over.includes("Read 2"));
    expect(`session over ${at}: a pick works`, over.includes("The agent gets 1 pick"));

    await open({ theme, width, pick: "refuse", open: "error" });
    await click("Pick Tide tables for the agent");
    await shoot(`pick-refused-${at}`);
    expect(
      `refused ${at}: no mark`,
      (await inCard<number>("document.querySelectorAll('[aria-pressed=true]').length")) === 0,
    );
    await click("Open Tide tables in keeper");
    await shoot(`open-error-${at}`);
  }
  await open({ card: LIST, theme, plain: "" });
  await shoot(`no-host-colours-${theme}`);
}

// A change of theme while the card is open, by the keyboard alone from there.
await open({ card: LIST });
const ground = () => inCard<string>("getComputedStyle(document.documentElement).backgroundColor");
const light = await ground();
await inHost("atlasStudy.setTheme('dark')");
await sleep(150);
expect("the card follows a change of theme", light !== (await ground()));
const names: string[] = [];
for (let n = 0; n < 18; n += 1) {
  await press("Tab");
  names.push(await inCard<string>("document.activeElement?.ariaLabel ?? ''"));
}
expect("the keyboard reaches every act", new Set(names).size === 18 && !names.includes(""));
await open({ card: LIST, theme: "dark" });
await press("Tab");
await press(" ", "Space", " ");
await press("Tab");
await press("Enter", "Enter", "\r");
await shoot("keyboard-dark-720");
await addressed("the keyboard's acts");
const calls = (await sent()).filter(({ method }) => method === "tools/call");
expect("Space picks", (await picks()).length === 1);
expect("Enter opens", calls.length === 1);
await inHost("atlasStudy.teardown()");
await sleep(100);
expect(
  "the card answers a teardown",
  (await sent()).some(({ id }) => id === "study-1"),
);
const asked = requests.filter((url) => !url.startsWith("about:"));
expect(`the card asked for ${asked.join(", ")}`, asked.length === 0);

await fetch(`${CDP_URL}/json/close/${target.id}`);
console.log(JSON.stringify({ problems, tallest, tabbed: names }, null, 2));
process.exit(problems.length === 0 ? 0 : 1);
