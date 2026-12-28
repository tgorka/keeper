/**
 * Test only: real cores of keeper against a real keeper-hq (OKR-2). Each {@link RealCore} is a process of
 * `page_core` (`src-tauri/crates/keeper-files/examples/page_core.rs`) with a replica, a cache and a credential of
 * its own, spoken to through the app's own `CoreClient`. Between it and the server stands a {@link Relay} that can
 * be cut, which is what being offline is.
 *
 * ```sh
 * cargo build --manifest-path src-tauri/Cargo.toml -p keeper-files --features module --example page_core
 * KEEPER_HQ_LIVE_URL=http://127.0.0.1:<port> KEEPER_HQ_LIVE_OPERATOR_TOKEN=… KEEPER_HQ_LIVE_DATABASES=<domain> \
 *   bun run trial:keeperbook [scenes|outside|random|killed|outsider|limit|idle]
 * ```
 *
 * The domain is a THROWAWAY one of a throwaway server, never one that somebody uses: the trial fills it with pages. It has a
 * drive `main` with a folder `notes`, and the people `ann`, `ben`, `cid` (who write) and `rea` (who reads).
 *
 * - `KEEPER_PAGE_CORE`: another `page_core` than the one cargo builds here.
 * - `KEEPERBOOK_THROUGH=live`: the live session alone, without the page's own session and its journal.
 * - `KEEPERBOOK_SEEDS`, `KEEPERBOOK_ACTS`, `KEEPERBOOK_KILLS`: which random runs (`random.trial.ts`).
 * - `KEEPERBOOK_SETTLE=0`: the cores do not bring home in the background what a killed one still owed, as keeper does;
 * - `KEEPERBOOK_TRACE=<directory>`: for a case that fails, all that page and core said, what was in the journals, and, where
 *   something did not come in time, what every page, core and the server waited for.
 * - `KEEPER_HQ_LIVE_CONTROL`: a URL whose `/down` and `/up` stop and start the server and whose `/waits` tells what it waits for.
 * - `KEEPERBOOK_IDLE=1` (six minutes), `KEEPERBOOK_LIMIT=1` (takes every live place of the domain) and `KEEPERBOOK_RESTART=1` (stops
 *   the server, so it needs the control): these run only when asked for, each by itself.
 */
