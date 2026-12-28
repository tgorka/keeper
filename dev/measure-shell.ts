/**
 * The shell, measured in a real browser before and after a change (story
 * 124.2-AC5, AC6, AC9).
 *
 * jsdom lays nothing out — that is how Story 59.12's 0px add form shipped —
 * so the golden of `src/test/shell-equivalence.test.tsx` can hold the shell's
 * structure but not its geometry. This rig records, for every state a person
 * can reach in the shell, the bounding boxes of the nav rows, the pane
 * landmarks, the panel strip and every settings category and section, the
 * page's accessibility tree, and a screenshot:
 *
 * - desktop tier at 1280×800 and 1024×768 (the forced rail): every sidebar row,
 *   folded and unfolded, and every settings category in the pane and in the
 *   dialog;
 * - phone tier (`?platform=phone`) at 430×932 and 932×430: the drawer, every
 *   row, and every settings category drilled in;
 * - one pass at `?platform=tablet`;
 * - the separate windows — quick capture (the draft and a `note` target), the
 *   voice pill and the print window — with the `[mock-shell]` commands each
 *   asked for;
 * - the places story 124.3 made fillable (`slotsPass`, `PASSES=slots` alone):
 *   Export… on a file panel, a note beside it, a task run in a panel, Attach
 *   to note and its dialog;
 * - and the time from navigation to the shell's first paint (NFR-E124-4).
 *
 * Same rig as `measure-files.ts`: the real app over `dev/mock-shell.ts`,
 * Chrome's DevTools protocol through `fetch` and `WebSocket` only, the clock
 * pinned by a script evaluated on each new document and reduced motion
 * emulated. Record once on the base and once on the change, in one Chrome
 * build on one host, then compare:
 *
 *   bun run dev --host 127.0.0.1 --port 1420 --strictPort       # the app
 *   "$CHROME" --headless=new --no-sandbox --disable-dev-shm-usage --disable-gpu \
 *     --remote-debugging-address=127.0.0.1 --remote-debugging-port=9222 \
 *     --user-data-dir=/tmp/chrome-measure --no-first-run about:blank &
 *   OUT=/tmp/shell bun run dev/measure-shell.ts record base
 *   OUT=/tmp/shell bun run dev/measure-shell.ts record rung
 *   bun run dev/measure-shell.ts compare /tmp/shell/base.json /tmp/shell/rung.json
 *
 * (`--disable-dev-shm-usage` because a container's `/dev/shm` is 64 MB.)
 *
 * The verdict is geometry and the accessibility tree; exit status is the
 * verdict. Screenshots are evidence: `compare` lists every state whose
 * screenshot differs, to be explained by whoever reads them.
 */

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const CDP_URL = process.env.CDP_URL ?? "http://127.0.0.1:9222";
const APP_URL = process.env.APP_URL ?? "http://127.0.0.1:1420/";
const OUT = process.env.OUT ?? "/tmp/measure-shell";
/** 2026-01-01T00:00:00Z: every clock the page reads says this. */
const PINNED_NOW = 1_767_225_600_000;
const SETTLE_MS = 600;
/** `PASSES=slots,windows` records only those passes; every pass by default. */
const PASSES = process.env.PASSES?.split(",") ?? null;

interface Target {
  id: string;
  webSocketDebuggerUrl: string;
}

type Listener = (params: Record<string, unknown>) => void;

/** One CDP session over one WebSocket: send a command, await its reply, hear events. */
class Session {
  private seq = 0;
  private readonly pending = new Map<
    number,
    { resolve: (value: unknown) => void; reject: (reason: Error) => void }
  >();
  private readonly listeners = new Map<string, Listener[]>();

  private constructor(private readonly socket: WebSocket) {
    socket.onmessage = (event) => {
      const message = JSON.parse(String(event.data)) as {
        id?: number;
        method?: string;
        params?: Record<string, unknown>;
        result?: unknown;
        error?: { message: string };
      };
      if (message.id === undefined) {
        for (const listener of this.listeners.get(message.method ?? "") ?? []) {
          listener(message.params ?? {});
        }
        return;
      }
      const waiter = this.pending.get(message.id);
      if (waiter === undefined) {
        return;
      }
      this.pending.delete(message.id);
      if (message.error !== undefined) {
        waiter.reject(new Error(message.error.message));
      } else {
        waiter.resolve(message.result);
      }
    };
  }

