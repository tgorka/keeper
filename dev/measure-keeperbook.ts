/**
 * The page of Keeperbook in a real browser: how long drawing takes on a full page, and pictures to look at. It takes well
 * under a minute.
 *
 *   VITE_PORT=1427 bun run dev --host 127.0.0.1 --strictPort &
 *   "$CHROME" --headless=new --no-sandbox --disable-dev-shm-usage --disable-gpu \
 *     --remote-debugging-port=9227 --user-data-dir="$(mktemp -d)" about:blank &
 *   OUT=/tmp/keeperbook bun run dev/measure-keeperbook.ts [numbers|looks]
 *
 * Without a GPU every number is the processor's alone: an upper bound for the work, not the latency of a tablet.
 */
import { mkdirSync, writeFileSync } from "node:fs";

const CDP = process.env.CDP_URL ?? "http://127.0.0.1:9227";
const APP = process.env.APP_URL ?? "http://127.0.0.1:1427/dev/keeperbook-study.html";
const OUT = process.env.OUT ?? "/tmp/keeperbook";
const what = process.argv[2] ?? "all";
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface Reply {
  id?: number;
  result?: unknown;
  error?: { message: string };
  method?: string;
  params?: { exceptionDetails?: { exception?: { description?: string }; text: string } };
}

class Page {
  private seq = 0;
  private readonly waiting = new Map<number, (reply: Reply) => void>();
  readonly errors: string[] = [];
  private constructor(private readonly socket: WebSocket) {
    socket.onmessage = (event) => {
      const reply = JSON.parse(String(event.data)) as Reply;
      if (reply.id !== undefined) {
        this.waiting.get(reply.id)?.(reply);
        this.waiting.delete(reply.id);
      } else if (reply.method === "Runtime.exceptionThrown") {
        const details = reply.params?.exceptionDetails;
        this.errors.push(details?.exception?.description ?? details?.text ?? "unknown");
      }
    };
  }

  static async open(): Promise<Page> {
    const answer = await fetch(`${CDP}/json/new?about:blank`, { method: "PUT" });
    const target = (await answer.json()) as { webSocketDebuggerUrl: string };
    const socket = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((resolve) => {
      socket.onopen = resolve;
    });
    const page = new Page(socket);
    await page.send("Page.enable");
    await page.send("Runtime.enable");
    return page;
  }

  send<T = unknown>(method: string, params: object = {}): Promise<T> {
    this.seq += 1;
    const id = this.seq;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, (reply) =>
        reply.error
          ? reject(new Error(`${method}: ${reply.error.message}`))
          : resolve(reply.result as T),
      );
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  async run<T>(source: string): Promise<T> {
    const answer = await this.send<{
      result: { value: T };
      exceptionDetails?: { exception?: { description?: string }; text: string };
    }>("Runtime.evaluate", { expression: source, awaitPromise: true, returnByValue: true });
    if (answer.exceptionDetails) {
      throw new Error(
        answer.exceptionDetails.exception?.description ?? answer.exceptionDetails.text,
      );
    }
    return answer.result.value;
  }

  async show(search: string, width: number, height: number, ratio: number): Promise<void> {
    await this.send("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: ratio,
      mobile: false,
    });
    await this.send("Page.navigate", { url: `${APP}?${search}` });
    for (let i = 0; i < 200; i += 1) {
      await sleep(100);
      if (await this.run<boolean>("Boolean(window.study?.surface?.())")) {
        await sleep(700);
        return;
      }
    }
    throw new Error(`the study did not come up: ${this.errors.join("\n")}`);
  }

  async shoot(name: string): Promise<void> {
    const { data } = await this.send<{ data: string }>("Page.captureScreenshot", { format: "png" });
    writeFileSync(`${OUT}/${name}.png`, Buffer.from(data, "base64"));
  }

  /** The browser's own input: a real pointer with coalesced events, a pen's when told so. */
  async drag(
    way: readonly (readonly [number, number, number?])[],
    more: object = {},
  ): Promise<void> {
    const at = (type: string, [x, y, force]: readonly [number, number, number?], buttons: number) =>
      this.send("Input.dispatchMouseEvent", {
        type,
        x,
        y,
        button: "left",
        buttons,
        clickCount: 1,
        pointerType: "pen",
        force: force ?? 0.5,
        ...more,
      });
    await at("mousePressed", way[0], 1);
    for (const place of way.slice(1)) {
      await at("mouseMoved", place, 1);
    }
    await at("mouseReleased", way[way.length - 1], 0);
  }
}