import { type ChildProcessWithoutNullStreams, execFile, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createConnection, createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import {
  type CoreClient,
  type CoreError,
  type CoreFrame,
  type CoreTransport,
  createCoreClient,
} from "@/lib/core/client";
import type { CacheReads } from "../session/page-files";

const { KEEPER_HQ_LIVE_URL, KEEPER_HQ_LIVE_OPERATOR_TOKEN, KEEPER_HQ_LIVE_DATABASES } = process.env;
const BINARY =
  process.env.KEEPER_PAGE_CORE ??
  path.resolve(import.meta.dirname, "../../../../src-tauri/target/debug/examples/page_core");

/** Why the trial does not run here, in a word; `null` when it does. */
export const missing: string | null = !KEEPER_HQ_LIVE_URL
  ? "KEEPER_HQ_LIVE_URL is not set"
  : !KEEPER_HQ_LIVE_OPERATOR_TOKEN
    ? "KEEPER_HQ_LIVE_OPERATOR_TOKEN is not set"
    : !existsSync(BINARY)
      ? "page_core is not built"
      : null;

/** The same for a trial that runs only when `name` is set. */
export const missingWithout = (name: string): string | null =>
  missing ?? (process.env[name] ? null : `${name} is not set`);

const SERVER = KEEPER_HQ_LIVE_URL ?? "";
export const DOMAIN = (KEEPER_HQ_LIVE_DATABASES ?? "").split(",")[0];

export const sleep = (ms: number): Promise<void> =>
  new Promise((resolve) => setTimeout(resolve, ms));

/** Asks until it is so; says what did not come. */
export async function until(
  what: string,
  done: () => boolean | Promise<boolean>,
  withinMs = 20_000,
): Promise<number> {
  const from = performance.now();
  while (!(await done())) {
    if (performance.now() - from > withinMs) throw new Error(`not in ${withinMs} ms: ${what}`);
    await sleep(10);
  }
  return performance.now() - from;
}

/** Stops or starts the server itself. */
export async function control(what: "down" | "up"): Promise<void> {
  const answer = await fetch(`${process.env.KEEPER_HQ_LIVE_CONTROL}/${what}`, { method: "POST" });
  if (!answer.ok) throw new Error(`the server's control: ${answer.status}`);
}

/** What the server and its database wait for, where the control tells it. */
export async function serverWaits(): Promise<string> {
  const { KEEPER_HQ_LIVE_CONTROL } = process.env;
  if (!KEEPER_HQ_LIVE_CONTROL) return "no control";
  const answer = await fetch(`${KEEPER_HQ_LIVE_CONTROL}/waits`, {
    signal: AbortSignal.timeout(10_000),
  });
  return answer.text();
}

/** The way from one device to the server: cut, it is a device without a network. */
class Relay {
  private readonly sockets = new Set<Socket>();
  private open = true;
  private constructor(
    private readonly server: Server,
    readonly url: string,
  ) {}

  static async start(): Promise<Relay> {
    const to = new URL(SERVER);
    let relay: Relay;
    const server = createServer((near) => {
      if (!relay.open) return void near.destroy();
      const far = createConnection({ host: to.hostname, port: Number(to.port) });
      const silence = () => void far.unpipe(near);
      relay.lines.add(silence);
      near.on("close", () => relay.lines.delete(silence));
      for (const [one, other] of [
        [near, far],
        [far, near],
      ]) {
        relay.sockets.add(one);
        one.setNoDelay(true);
        one.on("error", () => other.destroy());
        if (one === near) {
          near.on("data", (part) => {
            if (relay.deafTo !== null && part.includes(relay.deafTo)) near.destroy();
            if (relay.muteTo !== null && part.includes(relay.muteTo)) {
              relay.muteTo = null;
              far.unpipe(near);
              // Before the network goes nothing is heard over the other lines either.
              if (relay.cutAfter) for (const silence of relay.lines) silence();
              // The server has it by then.
              setTimeout(() => (relay.cutAfter ? relay.cut() : near.destroy()), 700);
            }
          });
        }
        one.on("close", () => {
          relay.sockets.delete(one);
          other.destroy();
        });
        one.pipe(other);
      }
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("no port");
    relay = new Relay(server, `http://127.0.0.1:${address.port}`);
    return relay;
  }

  /** Whoever says this to the server has the line drop, and no answer; `null`: everything goes through. */
  deafTo: string | null = null;
  /** Whoever says this next is heard, and gets no answer; with {@link cutAfter} the line is cut after it. */
  muteTo: string | null = null;
  cutAfter = false;
  /** Stops what the server says, line by line. */
  private readonly lines = new Set<() => void>();

  cut(): void {
    this.open = false;
    for (const socket of this.sockets) socket.destroy();
  }

  heal(): void {
    this.open = true;
  }

  end(): void {
    this.cut();
    this.server.close();
  }
}

/** The operator gives `actor` another role in the trial's domain. */
export async function giveRole(actor: string, role: "owner" | "reader"): Promise<void> {
  const token = KEEPER_HQ_LIVE_OPERATOR_TOKEN ?? "";
  const headers = { authorization: `Bearer ${token}`, "content-type": "application/json" };
  // Another case may change the map in between: then it is asked again.
  await until(`${actor} is ${role}`, async () => {
    const map = (await (await fetch(`${SERVER}/admin/map`, { headers })).json()) as {
      revision: unknown;
    };
    const body = JSON.stringify({
      request_id: crypto.randomUUID(),
      expected_revision: Number(map.revision),
      command: { op: "set_membership", domain: DOMAIN, actor_id: actor, role },
    });
    const answer = await fetch(`${SERVER}/admin/map`, { method: "POST", headers, body });
    const { outcome } = (await answer.json()) as { outcome?: string };
    return outcome === "applied";
  });
}

async function post(at: string, token: string, body: object): Promise<Record<string, string>> {
  const answer = await fetch(`${SERVER}${at}`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!answer.ok) throw new Error(`${at}: ${answer.status} ${await answer.text()}`);
  return (await answer.json()) as Record<string, string>;
}

type Line = {
  id?: number;
  ready?: boolean;
  value?: unknown;
  error?: CoreError;
  event?: unknown;
  end?: CoreError | null;
};

/** No number twice, over all processes: what is told to one that ended means nothing to the next. */
let asked = 0;

/** One process of the core, and what is still asked of it. */
class Process {
  private readonly child: ChildProcessWithoutNullStreams;
  private readonly waiting = new Map<number, (line: Line) => void>();
  readonly ready: Promise<void>;
  readonly over: Promise<void>;
  /** What it said on its error output. */
  said = "";

  constructor(args: readonly string[], heard: (part: string) => void) {
    this.child = spawn(BINARY, args, { stdio: "pipe" });
    this.child.stderr.on("data", (part) => {
      this.said += String(part);
      heard(String(part));
      if (process.env.KEEPERBOOK_TRACE) console.log(String(part));
    });
    // Whoever was killed is written to no more.
    this.child.stdin.on("error", () => {});
    this.over = new Promise((resolve) => {
      // Not "close": that waits for its pipes as well, which now and then never say that they ended.
      this.child.on("exit", () => {
        for (const tell of [...this.waiting.values()]) {
          tell({ error: { code: "UNAVAILABLE", reason: "gone", message: "", retryable: true } });
        }
        resolve();
      });
    });
    this.ready = new Promise((resolve, reject) => {
      createInterface({ input: this.child.stdout }).on("line", (text) => {
        const line = JSON.parse(text) as Line;
        if (line.ready) resolve();
        else if (line.id !== undefined) this.waiting.get(line.id)?.(line);
      });
      void this.over.then(() => reject(new Error(`the core ended: ${this.said}`)));
    });
    this.ready.catch(() => {});
  }

  private write(line: object): void {
    this.child.stdin.write(`${JSON.stringify(line)}\n`);
  }

  ask(what: object): Promise<unknown> {
    asked += 1;
    const id = asked;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, ({ value, error }) => {
        this.waiting.delete(id);
        if (error === undefined) resolve(value);
        else reject(error);
      });
      this.write({ id, ...what });
    });
  }

  watch(operation: string, input: unknown, onFrame: (frame: CoreFrame) => void): number {
    asked += 1;
    const id = asked;
    this.waiting.set(id, (line) => {
      if ("event" in line) return onFrame({ type: "event", seq: 0, output: line.event });
      this.waiting.delete(id);
      onFrame({ type: "end", error: line.end ?? line.error });
    });
    this.write({ id, watch: operation, input });
    return id;
  }

  cancel(id: number): void {
    this.waiting.delete(id);
    this.write({ id, stop: true });
  }

  /** What its threads do, by gdb; where there is none, or it is gone, that. */
  stacks(): Promise<string> {
    const { pid, exitCode, signalCode } = this.child;
    if (exitCode !== null || signalCode !== null) {
      return Promise.resolve(`ended: ${exitCode ?? signalCode}`);
    }
    const args = ["-p", String(pid), "-batch", "-ex", "thread apply all backtrace 30"];
    return new Promise((resolve) => {
      execFile("gdb", args, { timeout: 30_000, maxBuffer: 1e8 }, (error, out) =>
        resolve(out || String(error)),
      );
    });
  }

  async end(signal: "SIGKILL" | null): Promise<void> {
    if (signal === null) this.child.stdin.end();
    else this.child.kill(signal);
    await this.over;
  }
}