  // The executor form: the project's lib target predates `Promise.withResolvers`.
  static open(url: string): Promise<Session> {
    return new Promise((resolve, reject) => {
      const socket = new WebSocket(url);
      socket.onopen = () => resolve(new Session(socket));
      socket.onerror = () => reject(new Error(`could not open ${url}`));
    });
  }

  on(method: string, listener: Listener): void {
    this.listeners.set(method, [...(this.listeners.get(method) ?? []), listener]);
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
    if (await session.evaluate<boolean>(`Boolean(${expression})`)) {
      return;
    }
    await sleep(250);
  }
  throw new Error(`gave up waiting for ${what}`);
}

/**
 * Evaluated before any of the page's own scripts on every document: the
 * clock is pinned, and the moment the shell first paints is noted — the
 * first animation frame after the desktop's menu or the phone's level 0
 * exists.
 */
const ON_NEW_DOCUMENT = `(() => {
  // What is measured is beside the side menu, which is hidden until somebody asks for it.
  document.cookie = 'keeper_side_menu=shown%3A1; path=/';
  const RealDate = Date;
  const pinned = ${PINNED_NOW};
  class PinnedDate extends RealDate {
    constructor(...args) { super(...(args.length === 0 ? [pinned] : args)); }
    static now() { return pinned; }
  }
  globalThis.Date = PinnedDate;
  const mark = () => {
    if (window.__shellPaint !== undefined) return;
    if (document.querySelector('nav[aria-label="Views"], [data-level="0"]')) {
      window.__shellPaint = null;
      requestAnimationFrame(() => { window.__shellPaint = performance.now(); });
    }
  };
  new MutationObserver(mark).observe(document, { subtree: true, childList: true });
})()`;

/** What the page measures, inside the page: every box this story claims is unchanged. */
const MEASURE = `(() => {
  const box = (el) => {
    const r = el.getBoundingClientRect();
    const round = (n) => Math.round(n * 2) / 2;
    return [round(r.x), round(r.y), round(r.width), round(r.height)];
  };
  const name = (el) => el.getAttribute('aria-label') ?? el.getAttribute('data-settings-section')
    ?? el.getAttribute('data-settings-category') ?? (el.textContent ?? '').trim().slice(0, 40);
  const out = {};
  const add = (kind, els) => {
    const seen = new Map();
    for (const el of els) {
      const key = kind + ':' + name(el);
      const n = seen.get(key) ?? 0;
      seen.set(key, n + 1);
      out[n === 0 ? key : key + '#' + n] = box(el);
    }
  };
  add('row', document.querySelectorAll('#sidebar-views button'));
  add('landmark', document.querySelectorAll('main, nav[aria-label], section[aria-label], [role=region], [role=dialog], aside[aria-label]'));
  add('strip', document.querySelectorAll('[aria-label="Open panels"]'));
  // Every control a panel or a pane header carries (124.3): Export, fold and
  // close on a panel, Attach beside Delete and Refresh in Files' header.
  add('control', document.querySelectorAll('[aria-label="Open panels"] button, header button'));
  add('settings-category', document.querySelectorAll('[data-settings-category]'));
  add('settings-section', document.querySelectorAll('[data-settings-section]'));
  return out;
})()`;

interface AxNode {
  nodeId: string;
  parentId?: string;
  ignored: boolean;
  role?: { value?: string };
  name?: { value?: string };
}

/** The accessibility tree as indented `role "name"` lines, ignored nodes left out. */
async function axTree(session: Session): Promise<string[]> {
  const { nodes } = (await session.send("Accessibility.getFullAXTree")) as { nodes: AxNode[] };
  const byId = new Map(nodes.map((node) => [node.nodeId, node]));
  const depthOf = (node: AxNode): number => {
    let depth = 0;
    let parent = node.parentId === undefined ? undefined : byId.get(node.parentId);
    while (parent !== undefined) {
      if (!parent.ignored) {
        depth += 1;
      }
      parent = parent.parentId === undefined ? undefined : byId.get(parent.parentId);
    }
    return depth;
  };
  return nodes
    .filter((node) => !node.ignored)
    .map(
      (node) =>
        `${"  ".repeat(depthOf(node))}${node.role?.value ?? "?"} "${node.name?.value ?? ""}"`,
    );
}