mkdirSync(OUT, { recursive: true });

/** Runs in the page: pen events made there, so that only the page's own work is timed. */
const NUMBERS = `(async () => {
  const { model, surface, tool, eraser } = window.study;
  const node = document.querySelector('[aria-label="Writing area"]');
  const box = node.getBoundingClientRect();
  // The page's own work in a frame, without what the browser does with it afterwards.
  let work = 0;
  const raf = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = (fn) => raf((t) => { const s = performance.now(); fn(t); work += performance.now() - s; });
  const frame = () => new Promise((r) => raf(() => r(performance.now())));
  const rest = (ms) => new Promise((r) => setTimeout(r, ms));
  const pen = (type, x, y, more = {}) => node.dispatchEvent(new PointerEvent(type, {
    bubbles: true, cancelable: true, pointerId: 7, pointerType: "pen", pressure: type === "pointerup" ? 0 : 0.5,
    buttons: type === "pointerup" ? 0 : 1, clientX: box.left + x, clientY: box.top + y, ...more }));
  const stats = (list) => {
    const s = [...list].sort((a, b) => a - b);
    const at = (q) => +s[Math.min(s.length - 1, Math.floor(q * s.length))].toFixed(2);
    return { median: at(0.5), p95: at(0.95), most: at(1), n: s.length };
  };
  const timed = (fn) => { const t = performance.now(); fn(); return performance.now() - t; };
  // One pixel read back forces what the canvas has queued to be drawn.
  const drawn = () => { for (const c of node.querySelectorAll("canvas")) if (c.width > 0) c.getContext("2d")?.getImageData(0, 0, 1, 1); };
  const out = { strokes: model.doc.elements.size, canvases: node.querySelectorAll("canvas").length };

  const moves = [], ups = [];
  for (let k = 0; k < 25; k += 1) {
    pen("pointerdown", 200 + k * 20, 200);
    for (let i = 1; i <= 40; i += 1) moves.push(timed(() => pen("pointermove", 200 + k * 20 + i * 2, 200 + 30 * Math.sin(i / 4))));
    ups.push(timed(() => pen("pointerup", 280 + k * 20, 200)));
    await frame();
  }
  out.moveMs = stats(moves); out.penUpMs = stats(ups);

  pen("pointerdown", 100, 500);
  const long = [];
  for (let i = 1; i <= 4000; i += 1) long.push(timed(() => pen("pointermove", 100 + (i % 900), 500 + 60 * Math.sin(i / 9))));
  pen("pointerup", 100, 500);
  out.longStroke = { first500: stats(long.slice(0, 500)), last500: stats(long.slice(-500)) };
  model.undo(); await rest(300);

  const pan = async (step, frames) => {
    const gaps = [], own = []; let last = await frame();
    for (let i = 0; i < frames; i += 1) {
      work = 0;
      node.dispatchEvent(new WheelEvent("wheel", { deltaY: step, bubbles: true, cancelable: true }));
      const now = await frame(); gaps.push(now - last); own.push(work); last = now;
    }
    return { frame: stats(gaps), own: stats(own) };
  };
  out.panDown = await pan(24, 60); await rest(200);
  out.panBack = await pan(-24, 60); await rest(300);
  if (model.doc.elements.size < 100) return out;

  const redraw = [];
  for (let i = 0; i < 6; i += 1) {
    document.documentElement.classList.toggle("dark");
    await new Promise((r) => queueMicrotask(r));
    const t = performance.now(); await frame(); drawn(); redraw.push(performance.now() - t);
    await rest(60);
  }
  out.allTilesAgainMs = stats(redraw);

  const erase = [];
  tool("eraser"); eraser("part"); await rest(150);
  pen("pointerdown", 120, 300);
  for (let i = 1; i <= 120; i += 1) erase.push(timed(() => pen("pointermove", 120 + i * 6, 300 + 40 * Math.sin(i / 6))));
  out.eraseMoveMs = stats(erase);
  out.eraseUpMs = +timed(() => pen("pointerup", 840, 300)).toFixed(2);
  out.undoMs = +timed(() => model.undo()).toFixed(2);
  await rest(200);

  tool("lasso"); await rest(100);
  const loop = [[60, 60], [1200, 60], [1200, 600], [60, 600], [60, 60]];
  pen("pointerdown", ...loop[0]); for (const p of loop) pen("pointermove", ...p);
  out.lassoUpMs = +timed(() => pen("pointerup", 60, 60)).toFixed(2);
  await rest(200);
  const carry = [];
  pen("pointerdown", 600, 300); await frame();
  for (let i = 1; i <= 40; i += 1) { work = 0; const t = timed(() => pen("pointermove", 600, 300 + i * 3)); await frame(); carry.push(t + work); }
  pen("pointercancel", 600, 420);
  out.dragSelectionOwn = stats(carry);
  tool("room"); await rest(200);
  const room = [];
  pen("pointerdown", 700, 260); await frame();
  for (let i = 1; i <= 40; i += 1) { work = 0; const t = timed(() => pen("pointermove", 700, 260 + i * 4)); await frame(); room.push(t + work); }
  out.roomOwn = stats(room);
  out.roomUpMs = +timed(() => pen("pointerup", 700, 420)).toFixed(2);
  return out;
})()`;

