// T3 Code's web client in a real Chromium, driven over the DevTools protocol with real pointer and
// key events. A card is a frame with no origin: the page cannot look into it, and neither can this
// but through the protocol.
import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export class Browser {
  #socket;
  #last = 0;
  #waiting = new Map();
  /** The script world of each frame, by the frame's id. */
  #worlds = new Map();
  /** Every address the browser asked for that is not T3's own. */
  strangers = [];

  static async start(program, port, home, origin) {
    const browser = new Browser();
    const flags = [
      ...["--headless=new", "--no-sandbox", "--no-first-run", "--disable-gpu", "--hide-scrollbars"],
      // The card's frame in the page's process, so that one connection sees both.
      ...["--disable-features=IsolateSandboxedIframes", "--disable-site-isolation-trials"],
      ...[`--remote-debugging-port=${port}`, `--user-data-dir=${home}/browser`],
      ...["--window-size=1280,1000", "about:blank"],
    ];
    browser.process = spawn(program, flags, { stdio: "ignore" });
    const debug = `http://127.0.0.1:${port}/json`;
    let pages;
    for (let tries = 0; pages === undefined; tries += 1) {
      pages = await fetch(debug).then(
        (answer) => answer.json(),
        () => undefined,
      );
      if (tries > 150) throw new Error("the browser did not start");
      await sleep(100);
    }
    const page = pages.find(({ type }) => type === "page");
    browser.#socket = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      browser.#socket.onopen = resolve;
      browser.#socket.onerror = () => reject(new Error("the browser refused the connection"));
    });
    browser.#socket.onmessage = ({ data }) => browser.#hear(JSON.parse(data), origin);
    for (const domain of ["Page", "Runtime", "DOM", "Network"])
      await browser.send(`${domain}.enable`);
    return browser;
  }

  #hear({ id, method, params, result, error }, origin) {
    if (id !== undefined) {
      this.#waiting.get(id)?.(error === undefined ? { result } : { error });
      this.#waiting.delete(id);
    } else if (method === "Runtime.executionContextCreated") {
      const { auxData, id: world } = params.context;
      if (auxData.isDefault) this.#worlds.set(auxData.frameId, world);
    } else if (method === "Runtime.executionContextsCleared") this.#worlds.clear();
    else if (method === "Network.requestWillBeSent") {
      const { url } = params.request;
      const own = [origin, "data:", "blob:", "about:"].some((start) => url.startsWith(start));
      if (!own) this.strangers.push(url);
    }
  }

  async send(method, params = {}) {
    this.#last += 1;
    const id = this.#last;
    const answered = new Promise((resolve) => this.#waiting.set(id, resolve));
    this.#socket.send(JSON.stringify({ id, method, params }));
    // What was asked of a page that a navigation takes away may never be answered: whoever asked
    // asks again, or the run says so.
    const late = setTimeout(
      () => this.#waiting.get(id)?.({ error: { message: "no answer" } }),
      30000,
    );
    const { result, error } = await answered;
    clearTimeout(late);
    this.#waiting.delete(id);
    if (error !== undefined) throw new Error(`${method}: ${error.message}`);
    return result;
  }

  async #evaluate(expression, contextId, returnByValue = true) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", {
      ...{ expression, contextId, returnByValue, awaitPromise: true },
    });
    if (exceptionDetails !== undefined) {
      throw new Error(`${expression}: ${exceptionDetails.exception?.description}`);
    }
    return result;
  }

  /** The value of `expression` in T3's page. */
  async page(expression) {
    return (await this.#evaluate(expression)).value;
  }

  /** The value of `expression` in the card numbered `card` of the page, the first being 0. */
  async card(card, expression) {
    const { objectId } = await this.#evaluate(`${CARDS}[${card}]`, undefined, false);
    if (objectId === undefined) return undefined;
    const { node } = await this.send("DOM.describeNode", { objectId });
    const world = this.#worlds.get(node.frameId);
    return world === undefined ? undefined : (await this.#evaluate(expression, world)).value;
  }

  cards() {
    return this.page(`${CARDS}.length`);
  }

  async goto(url) {
    await this.send("Page.navigate", { url });
  }

  async #press(x, y) {
    const at = { x, y, button: "left", clickCount: 1 };
    await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", ...at });
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at });
  }

  /** A click in the middle of what `element`, an expression, is in the page. */
  async click(element) {
    const at = await this.page(middleOf(element));
    await this.#press(...at);
  }

  /** A click on the button called `name` in a card, where a person sees it. */
  async clickInCard(card, name) {
    const button = `[...document.querySelectorAll("button")].find((b) => b.ariaLabel === ${JSON.stringify(name)})`;
    const inside = await this.card(card, middleOf(button));
    const frame = `(() => { const f = ${CARDS}[${card}]; const r = f.getBoundingClientRect(); return [r.x + f.clientLeft, r.y + f.clientTop]; })()`;
    // The timeline scrolls to it as a person would bring it into view; then it must stand still.
    const [, top] = await this.page(frame);
    const height = await this.page("innerHeight");
    if (top + inside[1] < 80 || top + inside[1] > height - 260) {
      await this.page(`${SCROLLER}.scrollBy(0, ${Math.round(top + inside[1] - height / 3)})`);
    }
    let at;
    for (let still = 0; still < 4; ) {
      await sleep(150);
      const now = await this.page(frame);
      still = String(now) === String(at) ? still + 1 : 0;
      at = now;
    }
    await this.#press(at[0] + inside[0], at[1] + inside[1]);
  }

  async type(text) {
    await this.send("Input.insertText", { text });
  }

  async key(key, code, windowsVirtualKeyCode, text) {
    for (const type of ["keyDown", "keyUp"]) {
      const said = type === "keyDown" && text !== undefined ? { text } : {};
      await this.send("Input.dispatchKeyEvent", {
        type,
        key,
        code,
        windowsVirtualKeyCode,
        ...said,
      });
    }
  }

  async light(scheme) {
    const features = [{ name: "prefers-color-scheme", value: scheme }];
    await this.send("Emulation.setEmulatedMedia", { features });
  }

  async shoot(file) {
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(file, Buffer.from(data, "base64"));
  }

  stop() {
    this.process.kill();
  }
}

/** The frames T3 draws MCP Apps in, in the conversation's order. */
const CARDS = `[...document.querySelectorAll('iframe[sandbox="allow-scripts allow-forms"]')]`;
/** What T3's timeline scrolls in: the nearest scrolling box around a card or a message. */
export const SCROLLER = `(() => { let at = ${CARDS}[0] ?? document.querySelector("[data-message-id]"); while (at && !(at.scrollHeight > at.clientHeight + 4 && /auto|scroll/.test(getComputedStyle(at).overflowY))) at = at.parentElement; return at ?? document.scrollingElement; })()`;

const middleOf = (element) =>
  `(() => { const r = (${element}).getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()`;