interface StateRecord {
  boxes: Record<string, number[]>;
  tree: string[];
  shot: string;
}

interface Recording {
  label: string;
  chrome: string;
  appUrl: string;
  states: Record<string, StateRecord>;
  windows: Record<string, StateRecord & { commands: string[] }>;
  boot: Record<string, number | null>;
}

class Rig {
  private commands: string[] = [];

  constructor(
    readonly session: Session,
    private readonly shots: string,
  ) {
    session.on("Runtime.consoleAPICalled", (params) => {
      const args = params.args as Array<{ value?: unknown }>;
      if (args[0]?.value === "[mock-shell]" && typeof args[1]?.value === "string") {
        this.commands.push(args[1].value);
      }
    });
  }

  async viewport(width: number, height: number, mobile: boolean): Promise<void> {
    await this.session.send("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: 1,
      mobile,
    });
  }

  /** A fresh document at `search`; resolves once `ready` holds. */
  async open(path: string, ready: string): Promise<void> {
    this.commands = [];
    const url = new URL(path, APP_URL).toString();
    await this.session.send("Page.navigate", { url });
    await waitFor(this.session, url, `document.readyState === "complete" && (${ready})`);
    await sleep(SETTLE_MS * 2);
  }

  async settle(): Promise<void> {
    await sleep(SETTLE_MS);
    await this.session.evaluate(
      "new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))",
    );
  }

  /** Click the button named `name` inside `scope` (a selector), by its accessible text. */
  async click(scope: string, name: string): Promise<boolean> {
    const clicked = await this.session.evaluate<boolean>(`(() => {
      const root = document.querySelector(${JSON.stringify(scope)});
      if (!root) return false;
      const want = ${JSON.stringify(name)};
      const match = [...root.querySelectorAll('button')].find((b) =>
        (b.getAttribute('aria-label') ?? (b.textContent ?? '').trim()) === want
        || (b.textContent ?? '').trim() === want);
      if (!match) return false;
      match.click();
      return true;
    })()`);
    await this.settle();
    return clicked;
  }

  async names(selector: string): Promise<string[]> {
    return await this.session.evaluate<string[]>(
      `[...document.querySelectorAll(${JSON.stringify(selector)})].map((b) => b.getAttribute('aria-label') ?? (b.textContent ?? '').trim())`,
    );
  }

  async record(state: string): Promise<StateRecord> {
    const boxes = await this.session.evaluate<Record<string, number[]>>(MEASURE);
    const tree = await axTree(this.session);
    const { data } = (await this.session.send("Page.captureScreenshot", { format: "png" })) as {
      data: string;
    };
    const shot = join(this.shots, `${state.replace(/[^a-z0-9.-]+/gi, "_")}.png`);
    writeFileSync(shot, Buffer.from(data, "base64"));
    process.stdout.write(`  ${state}\n`);
    return { boxes, tree, shot };
  }

  takeCommands(): string[] {
    return [...this.commands].sort();
  }
}

const DESKTOP_READY = `document.querySelector('nav[aria-label="Views"]')`;
const PHONE_READY = `document.querySelector('[data-level="0"]')`;
const ROWS = "#sidebar-views button";

/**
 * Every row, folded and unfolded, each from a fresh document: a pane that
 * throws takes the whole tree with it, and one row's failure must not decide
 * what every later row records.
 */