const short = (value: unknown): string =>
  JSON.stringify(value).replace(/["{}]/g, "").replace(/,/g, ", ");

async function numbers(): Promise<void> {
  const page = await Page.open();
  for (const strokes of [0, 5000]) {
    await page.show(`strokes=${strokes}`, 1280, 800, 2);
    const result = await page.run<Record<string, unknown>>(NUMBERS);
    for (const [name, value] of Object.entries(result)) {
      console.log(strokes, name, short(value));
    }
  }
  await page.shoot("full");
  console.log("errors:", page.errors);
}

const wave = (x: number, y: number, n: number, step: number, high: number) =>
  Array.from(
    { length: n },
    (_, i) =>
      [x + i * step, y + high * Math.sin(i / 3), 0.2 + 0.6 * Math.abs(Math.sin(i / 9))] as const,
  );

/** The same piece of the page while the pen is still down and after it lifted. */
async function wetAgainstDry(page: Page): Promise<unknown> {
  const clip = { x: 160, y: 560, width: 560, height: 180, scale: 1 };
  const look = async () =>
    (await page.send<{ data: string }>("Page.captureScreenshot", { format: "png", clip })).data;
  const way = wave(200, 650, 100, 4.6, 50);
  const send = (type: string, [x, y, force]: readonly [number, number, number], buttons: number) =>
    page.send("Input.dispatchMouseEvent", {
      type,
      x,
      y,
      force,
      button: "left",
      buttons,
      clickCount: 1,
      pointerType: "pen",
    });
  await send("mousePressed", way[0], 1);
  for (const at of way.slice(1)) {
    await send("mouseMoved", at, 1);
  }
  await sleep(100);
  const wet = await look();
  await send("mouseReleased", way[way.length - 1], 0);
  await sleep(200);
  const dry = await look();
  writeFileSync(`${OUT}/wet.png`, Buffer.from(wet, "base64"));
  writeFileSync(`${OUT}/dry.png`, Buffer.from(dry, "base64"));
  return page.run(`(async () => {
    const read = async (data) => {
      const image = await createImageBitmap(await (await fetch("data:image/png;base64," + data)).blob());
      const canvas = new OffscreenCanvas(image.width, image.height);
      const ctx = canvas.getContext("2d");
      ctx.drawImage(image, 0, 0);
      return ctx.getImageData(0, 0, image.width, image.height).data;
    };
    const [a, b] = await Promise.all([read(${JSON.stringify(wet)}), read(${JSON.stringify(dry)})]);
    let ink = 0, off = 0, most = 0;
    for (let i = 0; i < a.length; i += 4) {
      const d = Math.abs(a[i] - b[i]);
      if (Math.abs(a[i] - a[0]) > 60 || Math.abs(b[i] - b[0]) > 60) ink += 1;
      if (d > 60) off += 1;
      most = Math.max(most, d);
    }
    return { ink, off, most };
  })()`);
}

async function looks(): Promise<void> {
  const page = await Page.open();
  for (const [name, search] of [
    ["light", "sample"],
    ["dark", "sample&dark"],
  ]) {
    await page.show(search, 1280, 800, 2);
    await page.drag(wave(180, 150, 90, 5, 26));
    await page.drag([
      [700, 200, 0.9],
      [800, 120, 0.9],
      [810, 220, 0.2],
      [820, 120, 0.9],
      [900, 210, 0.5],
    ]);
    await page.drag([[950, 200, 0.7]]);
    await page.drag(wave(360, 432, 60, 5, 10));
    await sleep(250);
    console.log(name, "pixels that change when the pen lifts:", await wetAgainstDry(page));
    await page.shoot(`${name}-ink`);
    await page.run("window.study.tool('lasso')");
    await sleep(150);
    await page.drag([
      [150, 90],
      [680, 90],
      [680, 220],
      [150, 220],
      [150, 90],
    ]);
    await page.run(
      "window.study.touch([...window.study.model.doc.elements.values()].filter((e) => e.type === 'stroke').at(-1).id)",
    );
    await sleep(250);
    await page.shoot(`${name}-selected`);
    await page.run("window.study.tool('room')");
    await sleep(150);
    const press = (type: string, y: number, buttons: number) =>
      page.send("Input.dispatchMouseEvent", {
        type,
        x: 900,
        y,
        button: "left",
        buttons,
        clickCount: 1,
        pointerType: "pen",
      });
    await press("mousePressed", 330, 1);
    await press("mouseMoved", 360, 1);
    await press("mouseMoved", 412, 1);
    await sleep(200);
    await page.shoot(`${name}-room`);
    await press("mouseReleased", 412, 0);
    await sleep(200);
    await page.shoot(`${name}-room-done`);
  }
  console.log("errors:", page.errors);
}

/** Portrait, enlarged, and a highlight still wet. */
async function sizes(): Promise<void> {
  const page = await Page.open();
  await page.show("strokes=700&template=ruled", 800, 1280, 2);
  await page.shoot("portrait");
  await page.show("strokes=700", 1280, 800, 2);
  await page.run("window.study.surface().zoomTo(3)");
  await sleep(500);
  await page.shoot("enlarged");
  await page.show("strokes=700&tool=marker", 1280, 800, 2);
  const press = (type: string, x: number, y: number, buttons: number) =>
    page.send("Input.dispatchMouseEvent", {
      type,
      x,
      y,
      button: "left",
      buttons,
      clickCount: 1,
      pointerType: "pen",
    });
  await press("mousePressed", 200, 230, 1);
  for (const [x, y] of [
    [400, 232],
    [600, 228],
    [400, 250],
    [300, 238],
  ]) {
    await press("mouseMoved", x, y, 1);
  }
  await sleep(150);
  await page.shoot("highlight-wet");
  await press("mouseReleased", 300, 238, 0);
  await sleep(200);
  await page.shoot("highlight-dry");
  console.log("errors:", page.errors);
}

async function papers(): Promise<void> {
  const page = await Page.open();
  for (const template of [
    "ruled",
    "narrow",
    "grid",
    "dots",
    "board",
    "cornell",
    "meeting",
    "day",
    "todo",
    "music",
  ]) {
    await page.show(`template=${template}`, 1280, 800, 1);
    await page.shoot(`paper-${template}`);
  }
  console.log("errors:", page.errors);
}

// Pictures of different pages do not disturb each other; numbers are taken alone.
if (what === "all" || what === "numbers") {
  await numbers();
}
if (what === "all" || what === "looks") {
  await Promise.all([looks(), papers(), sizes()]);
}
process.exit(0);
