/**
 * The River view's owner review and motion checks (journey E02 S5; E02-REQ-39, E02-REQ-41,
 * E02-REQ-42, E02-REQ-46), in a real browser: the app over `dev/mock-shell.ts` (the fixture drive
 * of `dev/river-fixture.ts`), Chrome's DevTools protocol through `fetch` and `WebSocket` only.
 *
 * - Scenes 01–10 of the riverlight study (`riverlight-0N.webp`), walked as a person would, are
 *   screenshot at 1920×1080 and at 1280×800 with one docked panel, as `cdp-NN-<width>.webp` in
 *   `OUT`, so the owner can lay each beside its still and record acceptance per scene. Scene 06
 *   (the floating reading window) is the shell's leaf viewer (journey E02 S4); where Open is not
 *   offered it is listed as not drawn. Scenes 11 to 13 are the search's (epic-journey-search): the
 *   bar unfolded, its answer on the stone with the lantern, and a query being written.
 * - Motion: after 10 s idle with Motion on, every running animation in the view animates only
 *   `transform` and `opacity` and at most 12 leaves are mounted; a blurred window and a hidden
 *   document leave none running; with reduced motion emulated, none runs at all. The same while the
 *   search bar unfolds, its stone rises and the bar folds.
 *
 *   bun run dev --host 127.0.0.1 --port 8133 --strictPort        # the app
 *   chromium --headless=new --disable-gpu --hide-scrollbars \
 *     --remote-debugging-address=127.0.0.1 --remote-debugging-port=9333 \
 *     --user-data-dir=/tmp/chrome-journey --no-first-run about:blank &
 *   OUT=<a folder outside every checkout> CDP_URL=http://127.0.0.1:9333 APP_URL=http://127.0.0.1:8133/ \
 *     bun run dev/journey-review.ts
 *
 * Exit status is the motion verdict; the screenshots are the owner's to judge.
 */

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const CDP_URL = process.env.CDP_URL ?? "http://127.0.0.1:9222";
const APP_URL = process.env.APP_URL ?? "http://127.0.0.1:1420/";
const OUT = process.env.OUT ?? "/tmp/journey-review";
const SETTLE_MS = 700;
/** How long ambience runs before its animations are read (E02-REQ-39's 10 s idle). */
const IDLE_MS = Number(process.env.IDLE_MS ?? 10_000);

interface Target {
  type: string;
  url: string;
  webSocketDebuggerUrl: string;
}

/** One CDP session over one WebSocket: send a command, await its reply. */
class Session {
  private seq = 0;
  private readonly pending = new Map<
    number,
    { resolve: (value: unknown) => void; reject: (reason: Error) => void }
  >();

  private constructor(private readonly socket: WebSocket) {
    socket.onmessage = (event) => {
      const message = JSON.parse(String(event.data)) as {
        id?: number;
        result?: unknown;
        error?: { message: string };
      };
      if (message.id === undefined) return;
      const waiter = this.pending.get(message.id);
      if (waiter === undefined) return;
      this.pending.delete(message.id);
      if (message.error !== undefined) waiter.reject(new Error(message.error.message));
      else waiter.resolve(message.result);
    };
  }

  static open(url: string): Promise<Session> {
    return new Promise((resolve, reject) => {
      const socket = new WebSocket(url);
      socket.onopen = () => resolve(new Session(socket));
      socket.onerror = () => reject(new Error(`could not open ${url}`));
    });
  }

