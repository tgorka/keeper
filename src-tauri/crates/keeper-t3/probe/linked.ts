#!/usr/bin/env bun
import { Database } from "bun:sqlite";
/**
 * Probes two throwaway T3 Code servers linked to each other with what keeper asks of T3's `/mcp` and
 * how it gets the credential for it (AA/AD-11), checks each claim and records the exchanges as
 * fixtures. As probe.ts it re-runs itself in sandbox.sh, where nothing of the person's is reachable:
 *
 *   bun linked.ts --server /path/to/t3
 *
 * Exit code 1 when a claim no longer holds. `alder` is the T3 of this device, `birch` the other one.
 */
import { type ChildProcess, spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const at = process.argv.indexOf("--server");
const SERVER = at === -1 ? "" : (process.argv[at + 1] ?? "");
if (!SERVER) throw new Error("--server /path/to/t3 is required: the T3 Code 0.1.17 command");
if (process.env.T3_PROBE_INSIDE !== "1") {
  const here = path.dirname(new URL(import.meta.url).pathname);
  fs.rmSync(path.join(here, "run"), { recursive: true, force: true });
  fs.rmSync(path.join(here, "fixtures"), { recursive: true, force: true });
  const ran = spawnSync(
    path.join(here, "sandbox.sh"),
    ["--setenv", "T3_PROBE_INSIDE", "1", "bun", "/home/probe/linked.ts", ...process.argv.slice(2)],
    { stdio: "inherit" },
  );
  process.exit(ran.status ?? 1);
}

// biome-ignore lint: wire values are inspected loosely on purpose in this prober
type Any = any;
const FIXTURES = "/home/probe/fixtures";
const HOME = "/home/user";
const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const uid = () => crypto.randomUUID();

// ── What is written down ─────────────────────────────────────────────────────────────────────

/** What a credential, a session or an id is called in the fixtures. */
const names = new Map<string, string>();
const fake = (real: string, name: string) => {
  names.set(real, name);
  return real;
};
const SECRET =
  /^(token|credential|access_token|authorization|code|code_verifier|client_id|state)$/i;
const PLAIN = new Set(["code", "S256", "authorization_code", "invalid_mcp_credential"]);
function redact(value: Any, field = ""): Any {
  if (Array.isArray(value)) return value.map((one) => redact(one));
  if (value !== null && typeof value === "object")
    return Object.fromEntries(Object.entries(value).map(([key, one]) => [key, redact(one, key)]));
  if (typeof value !== "string" || !SECRET.test(field)) return value;
  const known = new Set(names.values()).has(value.replace(/^Bearer /, ""));
  return known || PLAIN.has(value) ? value : "<redacted>";
}
const uuids = new Map<string, string>();
function sanitize(value: unknown): Any {
  let text = JSON.stringify(value ?? null);
  for (const [real, name] of names) text = text.replaceAll(real, name);
  text = text
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, (id) => {
      if (/^[03]0000000-0000-4000-8000-/.test(id)) return id;
      const n = String(uuids.size + 1).padStart(12, "0");
      if (!uuids.has(id)) uuids.set(id, `30000000-0000-4000-8000-${n}`);
      return uuids.get(id) as string;
    })
    .replace(/([?&](?:code|state)=)[^\s"&]+/g, "$1<redacted>")
    .replace(/\/home\/user\/(alder|birch)/g, "/srv/$1");
  return redact(JSON.parse(text));
}
let ordinal = 0;
function record(name: string, value: unknown) {
  ordinal += 1;
  fs.writeFileSync(`${FIXTURES}/${name}.json`, `${JSON.stringify(sanitize(value), null, 2)}\n`);
}
const claims: { claim: string; held: boolean }[] = [];
function claim(text: string, held: boolean) {
  claims.push({ claim: text, held });
  console.log(held ? `ok    ${text}` : `WRONG ${text}`);
}

// ── Two servers ──────────────────────────────────────────────────────────────────────────────

class Machine {
  readonly home: string;
  readonly base: string;
  readonly origin: string;
  readonly env: Record<string, string>;
  private child!: ChildProcess;

  constructor(
    readonly name: string,
    readonly port: number,
  ) {
    this.home = `${HOME}/${name}`;
    this.base = `${this.home}/t3`;
    this.origin = `http://127.0.0.1:${port}`;
    this.env = {
      HOME: this.home,
      USER: "user",
      LANG: "C.UTF-8",
      PATH: `${HOME}/bin`,
      T3CODE_LAN: "false",
      T3CODE_TELEMETRY_ENABLED: "false",
      T3CODE_NO_BROWSER: "true",
    };
    fs.mkdirSync(`${this.base}/userdata`, { recursive: true });
    fs.mkdirSync(`${this.home}/work`, { recursive: true });
    const drivers = "codex claudeAgent cursor fx opencode antigravity kiro pi muse".split(" ");
    const off = drivers.map((driver) => [driver, { driver, enabled: false }]);
    const config = {
      source: "local",
      commandPath: `${HOME}/bin/node`,
      commandArgs: ["/home/probe/stub-acp-agent.mjs"],
    };
    const stub = { driver: "acpRegistry", displayName: "Stub", enabled: true, config };
    const settings = {
      environmentName: name,
      providerInstances: { ...Object.fromEntries(off), stub },
    };
    fs.writeFileSync(`${this.base}/userdata/settings.json`, JSON.stringify(settings));
  }

  async start() {
    const serve = ["serve", "--host", "127.0.0.1", "--port", String(this.port), "--no-browser"];
    this.child = spawn(SERVER, [...serve, "--base-dir", this.base, `${this.home}/work`], {
      env: this.env,
      cwd: this.home,
      stdio: "ignore",
    });
    for (let tries = 0; tries < 600; tries += 1) {
      const up = await fetch(`${this.origin}/.well-known/t3/environment`).catch(() => null);
      if (up?.ok) return ((await up.json()) as Any).environmentId as string;
      await sleep(100);
    }
    throw new Error(`${this.name} did not start`);
  }

  signal(name: NodeJS.Signals) {
    this.child?.kill(name);
  }

  async stop() {
    if (!this.child || this.child.exitCode !== null || this.child.signalCode !== null) return;
    const gone = new Promise((resolve) => this.child.once("exit", resolve));
    this.child.kill("SIGCONT");
    this.child.kill("SIGTERM");
    await Promise.race([gone, sleep(15_000).then(() => this.child.kill("SIGKILL"))]);
  }

  cli(...args: string[]) {
    const ran = spawnSync(SERVER, [...args, "--base-dir", this.base], {
      env: this.env,
      encoding: "utf8",
      cwd: this.home,
    });
    let json: Any = null;
    try {
      json = JSON.parse(ran.stdout);
    } catch {}
    return { command: ["t3", ...args, "--base-dir", "<home>/.t3"], exitCode: ran.status, json };
  }
}

/** One socket call, with the frames that are its own. */
async function rpc(machine: Machine, token: string, tag: string, payload: Any) {
  const socket = new WebSocket(`ws://127.0.0.1:${machine.port}/ws?orchestrationProtocol=2`, {
    headers: { authorization: `Bearer ${token}` },
  } as Any);
  const frames: Any[] = [];
  await new Promise<void>((resolve, reject) => {
    socket.onopen = () => resolve();
    socket.onerror = () => reject(new Error("the socket was refused"));
  });
  const exit = new Promise<Any>((resolve) => {
    socket.onmessage = ({ data }) => {
      const frame = JSON.parse(String(data));
      if (frame.requestId !== "1") return;
      frames.push({ dir: "recv", frame });
      if (frame._tag === "Exit") resolve(frame.exit);
      // A stream is only looked at: that it began is what is asked.
      if (frame._tag === "Chunk") resolve({ _tag: "Chunk", values: frame.values });
    };
    setTimeout(() => resolve({ _tag: "Timeout" }), 20_000);
  });
  const frame = { _tag: "Request", id: "1", tag, payload, headers: [] };
  frames.push({ dir: "send", frame });
  socket.send(JSON.stringify(frame));
  const answer = await exit;
  socket.close();
  return { exit: answer, frames };
}

// ── `/mcp` ───────────────────────────────────────────────────────────────────────────────────

async function post(machine: Machine, route: string, headers: Record<string, string>, body: Any) {
  const form = body instanceof URLSearchParams;
  const kind = form ? "application/x-www-form-urlencoded" : "application/json";
  const sent = { "content-type": kind, ...headers };
  const response = await fetch(machine.origin + route, {
    method: "POST",
    headers: sent,
    body: form ? body : JSON.stringify(body),
  });
  const text = await response.text();
  let answer: Any = text;
  try {
    answer = JSON.parse(text);
  } catch {}
  const kept = ["content-type", "mcp-session-id"].flatMap((name) => {
    const value = response.headers.get(name);
    return value === null ? [] : [[name, value]];
  });
  return {
    request: {
      method: "POST",
      path: route,
      headers: sent,
      body: form ? Object.fromEntries(body) : body,
    },
    response: { status: response.status, headers: Object.fromEntries(kept), body: answer },
    bytes: text.length,
  };
}
const exchange = ({ request, response }: Awaited<ReturnType<typeof post>>) => ({
  request,
  response,
});

class Mcp {
  private session = "";
  constructor(
    readonly machine: Machine,
    readonly token: string,
  ) {}
  headers() {
    return {
      accept: "application/json, text/event-stream",
      authorization: `Bearer ${this.token}`,
      ...(this.session === ""
        ? {}
        : { "mcp-session-id": this.session, "mcp-protocol-version": "2025-06-18" }),
    };
  }
  rpc(body: Any) {
    return post(this.machine, "/mcp", this.headers(), { jsonrpc: "2.0", ...body });
  }
  async open(name: string) {
    this.session = "";
    const params = {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "keeper", version: "0" },
    };
    const hello = await this.rpc({ id: 1, method: "initialize", params });
    const id = hello.response.headers["mcp-session-id"];
    if (typeof id === "string") this.session = fake(id, name);
    const ready = await this.rpc({ method: "notifications/initialized" });
    return { hello, ready };
  }
  async tool(name: string, args: Any) {
    const call = await this.rpc({ id: 1, method: "tools/call", params: { name, arguments: args } });
    const result = (call.response.body as Any)?.result;
    return { call, refused: result?.isError === true, value: result?.structuredContent };
  }
}

const REDIRECT = "http://127.0.0.1/cb";
async function credential(machine: Machine, name: string, records: boolean) {
  const args = ["auth", "pairing", "create", "--scope", "orchestration:read", "--ttl", "5m"];
  const made = machine.cli(...args, "--label", "keeper list", "--json");
  fake(made.json.credential, "FAKELISTCODE");
  const steps: Record<string, Any> = {};
  steps.pairing = { command: made.command, exitCode: made.exitCode, stdout: made.json };
  const client = { client_name: "keeper list", redirect_uris: [REDIRECT] };
  const register = await post(machine, "/oauth/mcp/register", {}, client);
  const client_id = fake((register.response.body as Any).client_id, `fake-client-${name}`);
  const verifier = fake(crypto.randomBytes(32).toString("base64url"), `fake-verifier-${name}`);
  const state = fake(crypto.randomBytes(16).toString("base64url"), `fake-state-${name}`);
  const resource = `${machine.origin}/mcp`;
  const decision = await post(
    machine,
    "/oauth/mcp/decision",
    {},
    {
      authorization: {
        response_type: "code",
        client_id,
        redirect_uri: REDIRECT,
        code_challenge: crypto.createHash("sha256").update(verifier).digest("base64url"),
        code_challenge_method: "S256",
        state,
        resource,
      },
      decision: { _tag: "pairing-code", access: "read-only", code: made.json.credential },
    },
  );
  const back = new URL((decision.response.body as Any).redirectTo);
  const token = await post(
    machine,
    "/oauth/mcp/token",
    {},
    new URLSearchParams({
      grant_type: "authorization_code",
      code: back.searchParams.get("code") ?? "",
      redirect_uri: REDIRECT,
      client_id,
      code_verifier: verifier,
      resource,
    }),
  );
  const granted = token.response.body as Any;
  const real = granted.access_token as string;
  if (records) {
    claim(
      "the code for the list grants reading alone",
      made.json.scopes.join() === "orchestration:read",
    );
    claim(
      "the decision answers a redirect with the state it was given",
      back.searchParams.get("state") === state,
    );
    claim("the token is for reading alone", granted.scope === "orchestration:read");
    claim("the token lasts 30 days", granted.expires_in === 30 * 24 * 60 * 60);
  }
  const claimed = JSON.parse(Buffer.from(real.split(".")[0], "base64url").toString());
  const listed = machine.cli("auth", "session", "list", "--json").json as Any[];
  if (records)
    claim(
      "the token names its own session, which T3's command lists as keeper list",
      listed.some(
        ({ sessionId, client }) => sessionId === claimed.sid && client?.label === "keeper list",
      ),
    );
  fake(real, `fake-list-token-${name}`);
  if (records) {
    record("mcp-cli-pairing-create", steps.pairing);
    record("mcp-oauth-register", exchange(register));
    record("mcp-oauth-decision", exchange(decision));
    record("mcp-oauth-token", exchange(token));
  }
  return { token: real, session: claimed.sid as string };
}

// ── The exchanges ────────────────────────────────────────────────────────────────────────────

const alder = new Machine("alder", 3841);
const birch = new Machine("birch", 3842);

async function run() {
  fs.mkdirSync(`${HOME}/bin`, { recursive: true });
  for (const tool of ["node", "git", "bash", "sh", "env", "ls", "cat"]) {
    const found = Bun.which(tool);
    if (found) fs.symlinkSync(fs.realpathSync(found), `${HOME}/bin/${tool}`);
  }
  fake(await alder.start(), "30000000-0000-4000-8000-00000000000a");
  const there = fake(await birch.start(), "30000000-0000-4000-8000-00000000000b");
  for (const [from, to] of [
    [alder, birch],
    [birch, alder],
  ]) {
    const code = to.cli("auth", "pairing", "create", "--json").json.credential;
    const linked = ["environment", "link", to.origin, "--pairing-code", code];
    from.cli(...linked, "--access", "read-only");
  }
  const two = ["--scope", "orchestration:read", "--scope", "orchestration:operate"];
  const issue = (machine: Machine) =>
    machine.cli("auth", "session", "issue", ...two, "--json").json.token as string;
  const [first, other] = [fake(issue(alder), "fake-token-keeper"), issue(birch)];

  const garden = uid();
  await rpc(birch, other, "projects.mutate", {
    type: "project.create",
    commandId: uid(),
    projectId: garden,
    title: "Garden",
    workspaceRoot: `${birch.home}/work/garden`,
    createWorkspaceRootIfMissing: true,
  });
  const config = (await rpc(birch, other, "server.getConfig", {})).exit.value;
  const provider = config.providers.find((one: Any) => one.enabled && one.models?.length > 0);
  const model = provider.models.find((one: Any) => one.isDefault) ?? provider.models[0];
  const launch = async (title: string, text?: string) => {
    const threadId = uid();
    await rpc(birch, other, "orchestration.launchThread", {
      commandId: uid(),
      threadId,
      projectId: garden,
      title,
      modelSelection: { instanceId: provider.instanceId, model: model.slug },
      runtimeMode: "approval-required",
      interactionMode: "default",
      workspaceStrategy: { type: "root" },
      ...(text ? { initialMessage: { text, attachments: [] } } : {}),
    });
    return threadId;
  };
  const asks = await launch("Asks a question", "INPUT");
  await launch("Asks for approval", "ASK");
  await launch("Works on", "HANG");
  await launch("Is quiet");
  await sleep(2_500);

  // What keeper's first credential reaches of all this.
  const counted = await rpc(alder, first, "peerLinks.names", {});
  record("ws-peer-links-names", counted.frames);
  claim("keeper's first token may count the links", counted.exit.value?.links?.length === 1);
  const refusedThere = await new Mcp(alder, first).open("unused");
  claim("keeper's first token is refused at /mcp", refusedThere.hello.response.status === 401);

  const list = await credential(alder, "one", true);
  const mcp = new Mcp(alder, list.token);
  const opened = await mcp.open("fake-mcp-session");
  record("mcp-initialize", exchange(opened.hello));
  record("mcp-initialized", exchange(opened.ready));
  claim("/mcp answers a session id", opened.hello.response.headers["mcp-session-id"] !== undefined);
  const beside = await rpc(alder, list.token, "peerLinks.names", {}).then(
    () => true,
    () => false,
  );
  claim("the list's token is refused at /ws", !beside);

  const links = await mcp.tool("t3_environment_links", {});
  record("mcp-links", exchange(links.call));
  claim("the links name birch, reachable", links.value?.links?.[0]?.status === "reachable");
  const rows = { environmentId: there, allProjects: true, limit: 100 };
  const live = {
    ...rows,
    includeSubagents: true,
    statuses: ["queued", "preparing", "starting", "running", "waiting"],
  };
  const whole = { ...rows, includeSubagents: false, settled: false };
  const listed = await mcp.tool("t3_thread_list", whole);
  record("mcp-thread-list", exchange(listed.call));
  claim("the list holds every conversation of birch's", listed.value?.threads?.length === 4);
  const goesOn = await mcp.tool("t3_thread_list", live);
  record("mcp-thread-list-live", exchange(goesOn.call));
  const waits = goesOn.value?.threads?.filter((one: Any) => one.waitingForInput).length;
  claim("what goes on holds the three, two of them waiting for the person", waits === 2);
  record(
    "mcp-project-list",
    exchange((await mcp.tool("t3_project_list", { environmentId: there, limit: 100 })).call),
  );

  for (let n = 0; n < 45; n += 1) await launch(`Row ${n}`);
  const cut = await mcp.tool("t3_thread_list", whole);
  // Its rows are as those above: only how the page ends is kept.
  const { threads: shown, ...ends } = cut.value;
  record("mcp-thread-list-cut", { rows: shown.length, bytes: cut.call.bytes, ...ends });
  claim(
    "a long list ends a page before the rows asked for, and says where the next begins",
    cut.value?.threads?.length < 49 && typeof cut.value?.nextCursor === "number",
  );
  claim("a page and its copy as text are less than 100 KB", cut.call.bytes < 100_000);

  const probe = (threadId: string) =>
    rpc(alder, first, "peerLinks.subscribeThread", { environmentId: there, threadId });
  const reason = ({ exit }: Any) => exit.cause?.[0]?.error?.reason;
  const known = await probe("__keeper_workflow_probe__");
  record("ws-linked-thread-not-found", known.frames);
  claim(
    "a machine that answers says a made-up id is no thread",
    reason(known) === "thread_not_found",
  );
  claim("a conversation there streams", (await probe(asks)).exit._tag === "Chunk");

  birch.signal("SIGSTOP");
  const silentLinks = await mcp.tool("t3_environment_links", {});
  record("mcp-links-unreachable", exchange(silentLinks.call));
  claim(
    "a machine that stands still is unreachable",
    silentLinks.value?.links?.[0]?.status === "unreachable",
  );
  const silentList = await mcp.tool("t3_thread_list", whole);
  record("mcp-thread-list-refused", exchange(silentList.call));
  claim("its list is refused in words", silentList.refused);
  const silent = await probe("__keeper_workflow_probe__");
  record("ws-linked-thread-unreachable", silent.frames);
  claim("the socket says unreachable", reason(silent) === "unreachable");
  birch.signal("SIGCONT");
  await sleep(500);

  const link = (birch.cli("auth", "session", "list", "--json").json as Any[]).find((one) =>
    JSON.stringify(one).includes("alder"),
  );
  birch.cli("auth", "session", "revoke", link.sessionId);
  const taken = await mcp.tool("t3_thread_list", whole);
  claim("a link taken back there refuses the list", taken.refused);
  const stays = await mcp.tool("t3_environment_links", {});
  claim("and is reachable all the same", stays.value?.links?.[0]?.status === "reachable");
  const rejected = await probe("__keeper_workflow_probe__");
  record("ws-linked-thread-rejected", rejected.frames);
  claim("the socket says rejected", reason(rejected) === "rejected");

  await alder.stop();
  for (const file of fs.readdirSync(`${alder.base}/userdata`)) {
    if (!/\.(sqlite|db)$/.test(file)) continue;
    const db = new Database(`${alder.base}/userdata/${file}`);
    const has = "SELECT 1 FROM sqlite_master WHERE name='peer_environment_links'";
    if (db.query(has).get())
      db.run("UPDATE peer_environment_links SET expires_at='2020-01-01T00:00:00.000Z'");
    db.close();
  }
  await alder.start();
  const lost = await mcp.tool("t3_environment_links", {});
  record("mcp-404-session-gone", exchange(lost.call));
  claim("after a restart a session of /mcp is 404", lost.call.response.status === 404);
  await mcp.open("fake-mcp-session");
  const over = await mcp.tool("t3_environment_links", {});
  record("mcp-links-expired", exchange(over.call));
  claim("a link that ran out is expired", over.value?.links?.[0]?.status === "expired");
  const expired = await probe("__keeper_workflow_probe__");
  record("ws-linked-thread-expired", expired.frames);
  claim("the socket says expired", reason(expired) === "expired");

  alder.cli("auth", "session", "revoke", list.session);
  const ended = await mcp.tool("t3_environment_links", {});
  record("mcp-401-revoked", exchange(ended.call));
  claim(
    "the list's session is ended by T3's command, and is 401 then",
    ended.call.response.status === 401,
  );
}

let failed = false;
try {
  await run();
} catch (error) {
  failed = true;
  // Another error's own text may quote what a server said.
  const { name, stack = "" } = error as Error;
  const frames = stack.split("\n").filter((line) => /^\s*at /.test(line));
  console.error([name, ...frames].join("\n"));
} finally {
  await Promise.all([alder.stop(), birch.stop()]);
}
record("claims-linked", claims);
const held = claims.filter((one) => one.held).length;
console.log(`${held}/${claims.length} claims held, ${ordinal} fixtures`);
process.exit(failed || held < claims.length ? 1 : 0);