async function desktopPass(rig: Rig, rec: Recording, width: number, height: number) {
  const size = `${width}x${height}`;
  await rig.viewport(width, height, false);
  await rig.open("/", DESKTOP_READY);
  const foldable = (await rig.names('button[aria-label$=" menu"]')).length > 0;
  const folds = foldable ? (["unfolded", "folded"] as const) : (["rail"] as const);
  const rows = await rig.names(ROWS);
  const arrive = async (fold: string) => {
    await rig.open("/", DESKTOP_READY);
    // The fold is remembered in a cookie; set the one this state wants.
    if (fold === "unfolded") {
      await rig.click("body", "Expand menu");
    } else if (fold === "folded") {
      await rig.click("body", "Collapse menu");
    }
  };
  for (const fold of folds) {
    for (const row of rows) {
      await arrive(fold);
      await rig.click("#sidebar-views", row);
      rec.states[`desktop-${size}-${fold}-${row}`] = await rig.record(
        `desktop-${size}-${fold}-${row}`,
      );
    }
    for (const category of await rig.names('nav[aria-label="Settings categories"] button')) {
      await arrive(fold);
      await rig.click("#sidebar-views", "Settings");
      await rig.click('nav[aria-label="Settings categories"]', category);
      rec.states[`desktop-${size}-${fold}-settings-pane-${category}`] = await rig.record(
        `desktop-${size}-${fold}-settings-pane-${category}`,
      );
    }
  }
  if (foldable) {
    await rig.click("body", "Expand menu");
  }
}

/**
 * The Settings dialog, opened the way a person opens it from a view: Notes
 * search's link to its model (it lands in Notes and reveals the section).
 */
async function dialogPass(rig: Rig, rec: Recording) {
  await rig.viewport(1280, 800, false);
  await rig.open("/", DESKTOP_READY);
  await rig.click("#sidebar-views", "Notes");
  // The notes search status's link to its model, which reveals the section and
  // opens the dialog (`note-filter-bar.tsx`); the mock's vault has no model.
  await rig.click("main, body", "Meaning is off — choose an embedding model in Settings");
  const opened = await rig.session.evaluate<boolean>(
    `Boolean(document.querySelector('[role="dialog"] [data-settings-category]'))`,
  );
  if (!opened) {
    throw new Error("the Settings dialog did not open from the notes search status");
  }
  rec.states["dialog-opened"] = await rig.record("dialog-opened");
  await rig.click('[role="dialog"]', "All settings");
  for (const category of await rig.names(
    '[role="dialog"] nav[aria-label="Settings categories"] button',
  )) {
    await rig.click('[role="dialog"] nav[aria-label="Settings categories"]', category);
    rec.states[`dialog-${category}`] = await rig.record(`dialog-${category}`);
    await rig.click('[role="dialog"]', "All settings");
  }
}

async function phonePass(rig: Rig, rec: Recording, width: number, height: number) {
  const size = `${width}x${height}`;
  await rig.viewport(width, height, true);
  const home = async () => {
    await rig.open("/?platform=phone", PHONE_READY);
    await rig.click("body", "Open navigation");
  };
  await rig.open("/?platform=phone", PHONE_READY);
  rec.states[`phone-${size}-home`] = await rig.record(`phone-${size}-home`);
  await rig.click("body", "Open navigation");
  rec.states[`phone-${size}-drawer`] = await rig.record(`phone-${size}-drawer`);
  const rows = await rig.names(ROWS);
  for (const row of rows) {
    await home();
    await rig.click("#sidebar-views", row);
    rec.states[`phone-${size}-${row}`] = await rig.record(`phone-${size}-${row}`);
    if (row === "Settings") {
      const categories = await rig.names('nav[aria-label="Settings categories"] button');
      for (const category of categories) {
        await home();
        await rig.click("#sidebar-views", "Settings");
        await rig.click('nav[aria-label="Settings categories"]', category);
        rec.states[`phone-${size}-settings-${category}`] = await rig.record(
          `phone-${size}-settings-${category}`,
        );
      }
    }
  }
}

async function tabletPass(rig: Rig, rec: Recording) {
  await rig.viewport(1024, 1366, false);
  await rig.open("/?platform=tablet", `${DESKTOP_READY} || ${PHONE_READY}`);
  rec.states["tablet-home"] = await rig.record("tablet-home");
  if (await rig.click("body", "Open navigation")) {
    rec.states["tablet-drawer"] = await rig.record("tablet-drawer");
  }
}

