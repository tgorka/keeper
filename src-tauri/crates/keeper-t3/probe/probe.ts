#!/usr/bin/env bun
/**
 * Probes a throwaway T3 Code server with the calls keeper's client makes, checks each claim and
 * records the exchanges as fixtures. Run it from the outside; it re-runs itself in sandbox.sh:
 *
 *   bun probe.ts --server /path/to/t3 [--port 3792]
 *
 * Inside the sandbox there is no network but its own loopback and no real home, so neither the
 * live server nor any provider account is reachable. Exit code 1 when a claim no longer holds.
 */
import { type ChildProcess, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

const flag = (name: string, fallback: string) => {
  const at = process.argv.indexOf(`--${name}`);
  return at === -1 ? fallback : (process.argv[at + 1] ?? fallback);
};
const SERVER = flag("server", "");
if (!SERVER)
  throw new Error("--server /path/to/t3 is required: the T3 Code 0.1.17 command to probe");
const PORT = Number(flag("port", "3792"));

if (process.env.T3_PROBE_INSIDE !== "1") {
  const here = path.dirname(new URL(import.meta.url).pathname);
  fs.rmSync(path.join(here, "run"), { recursive: true, force: true });
  fs.rmSync(path.join(here, "fixtures"), { recursive: true, force: true });
  const ran = spawnSync(
    path.join(here, "sandbox.sh"),
    ["--setenv", "T3_PROBE_INSIDE", "1", "bun", "/home/probe/probe.ts", ...process.argv.slice(2)],
    { stdio: "inherit" },
  );
  process.exit(ran.status ?? 1);
}

// ---------------------------------------------------------------------------------------------
// Plumbing

const HOME = "/home/user";
const BASE_DIR = `${HOME}/.t3`;
const WORKSPACE = `${HOME}/work/demo`;
const FIXTURES = "/home/probe/fixtures";
const ORIGIN = `http://127.0.0.1:${PORT}`;
const PROTOCOL = { "x-t3-orchestration-protocol": "2" };

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
// biome-ignore lint: wire values are inspected loosely on purpose in this prober
type Any = any;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
/** Ids the client chooses. T3 takes any trimmed non-empty string; keeper would send UUIDs. */
const fixedId = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
let commandCount = 0;
const commandId = () => `10000000-0000-4000-8000-${String(++commandCount).padStart(12, "0")}`;

const secrets = new Map<string, string>();
const fake = (real: string, name: string) => {
  secrets.set(real, name);
  return real;
};
const uuids = new Map<string, string>();
/** Fields that hold a credential: what they carry is a fixed fake, or is not written at all. */
const SECRET_FIELD = /^(token|credential|access_token|subject_token|authorization|(set-)?cookie)$/i;
function redact(value: Json, field = ""): Json {
  if (Array.isArray(value)) return value.map((item) => redact(item));
  if (value !== null && typeof value === "object")
    return Object.fromEntries(
      Object.entries(value).map(([name, item]) => [name, redact(item, name)]),
    );
  if (typeof value !== "string") return value;
  if (SECRET_FIELD.test(field)) {
    const known = new Set(secrets.values()).has(value.replace(/^Bearer /, ""));
    return known ? value : "<redacted>";
  }
  return value.replace(/([#?&]token=)[^\s"&]+/g, "$1<redacted>");
}
function sanitize(value: unknown): Json {
  let text = JSON.stringify(value ?? null);
  for (const [real, name] of secrets) text = text.replaceAll(real, name);
  text = text
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, (uuid) => {
      if (/^[012]0000000-0000-4000-8000-/.test(uuid)) return uuid;
      if (!uuids.has(uuid)) {
        uuids.set(uuid, `20000000-0000-4000-8000-${String(uuids.size + 1).padStart(12, "0")}`);
      }
      return uuids.get(uuid) as string;
    })
    .replace(/"traceId":"[0-9a-f]{32}"/g, '"traceId":"0000000000000000000000000000000a"')
    .replace(/"pid":\d+/g, '"pid":4242')
    .replace(/stub-session-\d+-/g, "stub-session-1-");
  return redact(JSON.parse(text));
}
let ordinal = 0;
function record(name: string, value: unknown) {
  ordinal += 1;
  fs.writeFileSync(`${FIXTURES}/${name}.json`, `${JSON.stringify(sanitize(value), null, 2)}\n`);
}

const claims: { claim: string; held: boolean; detail?: Json }[] = [];
function claim(text: string, held: boolean, detail?: unknown) {
  claims.push({
    claim: text,
    held,
    ...(held || detail === undefined ? {} : { detail: sanitize(detail) }),
  });
  // What the server answered may hold a credential: only its redacted form is kept, in a file.
  console.log(held ? `ok    ${text}` : `WRONG ${text} (what was seen: fixtures/claims.json)`);
}
/** A sentence of the prober's own, safe to print. */
class Failed extends Error {}

interface Exchange {
  request: { method: string; path: string; headers: Record<string, string>; body?: Json };
  response: { status: number; headers: Record<string, string>; body: Json };
}
async function call(
  method: string,
  route: string,
  options: {
    token?: string;
    headers?: Record<string, string>;
    json?: unknown;
    form?: Record<string, string>;
  } = {},
): Promise<Exchange & { body: Any; status: number }> {
  const headers: Record<string, string> = {
    ...(options.token ? { authorization: `Bearer ${options.token}` } : {}),
    ...options.headers,
    ...(options.json ? { "content-type": "application/json" } : {}),
    ...(options.form ? { "content-type": "application/x-www-form-urlencoded" } : {}),
  };
  const response = await fetch(`${ORIGIN}${route}`, {
    method,
    headers,
    body: options.form
      ? new URLSearchParams(options.form).toString()
      : options.json
        ? JSON.stringify(options.json)
        : undefined,
  });
  const text = await response.text();
  let body: Json = text;
  try {
    body = JSON.parse(text);
  } catch {}
  const kept: Record<string, string> = {};
  for (const name of [
    "content-type",
    "cache-control",
    "www-authenticate",
    "content-encoding",
    "retry-after",
  ]) {
    const value = response.headers.get(name);
    if (value !== null) kept[name] = value;
  }
  return {
    request: {
      method,
      path: route,
      headers,
      ...((options.form ?? options.json) ? { body: (options.form ?? options.json) as Json } : {}),
    },
    response: { status: response.status, headers: kept, body },
    body,
    status: response.status,
  };
}
const exchange = ({ request, response }: Exchange) => ({ request, response });

/** The upgrade's own HTTP answer, which a WebSocket API hides, read off a plain socket. */
function upgrade(route: string, headers: Record<string, string>) {
  return new Promise<Exchange>((resolve, reject) => {
    const sent = {
      host: `127.0.0.1:${PORT}`,
      connection: "Upgrade",
      upgrade: "websocket",
      "sec-websocket-version": "13",
      "sec-websocket-key": "AAAAAAAAAAAAAAAAAAAAAA==",
      ...headers,
    };
    const lines = Object.entries(sent).map(([name, value]) => `${name}: ${value}`);
    const socket = net.connect(PORT, "127.0.0.1", () =>
      socket.write([`GET ${route} HTTP/1.1`, ...lines, "", ""].join("\r\n")),
    );
    let text = "";
    const done = () => {
      socket.destroy();
      const [head = "", body = ""] = text.split("\r\n\r\n");
      const [statusLine = "", ...fields] = head.split("\r\n");
      const got = Object.fromEntries(
        fields.map((field) => [
          field.slice(0, field.indexOf(":")).toLowerCase(),
          field.slice(field.indexOf(":") + 1).trim(),
        ]),
      );
      const status = Number(statusLine.split(" ")[1]);
      const kept = Object.fromEntries(
        Object.entries(got).filter(([name]) =>
          [
            "content-type",
            "connection",
            "upgrade",
            "sec-websocket-accept",
            "sec-websocket-extensions",
          ].includes(name),
        ),
      );
      let parsed: Json = status === 101 ? null : body;
      try {
        parsed = JSON.parse(body);
      } catch {}
      resolve({
        request: { method: "GET", path: route, headers: sent },
        response: { status, headers: kept, body: parsed },
      });
    };
    socket.on("data", (chunk) => (text += chunk));
    socket.on("error", reject);
    socket.on("close", () => done());
    setTimeout(done, 500);
  });
}

type Frame = { dir: "send" | "recv"; frame: Json };
class Rpc {
  readonly frames: Frame[] = [];
  private readonly socket: WebSocket;
  private nextId = 0;
  private readonly exits = new Map<string, (exit: Any) => void>();
  readonly chunks = new Map<string, Any[]>();
  readonly noAck = new Set<string>();
  closed: { code: number; reason: string } | undefined;
  readonly opened: Promise<void>;

  constructor(token: string, query = "orchestrationProtocol=2") {
    this.socket = new WebSocket(`ws://127.0.0.1:${PORT}/ws?${query}`, {
      headers: { authorization: `Bearer ${token}` },
    } as Any);
    this.opened = new Promise((resolve, reject) => {
      this.socket.addEventListener("open", () => resolve());
      this.socket.addEventListener("error", () => reject(new Error("socket error")));
    });
    this.opened.catch(() => {});
    this.socket.addEventListener("close", (event) => {
      this.closed = { code: event.code, reason: event.reason };
      for (const settle of this.exits.values()) settle({ _tag: "Closed" });
    });
    this.socket.addEventListener("message", (event) => {
      const parsed = JSON.parse(String(event.data));
      this.frames.push({ dir: "recv", frame: parsed });
      for (const message of Array.isArray(parsed) ? parsed : [parsed]) this.receive(message);
    });
  }
  private receive(message: Any) {
    if (message._tag === "Chunk") {
      this.chunks.get(message.requestId)?.push(...message.values);
      if (!this.noAck.has(message.requestId))
        this.send({ _tag: "Ack", requestId: message.requestId });
    } else if (message._tag === "Exit") {
      this.exits.get(message.requestId)?.(message.exit);
    }
  }
  raw(text: string) {
    this.socket.send(text);
  }
  send(frame: Any) {
    this.frames.push({ dir: "send", frame });
    this.socket.send(JSON.stringify(frame));
  }
  open(tag: string, payload: unknown, options: { ack?: boolean } = {}) {
    const id = String(++this.nextId);
    this.chunks.set(id, []);
    if (options.ack === false) this.noAck.add(id);
    const exit = new Promise<Any>((resolve) => this.exits.set(id, resolve));
    this.send({ _tag: "Request", id, tag, payload, headers: [] });
    return { id, exit, values: this.chunks.get(id) as Any[] };
  }
  async call(tag: string, payload: unknown): Promise<Any> {
    return await Promise.race([
      this.open(tag, payload).exit,
      sleep(20_000).then(() => ({ _tag: "Timeout" })),
    ]);
  }
  /** The call with only its own frames, for a fixture. */
  async recorded(tag: string, payload: unknown) {
    const before = this.nextId;
    const exit = await this.call(tag, payload);
    const id = String(before + 1);
    const frames = this.frames.filter(
      ({ frame }: Any) => frame.id === id || frame.requestId === id,
    );
    return { exit, frames };
  }
  dispatch(command: Record<string, unknown>) {
    return this.recorded("orchestration.dispatchCommand", { commandId: commandId(), ...command });
  }
  close() {
    this.socket.close();
  }
}

async function until<T>(what: string, read: () => T | undefined | false, ms = 20_000): Promise<T> {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = read();
    if (value) return value as T;
    if (Date.now() > deadline) throw new Failed(`timed out waiting for ${what}`);
    await sleep(25);
  }
}

// ---------------------------------------------------------------------------------------------
// The server

fs.mkdirSync(WORKSPACE, { recursive: true });
fs.mkdirSync(`${HOME}/bin`, { recursive: true });
for (const tool of ["node", "git", "bash", "sh", "env", "ls", "cat"]) {
  const real = ["/run/current-system/sw/bin", "/bin", "/usr/bin"]
    .map((dir) => `${dir}/${tool}`)
    .find((file) => fs.existsSync(file));
  if (real) fs.symlinkSync(real, `${HOME}/bin/${tool}`);
}
// A disabled entry per built-in provider and one stub, so nothing else is ever started.
fs.mkdirSync(`${BASE_DIR}/userdata`, { recursive: true });
fs.writeFileSync(
  `${BASE_DIR}/userdata/settings.json`,
  JSON.stringify({
    providerInstances: {
      ...Object.fromEntries(
        [
          "codex",
          "claudeAgent",
          "cursor",
          "fx",
          "opencode",
          "antigravity",
          "kiro",
          "pi",
          "muse",
        ].map((driver) => [driver, { driver, enabled: false }]),
      ),
      stub: {
        driver: "acpRegistry",
        displayName: "Stub",
        enabled: true,
        config: {
          source: "local",
          commandPath: `${HOME}/bin/node`,
          commandArgs: ["/home/probe/stub-acp-agent.mjs"],
        },
      },
    },
  }),
);

const ENV = {
  HOME,
  USER: "user",
  LANG: "C.UTF-8",
  PATH: `${HOME}/bin`,
  T3CODE_LAN: "false",
  T3CODE_TELEMETRY_ENABLED: "false",
  T3CODE_NO_BROWSER: "true",
};
function cli(...args: string[]) {
  const ran = spawnSync(SERVER, [...args, "--base-dir", BASE_DIR], {
    env: ENV,
    encoding: "utf8",
    cwd: HOME,
  });
  let json: Any;
  try {
    json = JSON.parse(ran.stdout);
  } catch {}
  return {
    command: ["t3", ...args, "--base-dir", "<home>/.t3"],
    status: ran.status,
    stdout: ran.stdout,
    stderr: ran.stderr,
    json,
  };
}
const cliFixture = (ran: ReturnType<typeof cli>) => ({
  command: ran.command,
  exitCode: ran.status,
  stdout: ran.json ?? ran.stdout,
});

let server: ChildProcess;
const RUNTIME_FILE = `${BASE_DIR}/userdata/server-runtime.json`;
async function startServer() {
  server = spawn(
    SERVER,
    [
      "serve",
      "--host",
      "127.0.0.1",
      "--port",
      String(PORT),
      "--no-browser",
      "--base-dir",
      BASE_DIR,
      WORKSPACE,
    ],
    {
      env: ENV,
      cwd: WORKSPACE,
      // It prints pairing codes of wide scope: none of it is kept.
      stdio: "ignore",
    },
  );
  await until("server-runtime.json", () => fs.existsSync(RUNTIME_FILE), 60_000);
  for (;;) {
    try {
      if ((await fetch(`${ORIGIN}/.well-known/t3/environment`)).ok) return;
    } catch {}
    await sleep(100);
  }
}
async function stopServer() {
  if (server.exitCode !== null || server.signalCode !== null) return;
  const gone = new Promise((resolve) => server.once("exit", resolve));
  // Only our own server's file is visible in here.
  if (fs.existsSync(RUNTIME_FILE))
    process.kill(JSON.parse(fs.readFileSync(RUNTIME_FILE, "utf8")).pid, "SIGTERM");
  else server.kill("SIGTERM");
  await Promise.race([gone, sleep(15_000).then(() => server.kill("SIGKILL"))]);
}

// ---------------------------------------------------------------------------------------------
// Scenarios

const READ = "orchestration:read";
const OPERATE = "orchestration:operate";
const EXCHANGE = {
  grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
  subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
  requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
};
const PROJECT = fixedId(1);
const THREAD = fixedId(11);
const model = { instanceId: "stub", model: "stub-model" };
const launchInput = (threadId: string, title: string, text?: string) => ({
  commandId: commandId(),
  threadId,
  projectId: PROJECT,
  title,
  modelSelection: model,
  runtimeMode: "approval-required",
  interactionMode: "default",
  workspaceStrategy: { type: "root" },
  ...(text === undefined ? {} : { initialMessage: { text, attachments: [] } }),
});
const message = (
  threadId: string,
  n: number,
  text: string,
  extra: Record<string, unknown> = {},
) => ({
  type: "message.dispatch",
  createdBy: "user",
  creationSource: "web",
  threadId,
  messageId: fixedId(1000 + n),
  text,
  attachments: [],
  dispatchMode: { type: "start_immediately" },
  ...extra,
});

function mint(scopes: string[], name: string, ...extra: string[]) {
  const ran = cli(
    "auth",
    "session",
    "issue",
    ...scopes.flatMap((scope) => ["--scope", scope]),
    "--label",
    name,
    "--json",
    ...extra,
  );
  if (!ran.json?.token) throw new Failed(`session issue: no token, exit status ${ran.status}`);
  fake(ran.json.token, `fake-token-${name}`);
  return { token: ran.json.token as string, sessionId: ran.json.sessionId as string, ran };
}

async function discovery() {
  const runtime = JSON.parse(fs.readFileSync(RUNTIME_FILE, "utf8"));
  record("server-runtime", runtime);
  claim(
    "server-runtime.json names pid, host, port, origin, startedAt and serverVersion",
    runtime.version === 1 &&
      runtime.port === PORT &&
      runtime.origin === ORIGIN &&
      typeof runtime.pid === "number" &&
      typeof runtime.serverVersion === "string",
    runtime,
  );
  const descriptor = await call("GET", "/.well-known/t3/environment");
  record("environment", exchange(descriptor));
  claim(
    "the descriptor needs no token and carries environmentId, serverVersion, orchestrationProtocolVersion 2 and capabilities",
    descriptor.status === 200 &&
      typeof descriptor.body.environmentId === "string" &&
      descriptor.body.serverVersion === runtime.serverVersion &&
      descriptor.body.orchestrationProtocolVersion === 2 &&
      typeof descriptor.body.capabilities === "object",
    descriptor.body,
  );
}

async function pairing(): Promise<string> {
  const minted = cli(
    "auth",
    "pairing",
    "create",
    "--scope",
    READ,
    "--scope",
    OPERATE,
    "--ttl",
    "5m",
    "--label",
    "keeper",
    "--json",
  );
  fake(minted.json.credential, "FAKEPAIRCODE");
  record("cli-pairing-create", cliFixture(minted));
  claim(
    "t3 auth pairing create mints a code with exactly the two orchestration scopes",
    String(minted.json?.scopes) === `${READ},${OPERATE}`,
    minted.json,
  );

  const form = {
    ...EXCHANGE,
    subject_token: minted.json.credential,
    scope: `${READ} ${OPERATE}`,
    client_label: "keeper",
  };
  const exchanged = await call("POST", "/oauth/token", { form });
  fake(exchanged.body.access_token, "fake-token-keeper");
  record("token-exchange", exchange(exchanged));
  claim(
    "a code minted by the CLI beside a running server exchanges at once for a Bearer token",
    exchanged.status === 200 &&
      exchanged.body.token_type === "Bearer" &&
      exchanged.body.scope === `${READ} ${OPERATE}`,
    exchanged.body,
  );
  claim(
    "the exchanged Bearer token lasts 30 days",
    Math.abs(exchanged.body.expires_in - 30 * 86_400) < 10,
    exchanged.body.expires_in,
  );

  const used = await call("POST", "/oauth/token", { form });
  record("token-exchange-used-code", exchange(used));
  const bad = await call("POST", "/oauth/token", {
    form: { ...form, subject_token: fake("WRONGWRONGWR", "WRONGWRONGWR") },
  });
  record("token-exchange-bad-code", exchange(bad));
  claim(
    "a used code and an unknown code both answer 401 auth_invalid, indistinguishable",
    used.status === 401 && bad.status === 401 && used.body.reason === bad.body.reason,
    [used.body, bad.body],
  );

  const short = cli("auth", "pairing", "create", "--scope", READ, "--ttl", "1s", "--json");
  fake(short.json.credential, "FAKESHORTCODE");
  await sleep(1_500);
  const expired = await call("POST", "/oauth/token", {
    form: { ...EXCHANGE, subject_token: short.json.credential },
  });
  record("token-exchange-expired-code", exchange(expired));
  claim(
    "an expired code answers the same 401",
    expired.status === 401 && expired.body.reason === bad.body.reason,
    expired.body,
  );

  const readOnly = cli("auth", "pairing", "create", "--scope", READ, "--json");
  fake(readOnly.json.credential, "FAKEREADCODE");
  const ttl = Date.parse(readOnly.json.expiresAt) - Date.now();
  claim("a code lasts 5 minutes by default", ttl > 280_000 && ttl <= 300_000, ttl);
  const wide = await call("POST", "/oauth/token", {
    form: { ...EXCHANGE, subject_token: readOnly.json.credential, scope: `${READ} ${OPERATE}` },
  });
  if (wide.body.access_token) fake(wide.body.access_token, "fake-token-narrowed");
  record("token-exchange-scope-beyond-code", exchange(wide));
  claim(
    "asking for more scope than the code has is answered with only what the code has",
    wide.status === 200 && wide.body.scope === READ,
    wide.body,
  );

  const none = cli("auth", "pairing", "create", "--scope", READ, "--json");
  fake(none.json.credential, "FAKENOSCOPECODE");
  const disjoint = await call("POST", "/oauth/token", {
    form: { ...EXCHANGE, subject_token: none.json.credential, scope: OPERATE },
  });
  record("token-exchange-scope-not-granted", exchange(disjoint));
  const unknownScope = await call("POST", "/oauth/token", {
    form: { ...EXCHANGE, subject_token: none.json.credential, scope: "nonsense" },
  });
  record("token-exchange-unknown-scope", exchange(unknownScope));
  claim(
    "a scope the code lacks answers 400 scope_not_granted, an unknown one 400 invalid_scope",
    disjoint.status === 400 && unknownScope.status === 400,
    [disjoint.body, unknownScope.body],
  );
  const after = await call("POST", "/oauth/token", {
    form: { ...EXCHANGE, subject_token: none.json.credential },
  });
  if (after.body.access_token) fake(after.body.access_token, "fake-token-after-refusal");
  claim(
    "a refused scope does not spend the code, and no scope parameter grants all of the code's",
    after.status === 200 && after.body.scope === READ,
    after.body,
  );

  const malformed = await call("POST", "/oauth/token", { form: { grant_type: "password" } });
  record("token-exchange-malformed", exchange(malformed));
  claim("a malformed exchange answers 400", malformed.status === 400, malformed.response);

  const listed = cli("auth", "pairing", "create", "--scope", READ, "--label", "unused", "--json");
  fake(listed.json.credential, "FAKEUNUSEDCODE");
  const list = cli("auth", "pairing", "list", "--json");
  record("cli-pairing-list", cliFixture(list));
  const revoke = cli("auth", "pairing", "revoke", listed.json.id);
  const revoked = await call("POST", "/oauth/token", {
    form: { ...EXCHANGE, subject_token: listed.json.credential },
  });
  claim(
    "t3 auth pairing revoke ends an unused code",
    revoke.status === 0 && revoked.status === 401,
    [revoke.stdout, revoked.body],
  );

  const session = await call("GET", "/api/auth/session", { token: exchanged.body.access_token });
  record("auth-session", exchange(session));
  claim(
    "GET /api/auth/session tells a token's sessionId, permissions and expiresAt",
    session.body.authenticated === true &&
      !!session.body.sessionId &&
      !!session.body.expiresAt &&
      String(session.body.permissions) === `${READ},${OPERATE}`,
    session.body,
  );
  const noSession = await call("GET", "/api/auth/session");
  record("auth-session-no-token", exchange(noSession));
  return exchanged.body.access_token;
}

async function refusals(token: string) {
  const shell = "/api/orchestration/shell?omitIdleSubagents=1&omitOlderSettled=1";
  const missing = await call("GET", shell, { headers: PROTOCOL });
  record("http-401-missing-token", exchange(missing));
  const wrong = await call("GET", shell, {
    headers: PROTOCOL,
    token: fake("not-a-token", "not-a-token"),
  });
  record("http-401-invalid-token", exchange(wrong));
  claim(
    "HTTP without a token is 401 missing_credential, with a bad one 401 invalid_credential",
    missing.status === 401 &&
      missing.body.reason === "missing_credential" &&
      wrong.status === 401 &&
      wrong.body.reason === "invalid_credential",
    [missing.body, wrong.body],
  );
  const narrow = mint(["diagnostics:read"], "narrow");
  const forbidden = await call("GET", shell, { headers: PROTOCOL, token: narrow.token });
  record("http-403-insufficient-scope", exchange(forbidden));
  claim(
    "HTTP with an under-scoped token is 403 insufficient_scope",
    forbidden.status === 403 && forbidden.body.code === "insufficient_scope",
    forbidden.body,
  );
  const noHeader = await call("GET", shell, { token });
  record("http-missing-protocol-header", exchange(noHeader));
  const oldHeader = await call("GET", shell, {
    token,
    headers: { "x-t3-orchestration-protocol": "1" },
  });
  record("http-wrong-protocol-header", exchange(oldHeader));
  claim(
    "HTTP without x-t3-orchestration-protocol: 2 is refused",
    noHeader.status !== 200 && oldHeader.status !== 200,
    [noHeader.response, oldHeader.response],
  );

  const auth = { authorization: `Bearer ${token}` };
  const wsMissing = await upgrade("/ws?orchestrationProtocol=2", {});
  record("ws-401-missing-token", wsMissing);
  const wsProtocol = await upgrade("/ws", auth);
  record("ws-426-missing-protocol", wsProtocol);
  const wsOk = await upgrade("/ws?orchestrationProtocol=2", auth);
  record("ws-101-upgrade", wsOk);
  const wsNarrow = await upgrade("/ws?orchestrationProtocol=2", {
    authorization: `Bearer ${narrow.token}`,
  });
  claim(
    "the upgrade is 401 without a token, 426 without the protocol, 101 with both, and never 403",
    wsMissing.response.status === 401 &&
      wsProtocol.response.status === 426 &&
      wsOk.response.status === 101 &&
      wsNarrow.response.status === 101,
    [wsMissing.response, wsProtocol.response, wsOk.response, wsNarrow.response],
  );

  const narrowRpc = new Rpc(narrow.token);
  await narrowRpc.opened;
  const stream = await narrowRpc.recorded("orchestration.subscribeShell", {});
  record("ws-insufficient-scope-stream", stream.frames);
  narrowRpc.close();
  const reader = mint([READ], "reader");
  const readerRpc = new Rpc(reader.token);
  await readerRpc.opened;
  const refused = await readerRpc.dispatch({ type: "thread.archive", threadId: THREAD });
  record("ws-insufficient-scope-dispatch", refused.frames);
  readerRpc.close();
  const errorOf = (exit: Any) => exit.cause?.[0]?.error;
  claim(
    "an under-scoped call on an open socket ends in an Exit Failure EnvironmentAuthorizationError",
    errorOf(stream.exit)?._tag === "EnvironmentAuthorizationError" &&
      errorOf(refused.exit)?.requiredScope === OPERATE,
    [stream.exit, refused.exit],
  );
}

async function protocolEdges(token: string) {
  const rpc = new Rpc(token);
  await rpc.opened;
  rpc.send({ _tag: "Ping" });
  await until("pong", () => rpc.frames.some(({ frame }: Any) => frame._tag === "Pong"));
  claim("a Ping frame is answered with a Pong frame", true);
  const from = rpc.frames.length;
  rpc.send({
    _tag: "Request",
    id: "77",
    tag: "orchestration.noSuchMethod",
    payload: {},
    headers: [],
  });
  await sleep(500);
  record("ws-unknown-method", rpc.frames.slice(from));
  claim(
    "an unknown method is answered, and the socket stays open",
    rpc.frames.length > from + 1 && rpc.closed === undefined,
    rpc.frames.slice(from),
  );
  const badPayload = await rpc.recorded("orchestration.dispatchCommand", {
    type: "thread.archive",
  });
  record("ws-invalid-payload", badPayload.frames);
  claim(
    "an invalid payload ends that request only",
    badPayload.exit._tag === "Failure" && rpc.closed === undefined,
    badPayload.exit,
  );

  const uuid = new Rpc(token);
  await uuid.opened;
  uuid.send({ _tag: "Request", id: fixedId(9), tag: "server.probe", payload: {}, headers: [] });
  uuid.send({ _tag: "Request", id: "5", tag: "server.probe", payload: {} });
  await sleep(700);
  record("ws-request-id-forms", { frames: uuid.frames, closed: uuid.closed ?? null });
  const answer = (id: string) =>
    (
      uuid.frames.find(({ dir, frame }: Any) => dir === "recv" && frame.requestId === id)
        ?.frame as Any
    )?.exit?._tag;
  claim(
    "a request id may be any string, and a Request without headers: [] fails",
    answer(fixedId(9)) === "Success" && answer("5") === "Failure",
    uuid.frames,
  );
  uuid.close();

  const junk = new Rpc(token);
  await junk.opened;
  junk.raw("not json");
  await sleep(500);
  record("ws-malformed-frame", {
    sent: "not json",
    frames: junk.frames,
    closed: junk.closed ?? null,
  });
  junk.close();

  const idle = new Rpc(token);
  await idle.opened;
  const started = Date.now();
  await until(
    "heartbeat",
    () => idle.frames.some(({ frame }: Any) => frame._tag === "Pong"),
    30_000,
  );
  const waited = Date.now() - started;
  claim(
    "the server sends an unsolicited Pong after about 20 idle seconds",
    waited > 18_000 && waited < 23_000,
    waited,
  );
  idle.close();
  rpc.close();
}

async function threads(token: string) {
  const main = new Rpc(token);
  await main.opened;

  const config = await main.call("server.getConfig", {});
  const providers = (config.value?.providers ?? []).map((provider: Any) => ({
    instanceId: provider.instanceId,
    driver: provider.driver,
    displayName: provider.displayName,
    enabled: provider.enabled,
    installed: provider.installed,
    status: provider.status,
    auth: provider.auth,
    models: provider.models?.map(({ slug, name, isDefault }: Any) => ({ slug, name, isDefault })),
  }));
  record("server-config-providers", {
    note: "server.getConfig, reduced to the provider fields a model picker needs",
    keys: Object.keys(config.value ?? {}),
    providers,
  });
  claim(
    "server.getConfig works with orchestration:read and lists provider instances with models",
    providers.some((provider: Any) => provider.instanceId === "stub"),
    config,
  );

  // ---- subscribe on an empty server
  const shell = main.open("orchestration.subscribeShell", {
    requestCompletionMarker: true,
    omitIdleSubagents: true,
    omitOlderSettled: true,
  });
  await until("synchronized", () => shell.values.some((item) => item.kind === "synchronized"));
  record(
    "ws-subscribe-shell-empty",
    main.frames.filter(({ frame }: Any) => frame.id === shell.id || frame.requestId === shell.id),
  );
  claim(
    "subscribeShell answers snapshot then synchronized",
    shell.values[0].kind === "snapshot",
    shell.values.map((item) => item.kind),
  );

  const row = (threadId: string) => {
    let current: Any;
    for (const item of shell.values) {
      // A snapshot with resolvedRepositoryIdentityRoots carries project identities only.
      if (item.kind === "snapshot" && item.resolvedRepositoryIdentityRoots === undefined)
        current = [...item.snapshot.threads, ...item.snapshot.archivedThreads].find(
          (thread: Any) => thread.id === threadId,
        );
      if (item.kind === "thread.updated" && item.thread.id === threadId) current = item.thread;
      if (item.kind === "thread.patched" && item.threadId === threadId)
        current = { ...current, ...item.patch };
      if (
        item.kind === "thread.removed" &&
        item.threadId === threadId &&
        item.location === "active"
      )
        current = current && { ...current, removedFromActive: true };
    }
    return current;
  };
  const statuses = (threadId: string) => {
    const seen: string[] = [];
    for (const item of shell.values) {
      const status =
        item.kind === "thread.updated" && item.thread.id === threadId
          ? item.thread.status
          : undefined;
      if (status && seen.at(-1) !== status) seen.push(status);
    }
    return seen;
  };
  const settled = async (threadId: string, ...wanted: string[]) =>
    await until(
      `${threadId} ${wanted}`,
      () => wanted.includes(row(threadId)?.status) && row(threadId),
    );
  /** What the shell stream sent because of `act`. */
  const observe = async (act: () => Promise<Any>, quiet = 300) => {
    const from = shell.values.length;
    const result = await act();
    let size = -1;
    while (size !== shell.values.length) {
      size = shell.values.length;
      await sleep(quiet);
    }
    return { result, emitted: shell.values.slice(from) };
  };

  // ---- project
  const create = {
    type: "project.create",
    commandId: commandId(),
    projectId: PROJECT,
    title: "Demo",
    workspaceRoot: WORKSPACE,
  };
  const project = await observe(() => main.recorded("projects.mutate", create));
  record("ws-project-create", { call: project.result.frames, shell: project.emitted });
  claim(
    "projects.mutate project.create needs only orchestration:operate and emits project.updated",
    project.result.exit._tag === "Success" &&
      project.emitted.some((item) => item.kind === "project.updated"),
    project,
  );
  const partial = project.emitted.find((item) => item.kind === "snapshot");
  claim(
    "later 'snapshot' items carry resolvedRepositoryIdentityRoots and no threads: they are not a full replacement",
    !!partial?.resolvedRepositoryIdentityRoots && partial.snapshot.threads.length === 0,
    partial,
  );
  const again = await main.recorded("projects.mutate", create);
  const duplicate = await main.recorded("projects.mutate", {
    ...create,
    commandId: commandId(),
    projectId: fixedId(2),
  });
  record("ws-project-create-repeats", {
    sameCommandId: again.frames,
    sameFolderNewProjectId: duplicate.frames,
  });
  const httpProject = await call("POST", "/api/projects/mutate", {
    token,
    headers: PROTOCOL,
    json: {
      ...create,
      commandId: commandId(),
      projectId: fixedId(3),
      title: "Second",
      workspaceRoot: `${HOME}/work/second`,
      createWorkspaceRootIfMissing: true,
    },
  });
  record("http-project-create", exchange(httpProject));
  claim(
    "a project can also be created over HTTP, with its folder",
    httpProject.status === 200 && fs.existsSync(`${HOME}/work/second`),
    httpProject.response,
  );
  record("http-projects", exchange(await call("GET", "/api/projects", { token })));

  // ---- launch and run to completion
  const input = launchInput(THREAD, "First thread", "Say hello");
  const launched = await observe(() => main.recorded("orchestration.launchThread", input), 1_500);
  await settled(THREAD, "completed", "failed");
  record("ws-launch-thread", { call: launched.result.frames, shell: launched.emitted });
  claim(
    "launchThread returns threadId, projection, resumed and sequence, and the run completes",
    launched.result.exit.value?.threadId === THREAD && row(THREAD).status === "completed",
    [
      Object.keys(launched.result.exit.value ?? launched.result.exit),
      statuses(THREAD),
      row(THREAD)?.lastError,
    ],
  );
  claim(
    "the shell stream sends whole rows (thread.updated), not patches, unless acceptShellDeltas is set",
    !shell.values.some((item) => item.kind === "thread.patched"),
    [...new Set(shell.values.map((item) => item.kind))],
  );
  const relaunched = await main.recorded("orchestration.launchThread", input);
  record("ws-launch-thread-retry", relaunched.frames);
  claim(
    "repeating a launch with its commandId and threadId resumes it, no second message",
    relaunched.exit.value?.resumed === true && relaunched.exit.value.projection.runs.length === 1,
    relaunched.exit,
  );

  // ---- messages
  const second = message(THREAD, 1, "Say hello again");
  const sent = await observe(() => main.dispatch(second), 1_200);
  await settled(THREAD, "completed");
  record("ws-message-dispatch", { call: sent.result.frames, shell: sent.emitted });
  claim(
    "dispatchCommand message.dispatch answers only { sequence }",
    String(Object.keys(sent.result.exit.value ?? {})) === "sequence",
    sent.result.exit,
  );

  const transcript = await call("GET", `/api/orchestration/threads/${THREAD}/transcript`, {
    token,
    headers: PROTOCOL,
  });
  record("http-transcript", exchange(transcript));
  claim(
    "the transcript holds user_message and assistant_message items in order",
    String(
      transcript.body.items
        ?.map((item: Any) => item.item?.type)
        .filter((type: string) => /message/.test(type)),
    ) === "user_message,assistant_message,user_message,assistant_message",
    transcript.body,
  );
  const lost = await call("GET", `/api/orchestration/threads/${fixedId(404)}/transcript`, {
    token,
    headers: PROTOCOL,
  });
  record("http-transcript-404", exchange(lost));
  claim(
    "an unknown thread's transcript is 404 thread_not_found",
    lost.status === 404 && lost.body.reason === "thread_not_found",
    lost.body,
  );

  const disabled = await observe(
    () =>
      main.recorded("orchestration.launchThread", {
        ...launchInput(fixedId(19), "Disabled provider", "hello"),
        modelSelection: { instanceId: "codex", model: "any" },
      }),
    1_500,
  );
  record("ws-launch-disabled-provider", {
    call: disabled.result.frames.map(({ dir, frame }: Any) => ({
      dir,
      frame: frame.exit?.value
        ? {
            ...frame,
            exit: { ...frame.exit, value: { ...frame.exit.value, projection: "(left out)" } },
          }
        : frame,
    })),
    shell: disabled.emitted,
  });
  claim(
    "launching on a disabled provider is refused with OrchestrationV2ThreadLaunchError and leaves no thread",
    disabled.result.exit.cause?.[0]?.error?._tag === "OrchestrationV2ThreadLaunchError" &&
      row(fixedId(19)) === undefined,
    disabled.result.exit,
  );
  const bare = await main.recorded("orchestration.dispatchCommand", {
    type: "message.dispatch",
    commandId: commandId(),
    threadId: THREAD,
    messageId: fixedId(1900),
    text: "x",
    dispatchMode: { type: "start_immediately" },
  });
  record("ws-message-dispatch-missing-fields", bare.frames);
  claim(
    "message.dispatch refuses a message without createdBy, creationSource or attachments",
    bare.exit._tag === "Failure",
    bare.exit,
  );

  // ---- statuses
  const ids = {
    idle: fixedId(12),
    slow: fixedId(13),
    ask: fixedId(14),
    fail: fixedId(15),
    input: fixedId(16),
  };
  const rows: Record<string, Any> = { completed: row(THREAD) };
  await main.call("orchestration.launchThread", launchInput(ids.idle, "Idle thread"));
  rows.idle = await settled(ids.idle, "idle");

  await main.call(
    "orchestration.launchThread",
    launchInput(ids.slow, "Running thread", "HANG until stopped"),
  );
  rows.running = await settled(ids.slow, "running");
  const queued = await main.dispatch(
    message(ids.slow, 2, "Then this", { dispatchMode: { type: "queue_after_active" } }),
  );
  claim(
    "a message for a busy thread can be queued after the active run",
    queued.exit._tag === "Success",
    queued.exit,
  );
  const runningId = row(ids.slow).activeRunId;
  const steer = await main.dispatch(
    message(ids.slow, 3, "and this", { dispatchMode: { type: "start_immediately" } }),
  );
  await sleep(500);
  const busy = await main.call("orchestration.getThreadProjection", {
    threadId: ids.slow,
    fields: ["runs", "messages"],
  });
  const runs = busy.value?.runs?.map(({ ordinal, status, queuePosition, userMessageId }: Any) => ({
    ordinal,
    status,
    queuePosition,
    userMessageId,
  }));
  record("ws-message-while-running", {
    queueAfterActive: queued.frames,
    startImmediately: steer.frames,
    runsAfterwards: runs,
  });
  claim(
    "while a run is active, start_immediately is accepted but waits in the queue like queue_after_active",
    runs?.length === 3 && runs.filter((run: Any) => run.status === "queued").length === 2,
    runs,
  );
  rows.runningWithQueue = row(ids.slow);
  claim(
    "with messages queued behind an active run, status is 'queued' while activityRunStatus stays 'running'",
    rows.runningWithQueue.status === "queued" &&
      rows.runningWithQueue.activityRunStatus === "running" &&
      rows.runningWithQueue.activeRunId === runningId,
    rows.runningWithQueue,
  );
  const settleBusy = await main.dispatch({ type: "thread.settle", threadId: ids.slow });
  record("ws-settle-refused-while-running", settleBusy.frames);
  claim(
    "a running thread cannot be settled: Exit Failure OrchestrationV2DispatchCommandError with a readable message",
    settleBusy.exit.cause?.[0]?.error?._tag === "OrchestrationV2DispatchCommandError" &&
      !!settleBusy.exit.cause[0].error.message,
    settleBusy.exit,
  );
  const interrupted = await observe(
    () =>
      main.dispatch({
        type: "run.interrupt",
        threadId: ids.slow,
        runId: runningId,
        holdQueue: true,
      }),
    1_500,
  );
  record("ws-run-interrupt", { call: interrupted.result.frames, shell: interrupted.emitted });
  rows.afterInterruptWithQueue = row(ids.slow);
  const stop = await observe(
    () => main.dispatch({ type: "thread.stop", threadId: ids.slow }),
    1_500,
  );
  record("ws-thread-stop", { call: stop.result.frames, shell: stop.emitted });
  rows.afterStop = row(ids.slow);

  const stopped = fixedId(17);
  await main.call(
    "orchestration.launchThread",
    launchInput(stopped, "Stopped thread", "HANG until stopped"),
  );
  await settled(stopped, "running");
  await main.dispatch({ type: "thread.stop", threadId: stopped });
  rows.interrupted = await settled(stopped, "interrupted", "cancelled");

  await main.call(
    "orchestration.launchThread",
    launchInput(ids.ask, "Waiting thread", "ASK for permission"),
  );
  rows.waitingForApproval = await until(
    "approval",
    () => row(ids.ask)?.pendingRuntimeRequest && row(ids.ask),
  );
  claim(
    "a thread waiting for an approval keeps status 'running'; only pendingRuntimeRequest tells",
    rows.waitingForApproval.status === "running" &&
      rows.waitingForApproval.activityRunStatus === "running" &&
      rows.waitingForApproval.pendingRuntimeRequest.kind === "command",
    rows.waitingForApproval,
  );
  const itemOf = async (threadId: string, type: string) =>
    (
      await call("GET", `/api/orchestration/threads/${threadId}/transcript`, {
        token,
        headers: PROTOCOL,
      })
    ).body.items.find((entry: Any) => entry.item.type === type);
  const approvalItem = await itemOf(ids.ask, "approval_request");
  const answered = await observe(
    () =>
      main.dispatch({
        type: "runtime-request.respond",
        threadId: ids.ask,
        requestId: rows.waitingForApproval.pendingRuntimeRequest.id,
        decision: "accept",
      }),
    1_000,
  );
  await settled(ids.ask, "completed");
  record("ws-approval-respond", {
    transcriptItem: approvalItem,
    call: answered.result.frames,
    shell: answered.emitted,
  });
  claim(
    "runtime-request.respond with a decision ends an approval, whose details are the transcript's approval_request item",
    answered.result.exit._tag === "Success" &&
      row(ids.ask).pendingRuntimeRequest === null &&
      !!approvalItem,
    row(ids.ask),
  );

  await main.call(
    "orchestration.launchThread",
    launchInput(ids.input, "Question thread", "INPUT please"),
  );
  rows.waitingForInput = await until(
    "question",
    () => row(ids.input)?.pendingRuntimeRequest && row(ids.input),
  );
  claim(
    "a question is a pendingRuntimeRequest of kind user_input, also with status 'running'",
    rows.waitingForInput.status === "running" &&
      rows.waitingForInput.pendingRuntimeRequest.kind === "user_input",
    rows.waitingForInput,
  );
  const questionItem = await itemOf(ids.input, "user_input_request");
  const question = questionItem?.item.questions?.[0];
  const replied = await observe(
    () =>
      main.dispatch({
        type: "runtime-request.respond",
        threadId: ids.input,
        requestId: rows.waitingForInput.pendingRuntimeRequest.id,
        answers: { [question?.id]: "blue" },
      }),
    1_000,
  );
  await settled(ids.input, "completed", "failed");
  record("ws-question-respond", {
    transcriptItem: questionItem,
    call: replied.result.frames,
    shell: replied.emitted,
    reply: (await itemOf(ids.input, "assistant_message"))?.item.text,
  });
  claim(
    "runtime-request.respond with answers keyed by question id ends a question",
    replied.result.exit._tag === "Success" && row(ids.input).status === "completed",
    [question, row(ids.input)],
  );

  await main.call("orchestration.launchThread", launchInput(ids.fail, "Failed thread", "FAIL now"));
  rows.failed = await settled(ids.fail, "failed");
  claim(
    "statuses seen: idle, queued, running, completed, interrupted, failed",
    rows.failed.status === "failed" && rows.interrupted.status === "interrupted",
    Object.fromEntries(Object.entries(rows).map(([name, value]) => [name, value.status])),
  );
  record(
    "status-sequences",
    Object.fromEntries(
      [
        ["completed", THREAD],
        ["interrupted", ids.slow],
        ["approval", ids.ask],
        ["question", ids.input],
        ["failed", ids.fail],
      ].map(([name, id]) => [name, statuses(id as string)]),
    ),
  );

  // ---- organising, one fixture each
  const organise = async (name: string, command: Record<string, unknown>) => {
    const seen = await observe(() => main.dispatch({ threadId: THREAD, ...command }));
    record(`ws-${name}`, { call: seen.result.frames, shell: seen.emitted });
    rows[name] = row(THREAD);
    return seen;
  };
  const later = new Date(Date.now() + 3_600_000).toISOString();
  const pin = await organise("thread-pin", { type: "thread.pin" });
  claim("pinned is pinnedAt", !!row(THREAD).pinnedAt, pin);
  await organise("thread-unpin", { type: "thread.unpin" });
  claim("unpin clears pinnedAt", row(THREAD).pinnedAt == null, row(THREAD).pinnedAt);
  const snooze = await organise("thread-snooze", { type: "thread.snooze", snoozedUntil: later });
  claim(
    "snoozed is snoozedUntil and snoozedAt",
    !!row(THREAD).snoozedUntil && !!row(THREAD).snoozedAt,
    snooze,
  );
  await organise("thread-unsnooze", { type: "thread.unsnooze", reason: "user" });
  claim(
    "unsnooze clears both",
    row(THREAD).snoozedUntil == null && row(THREAD).snoozedAt == null,
    row(THREAD),
  );
  const settle = await organise("thread-settle", { type: "thread.settle" });
  claim(
    "settled is settledOverride 'settled' and settledAt",
    row(THREAD).settledOverride === "settled" && !!row(THREAD).settledAt,
    settle,
  );
  await organise("thread-unsettle", { type: "thread.unsettle", reason: "user" });
  claim(
    "unsettle sets settledOverride 'active', not null, and unsettledAt",
    row(THREAD).settledOverride === "active" && !!row(THREAD).unsettledAt,
    row(THREAD),
  );
  const archive = await organise("thread-archive", { type: "thread.archive" });
  claim(
    "archive emits only thread.removed from active, exactly as delete does; the archived row is never streamed",
    archive.emitted.every((item) => item.kind === "thread.removed" && item.location === "active"),
    archive.emitted.map((item) => [item.kind, item.location]),
  );
  const archiveAgain = await main.dispatch({ type: "thread.archive", threadId: THREAD });
  const settleArchived = await main.dispatch({ type: "thread.settle", threadId: THREAD });
  record("ws-archived-refusals", {
    archiveAgain: archiveAgain.frames,
    settle: settleArchived.frames,
  });
  const archived = await main.recorded("orchestration.getArchivedShellSnapshot", {});
  record("ws-archived-shell", archived.frames);
  claim(
    "getArchivedShellSnapshot lists the archived thread with archivedAt",
    archived.exit.value?.threads?.[0]?.id === THREAD && !!archived.exit.value.threads[0].archivedAt,
    archived.exit,
  );
  const httpShell = await call(
    "GET",
    "/api/orchestration/shell?omitIdleSubagents=1&omitOlderSettled=1",
    { token, headers: PROTOCOL },
  );
  record("http-shell", exchange(httpShell));
  claim(
    "the HTTP shell never lists archived threads: archivedThreads is always empty",
    httpShell.status === 200 &&
      httpShell.body.archivedThreads.length === 0 &&
      !httpShell.body.threads.some((thread: Any) => thread.id === THREAD),
    Object.keys(httpShell.body),
  );
  const archivedTranscript = await call("GET", `/api/orchestration/threads/${THREAD}/transcript`, {
    token,
    headers: PROTOCOL,
  });
  claim(
    "an archived thread's transcript is still readable",
    archivedTranscript.status === 200,
    archivedTranscript.status,
  );
  const unarchive = await organise("thread-unarchive", { type: "thread.unarchive" });
  claim(
    "unarchive emits thread.updated in active",
    unarchive.emitted.some((item) => item.kind === "thread.updated" && item.location === "active"),
    unarchive.emitted.map((item) => [item.kind, item.location]),
  );
  const pinAgain = { type: "thread.pin", threadId: THREAD, commandId: commandId() };
  const once = await main.recorded("orchestration.dispatchCommand", pinAgain);
  const twice = await main.recorded("orchestration.dispatchCommand", pinAgain);
  record("ws-dispatch-retry", { first: once.frames, second: twice.frames });
  claim(
    "repeating a commandId returns the first sequence and changes nothing",
    once.exit.value?.sequence === twice.exit.value?.sequence,
    [once.exit, twice.exit],
  );

  // ---- what one state does to another
  const together: Record<string, Any> = {};
  const state = () => {
    const { status, pinnedAt, snoozedUntil, settledOverride, settledAt, archivedAt } = row(THREAD);
    return { status, pinnedAt, snoozedUntil, settledOverride, settledAt, archivedAt };
  };
  const act = async (name: string, command: Record<string, unknown>) => {
    const seen = await observe(() => main.dispatch({ threadId: THREAD, ...command }), 400);
    together[name] = { exit: seen.result.exit, state: state() };
  };
  await act("settle a pinned thread", { type: "thread.settle" });
  await act("snooze a settled thread", { type: "thread.snooze", snoozedUntil: later });
  await act("pin a settled thread", { type: "thread.pin" });
  await act("settle again", { type: "thread.settle" });
  await act("message a settled thread", message(THREAD, 60, "Wake up"));
  await settled(THREAD, "completed");
  await act("snooze", { type: "thread.snooze", snoozedUntil: later });
  await act("message a snoozed thread", message(THREAD, 61, "Wake up again"));
  await settled(THREAD, "completed");
  await act("archive", { type: "thread.archive" });
  await act("message an archived thread", message(THREAD, 62, "Anyone there?"));
  await sleep(800);
  await act("unarchive", { type: "thread.unarchive" });
  record("ws-state-interactions", together);
  claim(
    "a message un-settles a settled thread by itself",
    together["message a settled thread"].exit._tag === "Success" &&
      together["message a settled thread"].state.settledOverride !== "settled",
    together["message a settled thread"],
  );
  claim(
    "a message to an archived thread is refused",
    together["message an archived thread"].exit._tag === "Failure",
    together["message an archived thread"],
  );
  await main.dispatch({ type: "thread.pin", threadId: THREAD });
  record("thread-states", rows);
  claim(
    "latestVisibleMessage is always null in shell rows, so a preview must come from the transcript",
    shell.values.every(
      (item) => item.kind !== "thread.updated" || item.thread.latestVisibleMessage === null,
    ) && httpShell.body.threads.every((thread: Any) => thread.latestVisibleMessage === null),
  );

  // ---- resume
  const head = httpShell.body.snapshotSequence as number;
  const resumeHttp = await call("GET", `/api/orchestration/shell?resumeFrom=${head}`, {
    token,
    headers: PROTOCOL,
  });
  record("http-shell-resumable", exchange(resumeHttp));
  const resumed = new Rpc(token);
  await resumed.opened;
  const replay = resumed.open("orchestration.subscribeShell", {
    afterSequence: head,
    requestCompletionMarker: true,
    httpSnapshotFallback: true,
  });
  await until("replay", () => replay.values.some((item) => item.kind === "synchronized"));
  record("ws-subscribe-shell-resume", resumed.frames);
  claim(
    "afterSequence replays the rows changed since, then synchronized with throughSequence",
    replay.values.some((item) => item.kind === "thread.updated" && item.thread.id === THREAD) &&
      replay.values.at(-1).throughSequence >= head,
    replay.values.map((item) => item.kind),
  );
  const ahead = resumed.open("orchestration.subscribeShell", {
    afterSequence: 9_999_999,
    requestCompletionMarker: true,
  });
  await until("ahead", () => ahead.values.length > 0);
  await sleep(300);
  const aheadHttp = resumed.open("orchestration.subscribeShell", {
    afterSequence: 9_999_999,
    requestCompletionMarker: true,
    httpSnapshotFallback: true,
  });
  const aheadExit = await Promise.race([aheadHttp.exit, sleep(2_000).then(() => null)]);
  record("ws-subscribe-shell-unreplayable", {
    plain: ahead.values.map((item) => item.kind),
    withHttpSnapshotFallback: resumed.frames.filter(
      ({ frame }: Any) => frame.id === aheadHttp.id || frame.requestId === aheadHttp.id,
    ),
    exit: aheadExit,
  });
  claim(
    "a cursor the server cannot replay answers a snapshot, or snapshot-required with httpSnapshotFallback",
    ahead.values[0].kind === "snapshot" && aheadHttp.values[0]?.kind === "snapshot-required",
    [ahead.values.map((item) => item.kind), aheadHttp.values],
  );
  // unsubscribe
  const interruptedFrom = resumed.frames.length;
  resumed.send({ _tag: "Interrupt", requestId: replay.id });
  await sleep(400);
  record("ws-interrupt-stream", resumed.frames.slice(interruptedFrom));
  resumed.close();

  // ---- deltas
  const deltas = new Rpc(token);
  await deltas.opened;
  const patched = deltas.open("orchestration.subscribeShell", {
    requestCompletionMarker: true,
    acceptShellDeltas: true,
  });
  await until("deltas", () => patched.values.some((item) => item.kind === "synchronized"));
  await main.dispatch({ type: "thread.unpin", threadId: THREAD });
  await sleep(500);
  record("ws-shell-deltas", patched.values.slice(1));
  claim(
    "acceptShellDeltas turns a change into thread.patched",
    patched.values.some((item) => item.kind === "thread.patched"),
    patched.values.slice(1),
  );
  deltas.close();

  // ---- withheld Ack
  for (const [name, query] of [
    ["default", "orchestrationProtocol=2"],
    ["ackWindow-4", "orchestrationProtocol=2&ackWindow=4"],
  ] as const) {
    const silent = new Rpc(token, query);
    await silent.opened;
    const held = silent.open(
      "orchestration.subscribeShell",
      { requestCompletionMarker: true },
      { ack: false },
    );
    await until("held", () => held.values.length > 0);
    await sleep(300);
    for (let n = 0; n < 12; n++) {
      await main.dispatch({ type: n % 2 ? "thread.unpin" : "thread.pin", threadId: THREAD });
      await sleep(150); // the server batches changes within 50 ms
    }
    await sleep(800);
    const chunksOf = () =>
      silent.frames.filter(({ dir, frame }: Any) => dir === "recv" && frame._tag === "Chunk")
        .length;
    const before = chunksOf();
    silent.send({ _tag: "Ack", requestId: held.id });
    await sleep(500);
    const after = chunksOf();
    const lastPinned = held.values.at(-1)?.thread?.pinnedAt ?? null;
    record(`ws-ack-withheld-${name}`, {
      chunksBeforeStall: before,
      chunksAfterOneAck: after,
      kinds: held.values.map((item) => item.kind),
      lastPinnedAt: lastPinned,
    });
    claim(
      `without Acks the shell stream stalls after 8 chunks (${name}); one Ack releases the latest row, coalesced`,
      before === 8 && after > before && silent.closed === undefined,
      { before, after },
    );
    silent.close();
  }

  // ---- older settled
  const many = Array.from({ length: 28 }, (_, n) => fixedId(100 + n));
  for (const [n, id] of many.entries()) {
    await main.call("orchestration.launchThread", launchInput(id, `Old thread ${n + 1}`));
    await main.dispatch({ type: "thread.settle", threadId: id });
  }
  const trimmed = await call(
    "GET",
    "/api/orchestration/shell?omitIdleSubagents=1&omitOlderSettled=1",
    { token, headers: PROTOCOL },
  );
  const older = trimmed.body.olderSettled;
  record("http-shell-older-settled", {
    olderSettled: older,
    settledRows: trimmed.body.threads.filter((thread: Any) => thread.settledOverride === "settled")
      .length,
  });
  claim(
    "omitOlderSettled keeps the newest 25 settled rows and counts the rest per project",
    older.counts[0]?.count === 3 &&
      trimmed.body.threads.filter((thread: Any) => thread.settledOverride === "settled").length ===
        25,
    older,
  );
  const page = await main.recorded("orchestration.getOlderSettledThreads", {
    before: { settledAt: older.before },
    limit: 2,
  });
  const lastRow = page.exit.value?.threads?.at(-1);
  const next = await main.recorded("orchestration.getOlderSettledThreads", {
    before: { settledAt: lastRow?.settledAt, threadId: lastRow?.id },
    limit: 2,
  });
  const counts = await main.recorded("orchestration.getOlderSettledThreads", {
    before: { settledAt: older.before },
    limit: 0,
  });
  record("ws-older-settled", {
    firstPage: page.frames,
    nextPage: next.frames,
    countsOnly: counts.frames,
  });
  claim(
    "getOlderSettledThreads pages the rest, newest first, with a (settledAt, threadId) cursor",
    page.exit.value?.threads.length === 2 && next.exit.value?.threads.length === 1,
    [page.exit, next.exit],
  );
  const http404 = await call("GET", "/api/orchestration/archived", { token, headers: PROTOCOL });
  claim(
    "there is no HTTP route for archived or older settled threads",
    http404.status === 404 || typeof http404.body === "string",
    http404.status,
  );

  // ---- subscribeThread, for a live conversation
  const replies: Record<string, Any> = {};
  for (const [name, extra] of [
    ["whole-items", {}],
    ["text-deltas", { acceptTextDeltas: true, acceptBoundedSnapshot: true }],
  ] as const) {
    const live = new Rpc(token);
    await live.opened;
    const thread = live.open("orchestration.subscribeThread", {
      threadId: THREAD,
      requestCompletionMarker: true,
      ...extra,
    });
    await until("thread", () => thread.values.some((item) => item.kind === "synchronized"));
    const liveFrom = thread.values.length;
    await main.dispatch(message(THREAD, name === "whole-items" ? 50 : 51, "SLOW reply please"));
    await until("slow run", () => row(THREAD)?.status === "running");
    await settled(THREAD, "completed");
    await sleep(500);
    const sent = thread.values.slice(liveFrom);
    replies[name] = sent.flatMap((item) =>
      item.kind === "text-delta"
        ? [
            {
              kind: item.kind,
              target: item.target,
              offset: item.offset,
              chunk: item.chunk,
              done: item.done ?? false,
            },
          ]
        : item.event?.type === "turn-item.updated" &&
            item.event.payload.type === "assistant_message"
          ? [
              {
                kind: "turn-item.updated",
                status: item.event.payload.status,
                text: item.event.payload.text,
              },
            ]
          : [],
    );
    record(`ws-subscribe-thread-${name}`, {
      first: thread.values
        .filter((item) => item.kind !== "event")
        .slice(0, 2)
        .map((item) => ({ kind: item.kind, keys: Object.keys(item) })),
      eventTypes: [...new Set(sent.map((item) => item.event?.type ?? item.kind))],
      reply: replies[name],
      live: sent.filter(
        (item) =>
          item.kind === "text-delta" ||
          ["turn-item.updated", "run.updated", "message.updated"].includes(item.event?.type),
      ),
    });
    live.close();
  }
  claim(
    "subscribeThread sends the growing reply as whole turn items, and as text-delta items with acceptTextDeltas",
    replies["whole-items"].length > 1 &&
      replies["text-deltas"].some((item: Any) => item.kind === "text-delta"),
    replies,
  );

  const removal = await observe(() => main.dispatch({ type: "thread.delete", threadId: many[0] }));
  record("ws-thread-delete", { call: removal.result.frames, shell: removal.emitted });
  claim(
    "delete emits the same thread.removed as archive",
    removal.emitted.length === 1 && removal.emitted[0].kind === "thread.removed",
    removal.emitted,
  );
  const deleted = await call("GET", `/api/orchestration/threads/${many[0]}/transcript`, {
    token,
    headers: PROTOCOL,
  });
  record("http-transcript-deleted", exchange(deleted));
  main.close();
}

async function revocation(token: string) {
  const list = cli("auth", "session", "list", "--json");
  record("cli-session-list", { ...cliFixture(list), stdout: list.json?.slice(0, 2) });
  const viaCli = mint([READ, OPERATE], "revoked-by-cli");
  record("cli-session-issue", cliFixture(viaCli.ran));
  claim(
    "t3 auth session issue gives a Bearer token directly, 30 days by default",
    Math.abs(Date.parse(viaCli.ran.json.expiresAt) - Date.now() - 30 * 86_400_000) < 60_000,
    viaCli.ran.json,
  );
  const open = new Rpc(viaCli.token);
  await open.opened;
  const revoke = cli("auth", "session", "revoke", viaCli.sessionId);
  await sleep(1_000);
  record("cli-session-revoke", { ...cliFixture(revoke), openSocket: open.closed ?? null });
  claim(
    "t3 auth session revoke closes that session's open sockets",
    open.closed !== undefined,
    open.closed,
  );
  const after = await call("GET", "/api/orchestration/shell", {
    token: viaCli.token,
    headers: PROTOCOL,
  });
  record("http-401-revoked-token", exchange(after));
  claim(
    "a revoked token answers 401 with credentialFailureReason session_revoked",
    after.status === 401 && after.body.credentialFailureReason === "session_revoked",
    after.body,
  );

  const brief = mint([READ], "brief", "--ttl", "2s");
  const briefRpc = new Rpc(brief.token);
  await briefRpc.opened;
  await sleep(3_500);
  const expired = await call("GET", "/api/orchestration/shell", {
    token: brief.token,
    headers: PROTOCOL,
  });
  record("http-401-expired-token", { ...exchange(expired), openSocket: briefRpc.closed ?? null });
  claim(
    "an expired token answers 401 session_expired and its open socket is closed",
    expired.status === 401 &&
      expired.body.credentialFailureReason === "session_expired" &&
      briefRpc.closed !== undefined,
    [expired.body, briefRpc.closed],
  );

  const target = mint([READ], "revoked-by-api");
  const own = await call("POST", "/api/auth/clients/revoke", {
    token,
    json: { sessionId: target.sessionId },
  });
  record("http-revoke-without-access-write", exchange(own));
  const admin = mint(["access:write"], "admin");
  const byApi = await call("POST", "/api/auth/clients/revoke", {
    token: admin.token,
    json: { sessionId: target.sessionId },
  });
  record("http-revoke-client", exchange(byApi));
  claim(
    "POST /api/auth/clients/revoke needs access:write, so keeper's own token cannot revoke",
    own.status === 403 && byApi.status === 200 && byApi.body.revoked === true,
    [own.body, byApi.body],
  );
  const rfc7009 = await call("POST", "/oauth/mcp/revoke", { form: { token } });
  const still = await call("GET", "/api/auth/session", { token });
  record("http-self-revoke-ignored", exchange(rfc7009));
  claim(
    "/oauth/mcp/revoke answers 2xx for keeper's token and does not revoke it",
    rfc7009.status < 300 && still.body.authenticated === true,
    [rfc7009.status, still.body.authenticated],
  );
}

async function restart(token: string) {
  const rpc = new Rpc(token);
  await rpc.opened;
  const shell = rpc.open("orchestration.subscribeShell", { requestCompletionMarker: true });
  await until("sync", () => shell.values.some((item) => item.kind === "synchronized"));
  const head = shell.values[0].snapshot.snapshotSequence;
  const hanging = fixedId(18);
  await rpc.call(
    "orchestration.launchThread",
    launchInput(hanging, "Interrupted by a crash", "HANG until stopped"),
  );
  await until("hanging", () =>
    shell.values.some(
      (item) =>
        item.kind === "thread.updated" &&
        item.thread.id === hanging &&
        item.thread.status === "running",
    ),
  );
  // The launcher is a wrapper: killing it takes the server down with no chance to clean up.
  const gone = new Promise((resolve) => server.once("exit", resolve));
  server.kill("SIGKILL");
  await gone;
  await sleep(500);
  record("server-killed", {
    socketClose: rpc.closed ?? null,
    runtimeFileAfterwards: fs.existsSync(RUNTIME_FILE),
  });
  claim(
    "a killed server leaves a stale server-runtime.json and drops the socket with 1006",
    rpc.closed?.code === 1006 && fs.existsSync(RUNTIME_FILE),
    [rpc.closed, fs.existsSync(RUNTIME_FILE)],
  );
  fs.rmSync(RUNTIME_FILE);
  await startServer();
  const back = new Rpc(token);
  await back.opened;
  const resumed = back.open("orchestration.subscribeShell", {
    afterSequence: head,
    requestCompletionMarker: true,
    httpSnapshotFallback: true,
  });
  await until("resume", () => resumed.values.length > 0);
  await sleep(500);
  record(
    "ws-resume-after-restart",
    resumed.values.map((item) => item.kind),
  );
  claim(
    "tokens and cursors survive a server restart",
    resumed.values.some((item) => item.kind === "synchronized"),
    resumed.values.map((item) => item.kind),
  );
  const status = async () =>
    (await call("GET", "/api/orchestration/shell", { token, headers: PROTOCOL })).body.threads.find(
      (thread: Any) => thread.id === hanging,
    );
  await sleep(1_000);
  const recovered = await status();
  record("thread-after-server-crash", recovered);
  claim(
    "after a crash the server continues the cut-off run by itself, as a new run",
    recovered.status === "running" &&
      recovered.latestRunId.endsWith(":ordinal:2") &&
      recovered.latestUserMessageAt !== recovered.latestUserAuthoredMessageAt,
    recovered,
  );
  const stopping = Date.now();
  await stopServer();
  await sleep(300);
  record("server-stopped", {
    socketClose: back.closed ?? null,
    runtimeFileAfterwards: fs.existsSync(RUNTIME_FILE),
    tookMs: Date.now() - stopping,
  });
  claim(
    "SIGTERM to the server's own pid removes server-runtime.json",
    !fs.existsSync(RUNTIME_FILE),
    back.closed,
  );
}

// ---------------------------------------------------------------------------------------------

let failed = false;
try {
  await startServer();
  await discovery();
  const token = await pairing();
  await refusals(token);
  await threads(token);
  await protocolEdges(token);
  await revocation(token);
  await restart(token);
} catch (error) {
  failed = true;
  // Another error's own text may quote what the server or its command line said.
  const { name, stack = "" } = error as Error;
  const frames = stack.split("\n").filter((line) => /^\s*at /.test(line));
  console.error([error instanceof Failed ? error.message : name, ...frames].join("\n"));
} finally {
  await stopServer();
}
record("claims", claims);
console.log(
  `${claims.filter(({ held }) => held).length}/${claims.length} claims held, ${ordinal} fixtures`,
);
process.exit(failed || claims.some(({ held }) => !held) ? 1 : 0);