/** Everything of a trial that has to end with it. */
const toEnd = new Set<RealCore>();
export async function endAll(): Promise<void> {
  await Promise.all([...toEnd].map((core) => core.end()));
}

/** What went between a page and its core, for whoever looks into a failure; `KEEPERBOOK_TRACE=<directory>` keeps it. */
export interface Said {
  readonly ms: number;
  readonly who: string;
  readonly what: string;
  readonly body: unknown;
}

/** A device of a person: it can lose its network, be killed, and start again over what it left. */
export class RealCore {
  readonly client: CoreClient;
  readonly target: { readonly server: string; readonly domain: string };
  private process: Process;

  private constructor(
    readonly actor: string,
    readonly clientId: string,
    private readonly dir: string,
    private readonly relay: Relay,
  ) {
    this.target = { server: relay.url, domain: DOMAIN };
    this.process = this.spawn();
    const transport: CoreTransport = {
      call: async (call, input) => {
        this.note(`ask ${call}`, input);
        const asked = `${call} since ${Math.round(performance.now())}`;
        this.unanswered.push(asked);
        const answer = await this.process
          .ask({ call, input })
          .catch((error: unknown) => {
            this.note(`refusal ${call}`, error);
            throw error;
          })
          .finally(() => {
            this.unanswered.splice(this.unanswered.indexOf(asked), 1);
          });
        this.note(`answer ${call}`, answer);
        return answer;
      },
      watch: async (operation, input, onFrame) =>
        this.process.watch(operation, input, (frame) => {
          this.note(`event ${operation}`, frame);
          onFrame(frame);
        }),
      cancel: async (id) => this.process.cancel(id),
      describe: () => Promise.reject(new Error("not asked here")),
    };
    this.client = createCoreClient(transport);
  }