async function windowsPass(rig: Rig, rec: Recording) {
  await rig.viewport(800, 600, false);
  for (const [name, path] of [
    ["capture-draft", "/capture.html"],
    ["capture-note", "/capture.html?vault=v1&note=n1"],
    ["voice", "/voice.html"],
    ["print", "/print.html"],
  ] as const) {
    await rig.open(path, "document.body.childElementCount > 0");
    await sleep(SETTLE_MS * 2);
    rec.windows[name] = { ...(await rig.record(`window-${name}`)), commands: rig.takeCommands() };
  }
}

/**
 * The places 124.3 made fillable, walked as a person walks them at 1280×800
 * (124.3-AC8), in one document from a fresh cookie jar (the panel list and
 * the tree's expansion live in cookies): a PDF opened from Files (Export… in
 * the file panel's own row), a note beside it (its editor owning the row),
 * Sessions and back, a task run opened in a panel, two files selected with a
 * vault open (Attach to note), and its dialog.
 */
async function slotsPass(rig: Rig, rec: Recording) {
  const s = rig.session;
  const step = async (what: string, expression: string) => {
    try {
      await s.evaluate(`(() => { ${expression}; })()`);
    } catch (cause) {
      throw new Error(`the slots scenario could not ${what}: ${String(cause)}`);
    }
    await rig.settle();
  };
  const row = (name: string) =>
    `[...document.querySelectorAll('[role=treeitem]')].find((t) => t.getAttribute('aria-label') === ${JSON.stringify(name)})`;
  const until = async (what: string, expression: string) => waitFor(s, what, expression);
  const nav = (name: string) => rig.click("#sidebar-views", name);

  await s.send("Network.clearBrowserCookies");
  await rig.viewport(1280, 800, false);
  await rig.open("/", DESKTOP_READY);

  await nav("Files");
  await until("the tgdrive row", row("tgdrive"));
  await step("expand tgdrive", `${row("tgdrive")}.querySelector('button').click()`);
  await until("the drive's rows", row("00-inbox"));
  for (let tries = 0; tries < 40; tries += 1) {
    if (await s.evaluate<boolean>(`Boolean(${row("deck-v10-complete.pdf")})`)) {
      break;
    }
    await s.evaluate(`(() => {
      let box = document.querySelector('[role=tree]');
      while (box && box.scrollHeight <= box.clientHeight) box = box.parentElement;
      if (box) box.scrollTop += 120;
    })()`);
    await sleep(150);
  }
  // Presses as real input at the element's centre, so a double click's first
  // click is the browser's own (a single click only previews, and a previewed
  // panel is what the next single click replaces), and a press moves focus as
  // a pointer does (a modal opened with focus left outside it closes).
  const press = async (what: string, element: string, clicks: 1 | 2) => {
    const at = await s.evaluate<[number, number] | null>(`(() => {
      const el = ${element};
      if (!el) return null;
      el.scrollIntoView({ block: "nearest" });
      const r = el.getBoundingClientRect();
      return [r.x + r.width / 2, r.y + r.height / 2];
    })()`);
    if (at === null) {
      throw new Error(`the slots scenario found nothing to ${what}`);
    }
    const [x, y] = at;
    // No hover first: a note row's hover hint answers a resting pointer.
    for (let clickCount = 1; clickCount <= clicks; clickCount += 1) {
      for (const type of ["mousePressed", "mouseReleased"]) {
        await s.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount });
      }
    }
    await rig.settle();
  };
  // On the file's name: a press on one of the row's own buttons opens nothing.
  await press(
    "open the PDF",
    `[...${row("deck-v10-complete.pdf")}.querySelectorAll('span')].find((e) => e.textContent.trim() === 'deck-v10-complete.pdf' && e.children.length === 0)`,
    2,
  );
  await until(
    "the PDF's panel",
    `document.querySelector('[aria-label="Open panels"] button[aria-label="Export…"]')`,
  );
  rec.states["slots-1-file-panel"] = await rig.record("slots-1-file-panel");

  await nav("Notes");
  await until("the note list", `document.querySelector('[aria-label="Notes"] li button')`);
  // Dispatched rather than pressed: the note row answers a real pointer with
  // its hover hint. The PDF is pinned now, so the double click's first click
  // displaces it and the double click puts it back with the note beside it.
  await step(
    "open a note beside the PDF",
    `const note = document.querySelector('[aria-label="Notes"] li button');
     note.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
     note.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
     note.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }))`,
  );
  await nav("Files");
  await until(
    "two panels",
    `document.querySelectorAll('[aria-label="Open panels"] > section').length === 2`,
  );
  rec.states["slots-2-note-beside"] = await rig.record("slots-2-note-beside");

  await nav("Sessions");
  rec.states["slots-3-sessions"] = await rig.record("slots-3-sessions");
  await nav("Files");
  rec.states["slots-4-files-again"] = await rig.record("slots-4-files-again");

  await nav("Tasks");
  await rig.click("main, body", "Runs: nightly backup of the photos");
  await until("a run row", `document.querySelector('[data-testid="task-run"] button')`);
  await step("open a run", `document.querySelector('[data-testid="task-run"] button').click()`);
  await until("the run's panel", `document.querySelector('[aria-label="Open panels"] h2')`);
  rec.states["slots-5-run-panel"] = await rig.record("slots-5-run-panel");

  await nav("Files");
  await until("the README row", row("README.md"));
  await step(
    "select two files",
    `${row("README.md")}.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true, metaKey: true }));
     ${row("AGENTS.md")}.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true, metaKey: true }))`,
  );
  await until(
    "Attach to note",
    `document.querySelector('header button[aria-label="Attach to note"]')`,
  );
  rec.states["slots-6-selection"] = await rig.record("slots-6-selection");

  await step(
    "press Attach to note",
    `const attach = document.querySelector('header button[aria-label="Attach to note"]');
     attach.focus();
     attach.click()`,
  );
  await until("the dialog", `document.querySelector('[role="dialog"]')`);
  rec.states["slots-7-attach-dialog"] = await rig.record("slots-7-attach-dialog");
}

