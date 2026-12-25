/**
 * What Keeperbook says is saved on this device is there after the process was killed (INV-1, K1-REQ-05): in a real
 * Chromium with its own IndexedDB and locks, killed with SIGKILL the moment the lamp says so. Measures the pen as well.
 *
 *   bun scripts/trial-keeperbook-kill.ts [--rounds 10] [--chromium <path>]
 *
 * Chromium is Playwright's (`npx playwright install chromium`); nothing of Playwright is needed to drive it.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";

const argument = (name: string): string | undefined => {
  const at = process.argv.indexOf(`--${name}`);
  return at === -1 ? undefined : process.argv[at + 1];
};
const ROUNDS = Number(argument("rounds") ?? 10);
/** The page's own time for a pen that lifts, on a page of 5,000 strokes. */
const PEN_MS = 4;

function chromium(): string {
  const given = argument("chromium");
  if (given !== undefined) return given;
  const cache = join(homedir(), ".cache/ms-playwright");
  const found = (existsSync(cache) ? readdirSync(cache) : [])
    .filter((one) => one.startsWith("chromium_headless_shell-"))
    .sort()
    .map((one) => join(cache, one, "chrome-headless-shell-linux64/chrome-headless-shell"))
    .filter(existsSync)
    .pop();
  if (found === undefined) throw new Error("no Chromium: npx playwright install chromium");
  return found;
}

const root = join(import.meta.dir, "..");
const built = await Bun.build({
  entrypoints: [join(root, "dev/keeperbook-kill-page.ts")],
  target: "browser",
  define: { "import.meta.env.DEV": "false", "import.meta.env.PROD": "true" },
});
if (!built.success) throw new AggregateError(built.logs, "the page was not built");
const script = await built.outputs[0].text();
const server = Bun.serve({
  port: 0,
  fetch: ({ url }) =>
    url.endsWith("/page.js")
      ? new Response(script, { headers: { "content-type": "text/javascript" } })
      : new Response('<!doctype html><script type="module" src="/page.js"></script>', {
          headers: { "content-type": "text/html" },
        }),
});

/** One start of the browser on `profile`, driven over its own protocol. */
class Browser {
  private constructor(
    private readonly process: ChildProcess,
    private readonly port: number,
  ) {}

  static async start(profile: string): Promise<Browser> {
    const child = spawn(
      chromium(),
      ["--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-sandbox", "about:blank"],
      { stdio: ["ignore", "ignore", "pipe"] },
    );
    const port = await new Promise<number>((resolve, reject) => {
      let said = "";
      child.stderr?.on("data", (part) => {
        said += part;
        const found = /ws:\/\/[^:]+:(\d+)\//.exec(said)?.[1];
        if (found !== undefined) resolve(Number(found));
      });
      child.once("exit", () => reject(new Error(`Chromium ended: ${said}`)));
    });
    return new Browser(child, port);
  }

  /** A window of the page; answers with what runs an expression in it. */
  async window(): Promise<<T>(expression: string) => Promise<T>> {
    const asked = await fetch(
      `http://127.0.0.1:${this.port}/json/new?http://localhost:${server.port}/`,
      { method: "PUT" },
    );
    const { webSocketDebuggerUrl } = (await asked.json()) as { webSocketDebuggerUrl: string };
    const socket = new WebSocket(webSocketDebuggerUrl);
    await new Promise((resolve) => socket.addEventListener("open", resolve, { once: true }));
    let last = 0;
    const evaluate = <T>(expression: string): Promise<T> =>
      new Promise((resolve, reject) => {
        last += 1;
        const id = last;
        const hear = ({ data }: MessageEvent) => {
          const answer = JSON.parse(String(data));
          if (answer.id !== id) return;
          socket.removeEventListener("message", hear);
          const { result, exceptionDetails } = answer.result ?? {};
          if (exceptionDetails !== undefined) {
            reject(new Error(exceptionDetails.exception?.description ?? exceptionDetails.text));
          } else resolve(result?.value as T);
        };
        socket.addEventListener("message", hear);
        const params = { expression, awaitPromise: true, returnByValue: true };
        socket.send(JSON.stringify({ id, method: "Runtime.evaluate", params }));
      });
    while (!(await evaluate<boolean>("'keeperbook' in window"))) await Bun.sleep(20);
    return evaluate;
  }

  /** Without a word: the process and all it started are gone at once. */
  async kill(): Promise<void> {
    const ended = new Promise((resolve) => this.process.once("exit", resolve));
    this.process.kill("SIGKILL");
    await ended;
    // Its helpers notice, and let go of the profile.
    await Bun.sleep(150);
  }
}

const profile = mkdtempSync(join(tmpdir(), "keeperbook-kill-"));
const failures: string[] = [];
const written = new Set<string>();
const expect = (there: readonly string[], when: string) => {
  for (const id of written) if (!there.includes(id)) failures.push(`${when}: ${id} is lost`);
  if (new Set(there).size !== there.length) failures.push(`${when}: a stroke stands twice`);
};
try {
  for (let round = 1; round <= ROUNDS; round += 1) {
    const browser = await Browser.start(profile);
    const windows = [await browser.window(), await browser.window()];
    const seen = await windows[0]<string[]>('keeperbook.open("me")');
    expect(seen, `round ${round}, opened again`);
    await windows[1]('keeperbook.open("me")');
    // Two windows, each its own stroke; killed as soon as both were told that it is saved here.
    for (const id of await Promise.all(windows.map((run) => run<string>("keeperbook.write()")))) {
      written.add(id);
    }
    // They wrote at one moment, and neither had seen the other's journal.
    const orders = await windows[0]<(number | null)[]>("keeperbook.orders()");
    if (orders.length < 2 || orders.some((one) => !one) || new Set(orders).size < orders.length) {
      failures.push(`round ${round}: the journals stand at ${JSON.stringify(orders)}`);
    }
    await browser.kill();
  }
  const last = await Browser.start(profile);
  expect(await (await last.window())<string[]>('keeperbook.open("me")'), "at the end");
  const theirs = await (await last.window())<string[]>('keeperbook.open("you")');
  if (theirs.length > 0) failures.push("another account sees the strokes");
  console.log(
    `killed ${ROUNDS} times: ${written.size} strokes of two windows, all said to be saved, each journal at a place of its own`,
  );

  const run = await last.window();
  await run('keeperbook.open("pen", 5000, false)');
  for (const [how, more, measure] of [
    ["the model alone", "", "keeperbook.bare(50, 5000)"],
    ["live", "", "keeperbook.pen(50)"],
    ["alone, offline", 'keeperbook.open("pen-offline", 5000, true)', "keeperbook.pen(50)"],
  ]) {
    if (more !== "") await run(more);
    const runs: number[][] = [];
    for (let at = 0; at < 3; at += 1) runs.push(await run<number[]>(measure));
    const at = (took: number[], part: number) => took[Math.floor((took.length - 1) * part)];
    // The best of three: what a busy machine adds is not the page's.
    const took = runs.sort((a, b) => at(a, 0.5) - at(b, 0.5))[0];
    const [half, most] = [at(took, 0.5), at(took, 0.95)].map((one) => one.toFixed(2));
    console.log(`pen up on 5,000 strokes, ${how}: median ${half} ms, 95 % ${most} ms`);
    if (at(took, 0.5) > PEN_MS) failures.push(`the pen waits ${half} ms (${how})`);
  }
  await last.kill();
} finally {
  void server.stop(true);
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
for (const one of failures) console.error(`FAILED ${one}`);
process.exit(failures.length === 0 ? 0 : 1);