  static async open(actor: string): Promise<RealCore> {
    const { code } = await post("/pair/start", KEEPER_HQ_LIVE_OPERATOR_TOKEN ?? "", {
      actorId: actor,
    });
    const name = `${actor} trial`;
    const { token, clientId } = await post("/pair/redeem", code, { name, host: "trial" });
    const dir = mkdtempSync(path.join(tmpdir(), "page-core-"));
    writeFileSync(path.join(dir, "token"), token, { mode: 0o600 });
    const core = new RealCore(actor, clientId, dir, await Relay.start());
    toEnd.add(core);
    await core.process.ready;
    await core.connected();
    return core;
  }

  /** What the core was asked and has not answered. */
  readonly unanswered: string[] = [];
  /** Everything said here so far; empty unless it is kept. */
  readonly trace: Said[] = [];

  note(what: string, body: unknown): void {
    if (!process.env.KEEPERBOOK_TRACE) return;
    this.trace.push({
      ms: Math.round(performance.now()),
      who: this.actor,
      what,
      body: structuredClone(body),
    });
  }

  private readonly hearing = new Set<(part: string) => void>();

  /** The next time the core brings home in the background what it owed. */
  async settles(): Promise<void> {
    let hear = (_: string) => {};
    await new Promise<void>((resolve) => {
      hear = (part) => {
        if (part.includes("settling begins")) resolve();
      };
      this.hearing.add(hear);
    });
    this.hearing.delete(hear);
  }

  private spawn(): Process {
    const { relay, actor, clientId, dir } = this;
    return new Process(
      [relay.url, DOMAIN, actor, clientId, path.join(dir, "token"), dir],
      (part) => {
        this.note("said", part);
        for (const hear of this.hearing) hear(part);
      },
    );
  }

  call(operation: string, input: object = {}): Promise<Record<string, unknown>> {
    const call = this.client.call as (operation: string, input: unknown) => Promise<unknown>;
    return call(operation, { target: this.target, ...input }) as Promise<Record<string, unknown>>;
  }

  async state(): Promise<{ link: string; pending: number }> {
    return (await this.process.ask({ state: true })) as { link: string; pending: number };
  }

  /** Has the server close the live file, whoever is on it. */
  async closeLive(entry: string): Promise<void> {
    await this.process.ask({ close: entry });
  }

  /** What this core waits for, for a trial that does not go on. */
  async inside(): Promise<string> {
    const late = sleep(3_000).then(() => "does not answer");
    const state = await Promise.race([this.state().then(JSON.stringify), late]).catch(String);
    const { said } = this.process;
    const waits = this.unanswered.join(", ") || "nothing";
    return `replica ${state}; not answered: ${waits}; said: ${said.slice(-2_000)}\n${await this.process.stacks()}`;
  }

  /** Until the replica is linked and holds the drive. */
  async connected(): Promise<void> {
    await until(`${this.actor}'s drive`, async () => {
      const at = { drive: "main", path: "notes" };
      const there = await this.call("files.ls", at).catch(() => null);
      return there !== null && (await this.state()).link === "Connected";
    });
  }

  /** What the core left on this device's disk of live pages it still owed the server something of. */
  drafts(): Record<string, unknown>[] {
    const dir = path.join(this.dir, "files", "live-drafts");
    if (!existsSync(dir)) return [];
    // Beside them may lie one that was being written as the core was killed: it is no draft yet.
    const kept = readdirSync(dir).filter((name) => name.endsWith(".json"));
    return kept.map((name) => JSON.parse(readFileSync(path.join(dir, name), "utf8")));
  }