/** Navigation to the shell's first paint, on the desktop and the phone tier (AC9). */
async function bootPass(rig: Rig, rec: Recording) {
  for (const [name, path, ready, mobile] of [
    ["desktop", "/", DESKTOP_READY, false],
    ["phone", "/?platform=phone", PHONE_READY, true],
  ] as const) {
    await rig.viewport(mobile ? 430 : 1280, mobile ? 932 : 800, mobile);
    const runs: number[] = [];
    for (let run = 0; run < 5; run += 1) {
      await rig.open(path, ready);
      await waitFor(
        rig.session,
        "the first shell paint",
        "typeof window.__shellPaint === 'number'",
      );
      runs.push(await rig.session.evaluate<number>("window.__shellPaint"));
    }
    runs.sort((a, b) => a - b);
    rec.boot[`${name}-median-ms`] = Math.round(runs[2] ?? 0);
    rec.boot[`${name}-runs-ms`] = null;
    process.stdout.write(`  boot ${name}: ${runs.map((ms) => Math.round(ms)).join(", ")} ms\n`);
  }
}

async function record(label: string): Promise<void> {
  const version = (await (await fetch(`${CDP_URL}/json/version`)).json()) as { Browser: string };
  const target = (await (
    await fetch(`${CDP_URL}/json/new?about:blank`, { method: "PUT" })
  ).json()) as Target;
  const session = await Session.open(target.webSocketDebuggerUrl);
  const shots = join(OUT, "shots", label);
  mkdirSync(shots, { recursive: true });
  const rig = new Rig(session, shots);
  try {
    await session.send("Page.enable");
    await session.send("Runtime.enable");
    await session.send("Accessibility.enable");
    await session.send("Page.addScriptToEvaluateOnNewDocument", { source: ON_NEW_DOCUMENT });
    await session.send("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-reduced-motion", value: "reduce" }],
    });
    const rec: Recording = {
      label,
      chrome: version.Browser,
      appUrl: APP_URL,
      states: {},
      windows: {},
      boot: {},
    };
    process.stdout.write(`${label} in ${version.Browser} at ${APP_URL}\n`);
    const passes: ReadonlyArray<readonly [string, () => Promise<void>]> = [
      ["desktop", () => desktopPass(rig, rec, 1280, 800)],
      ["rail", () => desktopPass(rig, rec, 1024, 768)],
      ["dialog", () => dialogPass(rig, rec)],
      ["phone", () => phonePass(rig, rec, 430, 932)],
      ["phone-landscape", () => phonePass(rig, rec, 932, 430)],
      ["tablet", () => tabletPass(rig, rec)],
      ["windows", () => windowsPass(rig, rec)],
      ["slots", () => slotsPass(rig, rec)],
      ["boot", () => bootPass(rig, rec)],
    ];
    for (const [name, pass] of passes) {
      if (PASSES === null || PASSES.includes(name)) {
        await pass();
      }
    }
    const file = join(OUT, `${label}.json`);
    writeFileSync(file, `${JSON.stringify(rec, null, 2)}\n`);
    process.stdout.write(`wrote ${file}: ${Object.keys(rec.states).length} states\n`);
  } finally {
    session.close();
    await fetch(`${CDP_URL}/json/close/${target.id}`);
  }
}