  send(method: string, params: Record<string, unknown> = {}): Promise<unknown> {
    this.seq += 1;
    const id = this.seq;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate<T>(expression: string): Promise<T> {
    const result = (await this.send("Runtime.evaluate", {
      expression,
      returnByValue: true,
      awaitPromise: true,
    })) as { result: { value: T }; exceptionDetails?: { text: string } };
    if (result.exceptionDetails !== undefined) {
      throw new Error(`page threw: ${result.exceptionDetails.text}`);
    }
    return result.result.value;
  }

  close(): void {
    this.socket.close();
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFor(session: Session, what: string, expression: string): Promise<void> {
  for (let tries = 0; tries < 120; tries += 1) {
    if (await session.evaluate<boolean>(`Boolean(${expression})`)) return;
    await sleep(250);
  }
  throw new Error(`gave up waiting for ${what}`);
}

const q = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`;

/** Click the first button whose text or label is `name`. */
async function clickButton(session: Session, name: string): Promise<void> {
  const found = await session.evaluate<boolean>(`(() => {
    const want = ${JSON.stringify(name)};
    const button = [...document.querySelectorAll('button')].find((b) =>
      (b.getAttribute('aria-label') ?? b.textContent ?? '').trim() === want);
    if (!button) return false;
    button.click();
    return true;
  })()`);
  if (!found) throw new Error(`no button "${name}"`);
}

async function travel(session: Session, id: string): Promise<void> {
  await session.evaluate(`${q(`[data-stone-button="${id}"]`)}.click()`);
  await waitFor(session, `${id} in the river`, q(`[data-stone="${id}"][data-place="river"]`));
  await sleep(SETTLE_MS);
}

/** A key pressed on the focused element, as the person would. */
async function press(session: Session, key: string): Promise<void> {
  await session.send("Input.dispatchKeyEvent", {
    type: "keyDown",
    key,
    ...(key.length === 1 ? { text: key } : { code: key, windowsVirtualKeyCode: 27 }),
  });
  await session.send("Input.dispatchKeyEvent", { type: "keyUp", key });
}

async function setLight(session: Session, light: string): Promise<void> {
  for (let i = 0; i < 3; i += 1) {
    if ((await session.evaluate<string>(`${q(".journey-view")}.dataset.light`)) === light) return;
    await session.evaluate(`${q("[data-stone-button]")}.focus()`);
    await press(session, "l");
    await sleep(SETTLE_MS);
  }
}

async function shoot(session: Session, name: string): Promise<string> {
  await sleep(SETTLE_MS);
  const shot = (await session.send("Page.captureScreenshot", {
    format: "webp",
    quality: 82,
  })) as { data: string };
  const file = join(OUT, `${name}.webp`);
  writeFileSync(file, Buffer.from(shot.data, "base64"));
  return file;
}

async function openRiver(session: Session, width: number, height: number): Promise<void> {
  await session.send("Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await session.send("Page.navigate", { url: APP_URL });
  await waitFor(session, "the shell", q("#sidebar-views, nav"));
  await clickButton(session, "River");
  await waitFor(session, "the drive root", q('[data-stone-button="n-root"]'));
  await sleep(SETTLE_MS * 2);
}

/** The view's animations: how many run, which properties they name, and the leaves mounted. */
const ANIMATIONS = `(() => {
  const view = document.querySelector('.journey-view');
  const mine = document.getAnimations().filter((a) => {
    const target = a.effect && a.effect.target;
    return target instanceof Element && view !== null && view.contains(target);
  });
  const running = mine.filter((a) => a.playState === 'running');
  const props = new Set();
  for (const a of running) {
    for (const frame of a.effect.getKeyframes()) {
      for (const key of Object.keys(frame)) {
        if (!['offset', 'computedOffset', 'easing', 'composite'].includes(key)) props.add(key);
      }
    }
  }
  return {
    running: running.length,
    paused: mine.filter((a) => a.playState === 'paused').length,
    anywhere: document.getAnimations().filter((a) => a.playState === 'running').length,
    properties: [...props].sort(),
    leaves: document.querySelectorAll('.journey-leaf').length,
    ambient: view ? view.getAttribute('data-ambient') : null,
    motion: view ? view.getAttribute('data-motion') : null,
  };
})()`;

interface Animations {
  running: number;
  paused: number;
  anywhere: number;
  properties: string[];
  leaves: number;
  ambient: string | null;
  motion: string | null;
}

/** Scenes 01–10 at one size; at 1280 a scene opens the inspector. */
async function scenes(session: Session, width: number, height: number): Promise<string[]> {
  const shots: string[] = [];
  const name = (n: string) => `cdp-${n}-${width}`;
  const dock = async () => {
    if (width >= 1920) return;
    await session.evaluate(`${q("[data-stone-button]")}.focus()`);
    await press(session, "i");
    await waitFor(session, "the inspector", q(".journey-water-inspector"));
  };
  const undock = async () => {
    if (width >= 1920) return;
    await press(session, "Escape");
    await sleep(SETTLE_MS);
  };
  await openRiver(session, width, height);
  await setLight(session, "soft-shade");
  await dock();
  shots.push(await shoot(session, name("07")));
  await undock();
  await travel(session, "n-notes");
  await dock();
  shots.push(await shoot(session, name("01")));
  await setLight(session, "original");
  shots.push(await shoot(session, name("09")));
  await setLight(session, "dusk");
  shots.push(await shoot(session, name("10")));
  await setLight(session, "soft-shade");
  await undock();
  await travel(session, "n-journal");
  await dock();
  shots.push(await shoot(session, name("02")));
  await undock();
  await travel(session, "n-2026");
  await dock();
  shots.push(await shoot(session, name("03")));
  await undock();
  const row = q('.journey-face [data-row="f-2026-0"]');
  await waitFor(session, "unfiltered files on the current stone", row);
  const scroller = q(".journey-face-scroller");
  const more = q(".journey-face-more");
  const pitch = await session.evaluate<number>(
    `${row}.closest("[data-index]").getBoundingClientRect().height`,
  );
  const pageSize = await session.evaluate<number>(
    `Math.round((${scroller}.clientHeight - 20) / ${pitch})`,
  );
  await session.evaluate(`${more}.click()`);
  await sleep(SETTLE_MS);
  const offset = await session.evaluate<number>(`${scroller}.scrollTop`);
  if (Math.abs(offset - pageSize * pitch) > 1) {
    throw new Error(`Expected one page of ${pageSize} files, got ${offset / pitch} rows`);
  }
  await session.evaluate(`${scroller}.scrollTop = 0`);
  await waitFor(session, "first file after scroll", row);
  await session.evaluate(`${row}.click()`);
  await waitFor(session, "the selected file", `${row}.getAttribute("aria-current") === "true"`);
  // A press on a file opens the inspector folded (D-111).
  await waitFor(
    session,
    "the folded inspector",
    q('.journey-water-inspector[data-expanded="false"]'),
  );
  await waitFor(session, "its links in the inspector", q(".journey-water-link-toggle"));
  shots.push(await shoot(session, name("04")));
  await session.evaluate(`${q(".journey-water-link-toggle")}.click()`);
  await waitFor(session, "the sources", q('[data-place="source"]'));
  shots.push(await shoot(session, name("05")));
  // In the desktop fixture, the app's standalone file window is a separate browser tab.
  const open = q('[aria-label="Open Harbor walk in window"]');
  if (await session.evaluate<boolean>(`Boolean(${open})`)) {
    await session.send("Runtime.evaluate", { expression: `${open}.click()`, userGesture: true });
    let tab: Target | undefined;
    for (let attempt = 0; attempt < 60 && !tab; attempt += 1) {
      await sleep(150);
      const targets = (await (await fetch(`${CDP_URL}/json/list`)).json()) as Target[];
      tab = targets.find(
        (t) =>
          t.type === "page" &&
          t.url.startsWith(new URL("/journey.html?", APP_URL).href) &&
          new URL(t.url).searchParams.get("mode") === "file",
      );
    }
    if (!tab) throw new Error("Open did not launch a file window");
    const reader = await Session.open(tab.webSocketDebuggerUrl);
    try {
      await reader.send("Emulation.setDeviceMetricsOverride", {
        width,
        height,
        deviceScaleFactor: 1,
        mobile: false,
      });
      await waitFor(reader, "the reading window", q(".journey-viewer-standalone"));
      shots.push(await shoot(reader, name("06")));
      await reader.send("Page.close");
    } finally {
      reader.close();
    }
  } else {
    console.log(`scene 06 at ${width}: not drawn (no Open: the shell's leaf viewer is not here)`);
  }
  await session.evaluate(`${q(".journey-water-link-toggle")}.click()`);
  await clickButton(session, "Close inspector");
  await clickButton(session, "Filter in 2026");
  await type(session, "[data-filter-field]", "harbor");
  await waitFor(session, "filtered results on the stone", q(".journey-face [data-row] mark"));
  shots.push(await shoot(session, name("08")));

  await unfold(session);
  shots.push(await shoot(session, name("11")));
  await type(session, ".journey-search-input", "harbor berth");
  await waitFor(session, "the search stone", q('[data-stone="journey-search"] [data-row]'));
  await press(session, "Escape");
  shots.push(await shoot(session, name("12")));
  await unfold(session);
  await clickButton(session, "Cypher");
  await waitFor(session, "the query's field", q(".journey-cypher"));
  shots.push(await shoot(session, name("13")));
  return shots;
}

/** Type `text` as React hears it: the native setter, then an input event. */
async function type(session: Session, field: string, text: string): Promise<void> {
  await session.evaluate(`(() => {
    const field = ${q(field)};
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')
      .set.call(field, ${JSON.stringify(text)});
    field.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
}

const unfold = (session: Session) => session.evaluate(`${q(".journey-search-input")}.click()`);

/**
 * What moves in the first frames after `act`: the view's animations that were not there before, by
 * what they animate.
 */
async function moved(session: Session, act: string): Promise<{ count: number; names: string[] }> {
  return session.evaluate(`(async () => {
    const view = document.querySelector('.journey-view');
    const mine = () => document.getAnimations().filter((a) => {
      const target = a.effect && a.effect.target;
      return target instanceof Element && view.contains(target);
    });
    const before = new Set(mine());
    const seen = new Set();
    const names = new Set();
    ${act};
    for (let i = 0; i < 40; i += 1) {
      await new Promise((r) => setTimeout(r, 16));
      for (const a of mine()) {
        // A hover's tint is the person's hand on the map, not what the search moves.
        if (before.has(a) || seen.has(a) || a.playState !== 'running') continue;
        seen.add(a);
        for (const frame of a.effect.getKeyframes()) {
          for (const key of Object.keys(frame)) {
            if (!['offset', 'computedOffset', 'easing', 'composite'].includes(key)) names.add(key);
          }
        }
      }
    }
    return { count: seen.size, names: [...names].sort() };
  })()`);
}

/** The search's own motion: the bar unfolding, the stone rising, the bar folding. */
async function searchMotion(session: Session, still: boolean): Promise<string[]> {
  const problems: string[] = [];
  const said = still ? "reduced motion" : "Motion on";
  const steps: [string, () => Promise<{ count: number; names: string[] }>][] = [
    ["unfolds", () => moved(session, `${q(".journey-search-input")}.click()`)],
    [
      "answers",
      async () => {
        const waiting = moved(session, "await new Promise((r) => setTimeout(r, 150))");
        await type(session, ".journey-search-input", "harbor berth");
        return waiting;
      },
    ],
    [
      "folds",
      () =>
        moved(
          session,
          `${q(".journey-search-input")}.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`,
        ),
    ],
  ];
  for (const [step, run] of steps) {
    const { count, names } = await run();
    console.log(`${said}: the search ${step}:`, JSON.stringify({ count, names }));
    const extra = names.filter((name) => name !== "transform" && name !== "opacity");
    if (extra.length > 0) problems.push(`the search ${step}: animates ${extra.join(", ")}`);
    if (still && count > 0) problems.push(`${said}: ${count} running while the search ${step}`);
    if (!still && count === 0) problems.push(`the search ${step} with nothing moving`);
  }
  return problems;
}

async function motion(session: Session): Promise<string[]> {
  const problems: string[] = [];
  await openRiver(session, 1920, 1080);
  await travel(session, "n-notes");
  await sleep(IDLE_MS);
  const idle = await session.evaluate<Animations>(ANIMATIONS);
  console.log("idle, Motion on:", JSON.stringify(idle));
  if (idle.ambient !== "running") problems.push(`idle: data-ambient is ${idle.ambient}`);
  if (idle.running === 0) problems.push("idle: no ambient animation runs");
  if (idle.leaves > 12) problems.push(`idle: ${idle.leaves} leaves`);
  const extra = idle.properties.filter((p) => p !== "transform" && p !== "opacity");
  if (extra.length > 0) problems.push(`idle: animates ${extra.join(", ")}`);
  problems.push(...(await searchMotion(session, false)));
  await clickButton(session, "Clear search");

  await session.evaluate(`window.dispatchEvent(new Event('blur'))`);
  await sleep(SETTLE_MS);
  const blurred = await session.evaluate<Animations>(ANIMATIONS);
  console.log("window blurred:", JSON.stringify(blurred));
  if (blurred.running !== 0) problems.push(`blurred: ${blurred.running} running`);
  await session.evaluate(`window.dispatchEvent(new Event('focus'))`);
  await sleep(SETTLE_MS);

  await session.evaluate(`(() => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
  })()`);
  await sleep(SETTLE_MS);
  const hidden = await session.evaluate<Animations>(ANIMATIONS);
  console.log("document hidden:", JSON.stringify(hidden));
  if (hidden.running !== 0) problems.push(`hidden: ${hidden.running} running`);
  await session.evaluate(`(() => {
    delete document.visibilityState;
    document.dispatchEvent(new Event('visibilitychange'));
  })()`);

  await session.send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-reduced-motion", value: "reduce" }],
  });
  // A fresh device: no cookie may say Motion was turned on.
  await session.send("Network.clearBrowserCookies");
  await openRiver(session, 1920, 1080);
  await travel(session, "n-notes");
  await sleep(2_000);
  const reduced = await session.evaluate<Animations>(ANIMATIONS);
  console.log("reduced motion:", JSON.stringify(reduced));
  if (reduced.motion !== "reduce") problems.push(`reduced: data-motion is ${reduced.motion}`);
  if (reduced.running !== 0) problems.push(`reduced: ${reduced.running} running in the view`);
  if (reduced.anywhere !== reduced.running) {
    // The shell's own (a loading spinner beside the account menu in the mock shell): not the view's.
    console.log(`reduced motion: ${reduced.anywhere - reduced.running} running outside the view`);
  }
  problems.push(...(await searchMotion(session, true)));
  await session.send("Emulation.setEmulatedMedia", { features: [] });
  return problems;
}

async function main(): Promise<number> {
  mkdirSync(OUT, { recursive: true });
  const targets = (await (await fetch(`${CDP_URL}/json/list`)).json()) as Target[];
  const page = targets.find((target) => target.type === "page");
  if (page === undefined) throw new Error(`no page at ${CDP_URL}`);
  const session = await Session.open(page.webSocketDebuggerUrl);
  await session.send("Page.enable");
  await session.send("Network.enable");
  // The scenes were taken beside the side menu, by which the River is opened here; it is hidden until somebody asks for it. Written
  // into every new document, for the cookies are cleared twice on the way.
  await session.send("Page.addScriptToEvaluateOnNewDocument", {
    source: "document.cookie = 'keeper_side_menu=shown%3A1; path=/';",
  });
  // A headless window has no focus of its own; the person's window does.
  await session.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await session.send("Network.clearBrowserCookies");
  const shots = [...(await scenes(session, 1920, 1080)), ...(await scenes(session, 1280, 800))];
  for (const shot of shots) console.log("wrote", shot);
  const problems = await motion(session);
  session.close();
  writeFileSync(join(OUT, "cdp-motion.json"), `${JSON.stringify({ problems }, null, 2)}\n`);
  for (const problem of problems) console.error("motion:", problem);
  console.log(problems.length === 0 ? "motion: OK" : `motion: ${problems.length} problem(s)`);
  return problems.length === 0 ? 0 : 1;
}

process.exit(await main());