  /** The drafts of a killed core as a keeper before this one wrote them: without a word on what their ground is. */
  agesDrafts(): void {
    const dir = path.join(this.dir, "files", "live-drafts");
    for (const name of readdirSync(dir).filter((it) => it.endsWith(".json"))) {
      const { ground_is_sure: _, ...draft } = JSON.parse(
        readFileSync(path.join(dir, name), "utf8"),
      );
      writeFileSync(path.join(dir, name), JSON.stringify(draft));
    }
  }

  /** Whether anything of a live page waits on this device's disk, in whatever form. */
  owesNothing(): boolean {
    const dir = path.join(this.dir, "files", "live-drafts");
    if (!existsSync(dir)) return true;
    return !readdirSync(dir).some((name) => /\.(json|copy|words)$/.test(name));
  }

  offline(): void {
    this.relay.cut();
  }

  online(): void {
    this.relay.heal();
  }

  /** One question of the core never reaches the server, however often it is asked; the rest does. */
  neverAsks(operation: string | null): void {
    this.relay.deafTo = operation;
  }

  /** The server does what is asked next with this operation, and its answer is lost; `cut`: and the network with it. */
  losesAnswerOf(operation: string, cut = false): void {
    this.relay.cutAfter = cut;
    this.relay.muteTo = operation;
  }

  /** The replica is lost under the running app, with all that waited in it, and an empty one takes its place. */
  async replicaAnew(): Promise<void> {
    this.note("replica anew", null);
    await this.process.ask({ anew: true });
  }

  private replicaFiles(): string[] {
    return readdirSync(this.dir).filter((name) => name.startsWith("replica.sqlite"));
  }

  /** The replica of a killed core is gone. */
  loseReplica(): void {
    for (const name of this.replicaFiles()) rmSync(path.join(this.dir, name));
  }

  /** The replica of a killed core as it is; what this answers with puts it back in the place of a later one. */
  keepReplica(): () => void {
    const kept = this.replicaFiles().map(
      (name) => [name, readFileSync(path.join(this.dir, name))] as const,
    );
    return () => {
      this.loseReplica();
      for (const [name, body] of kept) writeFileSync(path.join(this.dir, name), body);
    };
  }

  /** The process is gone as when the system kills it. */
  async kill(): Promise<void> {
    this.note("killed", null);
    await this.process.end("SIGKILL");
    this.note("drafts", this.drafts());
  }

  async startAgain(): Promise<void> {
    this.process = this.spawn();
    await this.process.ready;
  }

  /** A new page file, or a new version of one: the answer of `files.put`. */
  put(at: object, body: string | Uint8Array): Promise<Record<string, unknown>> {
    return this.call("files.put", {
      ...at,
      content: Buffer.from(body as Uint8Array).toString("base64"),
      written: true,
    });
  }

  /** The file as the drive has it, its body fetched. */
  async file(at: object): Promise<{ revision: string; bytes: Buffer; name: string; id: string }> {
    const { entry, file } = (await this.call("files.get", at)) as {
      entry: { revision: string; name: string; id: string };
      file: string;
    };
    return { ...entry, bytes: readFileSync(file) };
  }

  /** What the shell reads for the page: the body the device has. */
  readonly reads: CacheReads = {
    get: (_domain, entry) => this.call("files.get", { entry }),
    text: async (_domain, entry, contentId) => {
      if (contentId === undefined) {
        return { text: (await this.file({ entry })).bytes.toString("utf8") };
      }
      // An older version: from what this device's cache holds, and nowhere else.
      const body = path.join(this.dir, "files", "cache", contentId.replace(":", "/"));
      if (existsSync(body)) return { text: readFileSync(body, "utf8") };
      throw { code: "NOT_FOUND", reason: "not_cached", message: "not here", retryable: true };
    },
    bytes: async (_domain, entry) => {
      const { bytes } = await this.file({ entry });
      return new Uint8Array(bytes).buffer;
    },
  };

  async end(): Promise<void> {
    toEnd.delete(this);
    this.relay.end();
    await this.process.end("SIGKILL");
    rmSync(this.dir, { recursive: true, force: true });
  }
}