/** Geometry and trees must be equal; screenshots are listed where they differ. */
function compare(beforePath: string, afterPath: string): number {
  const before = JSON.parse(readFileSync(beforePath, "utf8")) as Recording;
  const after = JSON.parse(readFileSync(afterPath, "utf8")) as Recording;
  const failures: string[] = [];
  const shots: string[] = [];
  if (before.chrome !== after.chrome) {
    failures.push(`two Chrome builds: ${before.chrome} against ${after.chrome}`);
  }
  const all = (rec: Recording) => ({ ...rec.states, ...rec.windows });
  const a = all(before);
  const b = all(after);
  for (const state of new Set([...Object.keys(a), ...Object.keys(b)])) {
    const x = a[state];
    const y = b[state];
    if (x === undefined || y === undefined) {
      failures.push(`${state}: recorded only ${x === undefined ? "after" : "before"}`);
      continue;
    }
    for (const key of new Set([...Object.keys(x.boxes), ...Object.keys(y.boxes)])) {
      if (JSON.stringify(x.boxes[key]) !== JSON.stringify(y.boxes[key])) {
        failures.push(
          `${state}: ${key} ${JSON.stringify(x.boxes[key])} → ${JSON.stringify(y.boxes[key])}`,
        );
      }
    }
    if (JSON.stringify(x.tree) !== JSON.stringify(y.tree)) {
      const at = x.tree.findIndex((line, index) => line !== y.tree[index]);
      failures.push(
        `${state}: accessibility tree differs at line ${at}: ${JSON.stringify(x.tree[at])} → ${JSON.stringify(y.tree[at])}`,
      );
    }
    if (!readFileSync(x.shot).equals(readFileSync(y.shot))) {
      shots.push(state);
    }
  }
  for (const [name, win] of Object.entries(after.windows)) {
    if (win.commands.includes("shell_registry")) {
      failures.push(`${name}: the window asked for shell_registry`);
    }
    if (JSON.stringify(win.commands) !== JSON.stringify(before.windows[name]?.commands)) {
      failures.push(`${name}: [mock-shell] commands differ`);
    }
  }
  process.stdout.write(`chrome: ${after.chrome}\n`);
  process.stdout.write(`states compared: ${Object.keys(a).length}\n`);
  process.stdout.write(
    `boot before: ${JSON.stringify(before.boot)}\nboot after:  ${JSON.stringify(after.boot)}\n`,
  );
  process.stdout.write(`screenshots that differ (evidence, explain each): ${shots.length}\n`);
  for (const state of shots) {
    process.stdout.write(`  ${state}\n`);
  }
  process.stdout.write(`geometry or tree differences: ${failures.length}\n`);
  for (const failure of failures) {
    process.stdout.write(`  ${failure}\n`);
  }
  return failures.length === 0 ? 0 : 1;
}

const [mode, ...rest] = process.argv.slice(2);
if (mode === "record" && rest[0] !== undefined) {
  await record(rest[0]);
} else if (mode === "compare" && rest[0] !== undefined && rest[1] !== undefined) {
  process.exit(compare(rest[0], rest[1]));
} else {
  process.stderr.write(
    "usage: bun run dev/measure-shell.ts record <label> | compare <a.json> <b.json>\n",
  );
  process.exit(2);
}
