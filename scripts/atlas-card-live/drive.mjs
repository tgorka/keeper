#!/usr/bin/env node
// The journey of `scripts/atlas-card-e2e.sh`, inside its sandbox. Each line says what was seen; the
// first thing that is not so ends the run.
import { spawn, spawnSync } from "node:child_process";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { createConnection } from "node:net";
import { isDeepStrictEqual } from "node:util";
import { Browser, SCROLLER } from "./browser.mjs";
import { newTexts, wrongInTurn } from "./told.mjs";

const HOME = "/home/user";
const flag = (name) => process.argv[process.argv.indexOf(`--${name}`) + 1];
const PORT = Number(flag("port"));
const AGENT = flag("agent");
const T3 = flag("server");
const ORIGIN = `http://127.0.0.1:${PORT}`;
const MODEL_PORT = PORT + 1;
const [LOGS, SHOTS, BASE, WORK] = ["logs", "shots", "t3-home", "work/crossing"].map(
  (folder) => `${HOME}/${folder}`,
);

const links = readFileSync("/proc/net/dev", "utf8").trim().split("\n").slice(2);
if (
  process.env.KEEPER_ATLAS_CARD_E2E !== "sandbox" ||
  process.env.HOME !== HOME ||
  readFileSync("/proc/sys/kernel/hostname", "utf8").trim() !== "probe-host" ||
  !links.every((line) => line.trim().startsWith("lo:")) ||
  PORT === 3773 ||
  [".t3", ".claude", ".codex", ".local"].some((own) => existsSync(`${HOME}/${own}`))
) {
  console.error("scripts/atlas-card-e2e.sh runs this, in its sandbox");
  process.exit(2);
}

// ------------------------------------------------------------------ what it says

const say = (line) => {
  console.log(line);
  appendFileSync(`${LOGS}/journey.log`, `${line}\n`);
};
const step = (name) => say(`\n== ${name}`);
const holds = (what, held, seen) => {
  if (held) return say(`  ok  ${what}`);
  throw new Error(`WRONG: ${what}${seen === undefined ? "" : `: ${JSON.stringify(seen)}`}`);
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** What `look` finds, truthy, within `seconds`. */
async function until(what, look, seconds = 60) {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    const found = await Promise.resolve()
      .then(look)
      .catch(() => undefined);
    if (found) return found;
    if (Date.now() > end) throw new Error(`WRONG: ${what}: not within ${seconds} s`);
    await sleep(150);
  }
}
const lines = (file) =>
  existsSync(`${LOGS}/${file}`)
    ? readFileSync(`${LOGS}/${file}`, "utf8").trim().split("\n").filter(Boolean).map(JSON.parse)
    : [];

// ------------------------------------------------------------------ the programs

const running = new Set();
function start(program, args, options = {}) {
  const child = spawn(program, args, { stdio: "ignore", ...options });
  running.add(child);
  child.on("exit", () => running.delete(child));
  return child;
}
const ended = (child) => new Promise((resolve) => child.on("exit", resolve));

const listening = (port) =>
  new Promise((resolve) => {
    const socket = createConnection(port, "127.0.0.1", () => {
      socket.destroy();
      resolve(true);
    });
    socket.on("error", () => resolve(false));
  });

const SURROUNDINGS = {
  ...{ HOME, USER: "user", LANG: "C.UTF-8", PATH: `${HOME}/bin:${process.env.PATH}` },
  ...{ T3CODE_LAN: "false", T3CODE_TELEMETRY_ENABLED: "false", T3CODE_NO_BROWSER: "true" },
};

/** T3's own command line, and what it says as JSON. What it prints may be a code: it is in no message. */
function t3(...args) {
  const ran = spawnSync(T3, [...args, "--base-dir", BASE], {
    ...{ cwd: WORK, env: SURROUNDINGS, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  });
  if (ran.status !== 0) {
    const why = args[0] === "auth" ? "" : ran.stderr.trim();
    throw new Error(`t3 ${args.slice(0, 2).join(" ")}: ${ran.status} ${why}`);
  }
  return args.includes("--json") ? JSON.parse(ran.stdout) : null;
}

let server;
async function serve() {
  // What it prints holds pairing codes.
  server = start(
    T3,
    ["serve", "--host", "127.0.0.1", "--port", `${PORT}`, "--no-browser", "--base-dir", BASE, WORK],
    { cwd: WORK, env: SURROUNDINGS },
  );
  const runtime = `${BASE}/userdata/server-runtime.json`;
  const own = () => JSON.parse(readFileSync(runtime, "utf8")).pid === server.pid;
  await until("T3 answers", async () => own() && (await listening(PORT)), 90);
}

// ------------------------------------------------------------------ what there is

const link = (n, domain = "harbor") =>
  `keeper://d/${domain}/node/01JH${String(n).padStart(22, "0")}`;
const TIDES = { link: link(21), title: "Tide tables for the winter", path: "Harbor › Tides" };
const WATCH = { link: link(31), title: "Who is on watch", path: "Harbor › Crew" };
const WEST = { link: link(41), title: "Approach from the west", path: "Harbor › Charts" };
const BOATS = { link: link(10), title: "Boats", path: "Harbor" };
const HELLO = "We cross to the island tomorrow.";
const CROSSING = "Which of our notes matter for the crossing?";
const PICKED = "Work from the one I picked, please.";
const FLEET = "Which boats do we have?";
const REPORT = "Write me the whole report.";
const AGAIN = "Are you there again?";
const PICKED_AGAIN = "And now from this one.";
const TITLE = "Tomorrow's crossing";

/** What the model's stand-in says: `[message, answer, links it shows first]`. */
const plan = [
  [HELLO, "Good. Ask me what you need for it."],
  [
    CROSSING,
    "These are the notes for the crossing. Pick the one you want me to work from.",
    // The last is a node keeper holds, in a domain this agent may not read.
    [TIDES.link, WEST.link, WATCH.link, link(21, "quayside")],
  ],
  [PICKED, "I will work from the note you picked."],
  [FLEET, "That is the fleet. Two of the boats are laid up for the winter.", [BOATS.link]],
  [REPORT, `${"Look at the wind and the tide again.\n\n".repeat(300)}That is the whole report.`],
  [AGAIN, "I am here again."],
  [PICKED_AGAIN, "Then I will work from that one."],
].map(([when, reply, show]) => ({ when, reply, show }));

mkdirSync(BASE, { mode: 0o700 });
mkdirSync(`${BASE}/userdata`, { mode: 0o700 });
mkdirSync(WORK, { recursive: true });
writeFileSync(`${HOME}/plan.json`, JSON.stringify(plan));

const PROVIDER = { claude: "claudeAgent", codex: "codex" }[AGENT];
const BUILT_IN = ["codex", "claudeAgent", "cursor", "fx", "opencode", "antigravity", "kiro", "pi"];
const SETTINGS = `${BASE}/userdata/settings.json`;
const variables = {
  claude: {
    ANTHROPIC_BASE_URL: `http://127.0.0.1:${MODEL_PORT}`,
    ANTHROPIC_AUTH_TOKEN: "a-stand-in-needs-none",
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  },
  codex: {},
}[AGENT];
const providerInstances = Object.fromEntries(
  [...BUILT_IN, "muse"].map((driver) => [driver, { driver, enabled: false }]),
);
providerInstances[PROVIDER] = {
  driver: PROVIDER,
  enabled: true,
  config: { binaryPath: flag("program"), customModels: ["stand-in"] },
  environment: Object.entries(variables).map(([name, value]) => ({
    name,
    value,
    sensitive: false,
  })),
};
writeFileSync(SETTINGS, JSON.stringify({ providerInstances }));

/** The person adds keeper's server to the agent program, as docs/companion.md says. */
function addKeeper() {
  if (AGENT === "codex") {
    mkdirSync(`${HOME}/.codex`, { mode: 0o700 });
    writeFileSync(
      `${HOME}/.codex/config.toml`,
      `model = "stand-in"\nmodel_provider = "standin"\n[model_providers.standin]\nname = "Stand-in"\nbase_url = "http://127.0.0.1:${MODEL_PORT}/v1"\nwire_api = "responses"\n`,
    );
  }
  const args = {
    claude: ["mcp", "add", "--scope", "user", "keeper", "--", `${HOME}/bin/door.mjs`],
    codex: ["mcp", "add", "keeper", "--", `${HOME}/bin/door.mjs`],
  }[AGENT];
  const added = spawnSync(flag("program"), args, {
    cwd: WORK,
    env: { ...SURROUNDINGS, ...variables },
  });
  if (added.status !== 0) throw new Error(`${AGENT} mcp add: ${added.stderr}`);
}

// ------------------------------------------------------------------ keeper's side

/** The value of `expression` in keeper's own window, through WebKitGTK's inspector. */
function inKeeper(expression) {
  // By the page's title: keeper has another window, hidden, for a quick note.
  const asked = ["127.0.0.1:9229", ">keeper<", expression];
  const ran = spawnSync("python3", [`${HOME}/bin/page.py`, ...asked], { encoding: "utf8" });
  return ran.status === 0 ? JSON.parse(ran.stdout) : undefined;
}
const x11 = (...args) => spawnSync("xdotool", args, { encoding: "utf8" }).stdout.trim();
const desktop = (name) => spawnSync("import", ["-window", "root", `${SHOTS}/${name}.png`]);
const keeperSaid = (text) =>
  readFileSync(`${LOGS}/keeper.log`, "utf8")
    .split("\n")
    .filter((line) => line.includes(text));
/** How often keeper's window came forward, for anybody. */
const forward = () => keeperSaid("main window shown and focused").length;
/** What the agent program called at keeper's MCP server, but for its own upkeep. */
const calledAtTheDoor = () =>
  lines("door.jsonl").flatMap(([way, { method, params }]) =>
    way === ">" && method === "tools/call" ? [params.name] : [],
  );

/** Whether an agent program's session holds keeper's MCP server open. */
const doorsOpen = () =>
  readdirSync("/proc").some((process) => {
    if (!/^\d+$/.test(process)) return false;
    try {
      return readFileSync(`/proc/${process}/cmdline`, "utf8").includes("/bin/door.mjs\0");
    } catch {
      return false;
    }
  });

/** keeper's MCP server as another program's, asked one tool after the other. */
async function doorOfOurOwn(calls) {
  const door = spawn(`${HOME}/bin/keeper-cli`, ["mcp"], { stdio: ["pipe", "pipe", "ignore"] });
  running.add(door);
  const answers = new Map();
  let rest = "";
  door.stdout.on("data", (text) => {
    const parts = `${rest}${text}`.split("\n");
    rest = parts.pop() ?? "";
    for (const line of parts) {
      const { id, result } = JSON.parse(line);
      if (id !== undefined) answers.set(id, result);
    }
  });
  const send = (message) => door.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
  const clientInfo = { name: "atlas-card-e2e", version: "0" };
  const protocolVersion = "2025-11-25";
  send({ id: 0, method: "initialize", params: { protocolVersion, capabilities: {}, clientInfo } });
  await until("the door answers", () => answers.has(0));
  send({ method: "notifications/initialized" });
  const results = [];
  for (const [at, [name, args]] of calls.entries()) {
    send({ id: at + 1, method: "tools/call", params: { name, arguments: args } });
    results.push(await until(`the door answers ${name}`, () => answers.get(at + 1)));
  }
  door.kill();
  running.delete(door);
  return results;
}

// ------------------------------------------------------------------ the journey

let browser;
const said = (text) => browser.page(`document.body.innerText.includes(${JSON.stringify(text)})`);
/** Writes `text` in T3's composer and sends it, and waits for the stand-in's answer. */
async function write(text) {
  const composer = `document.querySelector('[contenteditable="true"]')`;
  await until("the composer is there", () => browser.page(`Boolean(${composer})`));
  await browser.click(composer);
  await browser.type(text);
  await sleep(300);
  await browser.key("Enter", "Enter", 13, "\r");
  const { reply } = plan.find(({ when }) => when === text);
  await until(`the agent answers "${text}"`, () => said(reply.split("\n").at(-1)), 90);
}
/** A card's text without its line about picks. */
const facts = (whole) => whole.replace(/The agent gets .*|Pick a stone.*/, "");
/** The conversation called `title` in T3's list. */
const row = (title) =>
  `[...document.querySelectorAll("a, [role=button], button, li")].filter((one) => one.innerText?.includes(${JSON.stringify(title)}) && one.getBoundingClientRect().x < 250).at(-1)`;
async function goTo(title) {
  await until(`T3 lists "${title}"`, () => browser.page(`Boolean(${row(title)})`));
  // The list still moves when a row is new in it.
  await sleep(1500);
  await browser.click(row(title));
}
const cardText = (card) => browser.card(card, "document.getElementById('card').innerText");
const button = (name) =>
  `[...document.querySelectorAll("button")].find((b) => b.ariaLabel === ${JSON.stringify(name)})`;
const notes = (card) =>
  browser.card(card, `[...document.querySelectorAll(".note")].map((one) => one.textContent)`);
/** The card's own frame asks its host for a tool, as any script in it could. */
const asks = (card, name, args) =>
  browser.card(
    card,
    `new Promise((resolve) => {
      const id = "walled-" + Math.random();
      addEventListener("message", ({ data }) => { if (data?.id === id) resolve(data); });
      setTimeout(() => resolve("silence"), 20000);
      parent.postMessage({ jsonrpc: "2.0", id, method: "tools/call",
        params: { name: ${JSON.stringify(name)}, arguments: ${JSON.stringify(args)} } }, "*");
    })`,
  );
const questions = () => browser.page(`document.querySelectorAll('[role="alertdialog"]').length`);
async function pick(card, { title }) {
  const name = `Pick ${title} for the agent`;
  await browser.clickInCard(card, name);
  await until(`"${title}" is ticked`, () =>
    browser.card(card, `${button(name)}.getAttribute("aria-pressed") === "true"`),
  );
}
async function shoot(name) {
  for (const scheme of ["dark", "light"]) {
    await browser.light(scheme);
    await sleep(900);
    await browser.shoot(`${SHOTS}/cards-${AGENT}-${name}-${scheme}.png`);
  }
}

/** A conversation, begun as a script of the person's would. */
const begin = (title) =>
  t3(
    ...["thread", "start", ".", HELLO, "--title", title],
    ...["--provider", PROVIDER, "--model", "stand-in", "--wait", "--json"],
  );

async function setOut() {
  step("Set out");
  const keepersSide = start(
    `${HOME}/bin/keepers-side`,
    ["--ignored", "--exact", "keeper_with_its_window", "--nocapture"],
    {
      stdio: ["pipe", "pipe", openSync(`${LOGS}/keepers-side.log`, "w")],
      env: { ...process.env, WEBKIT_INSPECTOR_HTTP_SERVER: "127.0.0.1:9229" },
    },
  );
  let told = "";
  keepersSide.stdout.on("data", (text) => {
    told += text;
  });
  await until("keeper is there", () => told.includes("keeper is there"), 90);
  // Its first question on a device with no account.
  const go = `[...document.querySelectorAll("button")].find((b) => b.textContent === "Continue")`;
  await until("keeper's first question", () => inKeeper(`(${go}?.click(), Boolean(${go}))`));
  await sleep(3000);
  start("node", [`${HOME}/bin/model.mjs`, `${MODEL_PORT}`], { env: { ...process.env, HOME } });
  await until("the model's stand-in answers", () => listening(MODEL_PORT));
  addKeeper();
  await serve();
  t3("project", "add", ".", "--title", "Harbor");
  const started = begin(TITLE);
  const environment = readFileSync(`${BASE}/userdata/environment-id`, "utf8").trim();
  const place = `/${environment}/${started.threadId}`;
  holds("keeper, T3 Code, the agent program and the model's stand-in run", true);
  browser = await Browser.start(flag("browser"), PORT + 2, HOME, ORIGIN);
  await browser.light("light");
  await browser.goto(
    `${ORIGIN}/pair#token=${t3("auth", "pairing", "create", "--json").credential}`,
  );
  await until("the person signs in", () =>
    browser.page("!location.pathname.startsWith('/pair') && document.readyState === 'complete'"),
  );
  await browser.goto(`${ORIGIN}${place}`);
  await until("the conversation is there", () => said(HELLO));
  return place;
}

async function drawn() {
  step("Ask, and a card is drawn (E04-REQ-01)");
  await write(CROSSING);
  await until("T3 draws the card", async () => (await cardText(0))?.includes("Read "));
  const text = await cardText(0);
  for (const { title, path } of [TIDES, WEST, WATCH]) {
    holds(`the card says "${title}", ${path}`, text.includes(`${title}\n${path}`), text);
  }
  const order = [TIDES, WEST, WATCH].map(({ title }) => text.indexOf(title));
  holds("in the agent's order", order[0] < order[1] && order[1] < order[2], order);
  holds('a node out of the agent\'s reach is only "Not available"', text.includes("Not available"));
  const records = ["door.jsonl", "model.jsonl"].map((file) =>
    readFileSync(`${LOGS}/${file}`, "utf8"),
  );
  holds("and nothing the closed domain holds left keeper", !records.join().includes("Sealed"));
  const calls = calledAtTheDoor();
  holds("the agent called show_atlas once and nothing else", calls.join() === "show_atlas", calls);
  await shoot("drawn");
  return text;
}

async function offers() {
  step("What the agent program offers its model (the epic's risk)");
  const requests = lines("model.jsonl").map(({ body }) => JSON.stringify(body));
  const tools = ["show_atlas", "call_operation", "open_in_atlas"].filter((name) =>
    requests.some((body) => body.includes(name)),
  );
  say(`  of keeper's: ${tools.join(", ")}`);
  holds("show_atlas is among it", tools.includes("show_atlas"));
  holds("open_in_atlas, the card's own, is not", !tools.includes("open_in_atlas"));
}

async function walled() {
  step("The card's frame asks for more (E04-REQ-10)");
  const before = calledAtTheDoor().length;
  const wire = keeperSaid("wire call").length;
  for (const [name, args] of [
    ["call_operation", { operation: "app.domains" }],
    ["search_operations", { query: "graph" }],
    ["show_atlas", { links: [BOATS.link] }],
    ["delete_everything", {}],
  ]) {
    const answer = await asks(0, name, args);
    holds(`T3 refuses ${name}`, answer.error !== undefined, answer);
  }
  holds("keeper's server received none of them", calledAtTheDoor().length === before);
  holds("and keeper no call", keeperSaid("wire call").length === wire);
  holds("nobody was asked anything", (await questions()) === 0);
}

/** The pick a message told of, until its turn is looked at. */
let picked = null;
/** Sends `text`, whose model must be told of the one pick of `stone`: {@link turnOver} looks. */
async function toldOf(stone, text) {
  picked = { stone, text, earlier: lines("model.jsonl").map(({ body }) => body) };
  await write(text);
}
/**
 * The agent program that could send more is gone, so the turn of the last pick is over: all its
 * requests are looked at, whenever they came.
 */
async function turnOver() {
  await until("the agent program's session is over", () => !doorsOpen());
  const { stone, text, earlier } = picked;
  const turn = lines("model.jsonl")
    .slice(earlier.length)
    .map(({ body }) => body);
  const all = [TIDES, WEST, WATCH, BOATS];
  const stones = { links: all.map(({ link }) => link), titles: all.map(({ title }) => title) };
  const wrong = wrongInTurn(turn, earlier, text, { ...stones, link: stone.link });
  holds(
    `"${text}": of ${turn.length} requests one told the model the link, once, and none a title`,
    wrong === null,
    wrong,
  );
  const [given] = turn.flatMap((body) =>
    newTexts(body, earlier).filter((one) => one.includes("keeper_picked")),
  );
  say(`      ${given.trim().replaceAll("\n", "\n      ")}`);
}

async function told() {
  step("Pick a stone, write a message, and the agent is told (E04-REQ-04)");
  await pick(0, WEST);
  holds(
    "the card says so",
    (await cardText(0)).includes("The agent gets 1 pick with your next message."),
  );
  await shoot("picked");
  await toldOf(WEST, PICKED);
}

/** keeper's window stands on the River, on `there`. */
const stands = (there) => () => {
  const text = inKeeper("document.body.innerText") ?? "";
  return there.every((one) => text.includes(one)) && text;
};

async function opened() {
  step("Open a stone, and keeper's window stands on it (E04-REQ-05)");
  const window = x11("search", "--onlyvisible", "--name", "^keeper$").split("\n")[0];
  x11("windowminimize", "--sync", window);
  await sleep(500);
  const before = forward();
  await browser.clickInCard(0, `Open ${WEST.title} in keeper`);
  await until("the card says it", async () =>
    (await notes(0)).join().includes("Opened in keeper."),
  );
  holds("T3 asked nothing", (await questions()) === 0);
  holds("keeper's window came forward once", forward() === before + 1, forward() - before);
  await until("on the River, at the note's collection", stands(["Charts", WEST.title]));
  const active = x11("getactivewindow");
  holds("in front, though it was minimised", active === window, { active, window });
  await sleep(1500);
  desktop(`cards-${AGENT}-keeper-at-a-note`);
  await shoot("opened");
  // Impatient clicks, faster than a pointer is moved to them.
  const name = JSON.stringify(`Open ${WEST.title} in keeper`);
  const last = await browser.card(
    0,
    `(async () => {
      const open = [...document.querySelectorAll("button")].find((b) => b.ariaLabel === ${name});
      for (let n = 0; n < 6; n += 1) {
        open.click();
        while (open.ariaBusy === "true") await new Promise((resolve) => setTimeout(resolve, 10));
      }
      return document.querySelector(".note").textContent;
    })()`,
  );
  holds("a click too many is told to wait", /try again in a moment/i.test(last), last);
  // Codex passes keeper's own sentence on; with Claude Code T3 answers an error without it.
  say(`      "${last}"`);
  await sleep(4000);
}

async function after(place, text) {
  step("The session ends and T3 starts again (E04-REQ-07)");
  server.kill();
  await ended(server);
  await turnOver();
  await serve();
  await browser.goto(`${ORIGIN}${place}`);
  await until("the card is there again", async () => (await cardText(0))?.includes("Read "));
  holds("it says the same, and when that was read", facts(await cardText(0)) === facts(text));
  const before = calledAtTheDoor().length;
  await browser.clickInCard(0, `Open ${TIDES.title} in keeper`);
  await until("an open says what helps", async () =>
    (await notes(0)).join().includes("Send a message in it, then open the stone again."),
  );
  holds("and reached nothing", calledAtTheDoor().length === before);
  await shoot("session-over");
  await pick(0, TIDES);
  holds("a pick works", true);
  await write(AGAIN);
  await browser.clickInCard(0, `Open ${TIDES.title} in keeper`);
  await until("after a message it opens again", async () =>
    (await notes(0)).join().includes("Opened in keeper."),
  );
  await until("on the River, at Tides", stands(["Tides", "Spring tide, the north quay"]));
  await sleep(1500);
  desktop(`cards-${AGENT}-keeper-at-one-of-two`);
}

async function list() {
  step("A collection alone lists its members (E04-REQ-01)");
  await write(FLEET);
  await until("T3 draws the second card", async () => (await cardText(1))?.includes("Read "));
  const text = await cardText(1);
  holds(
    "its first eight, and four more",
    text.includes("Greta, needs a mast") && text.includes("and 4 more"),
    text,
  );
  await browser.page(`${SCROLLER}.scrollTo(0, 1e6)`);
  await shoot("list");
  await browser.clickInCard(1, "Open Boats in keeper");
  await until("Boats is open in keeper", stands(["Boats", "Ferries"]));
  await sleep(1500);
  desktop(`cards-${AGENT}-keeper-at-a-collection`);
}

async function awayAndBack(first) {
  step("Scroll away and back, leave the conversation and come back (E04-REQ-07)");
  await write(REPORT);
  const before = await cardText(0);
  await browser.page(`${SCROLLER}.scrollTo(0, 1e6)`);
  await sleep(1500);
  await browser.page(`${SCROLLER}.scrollTo(0, 0)`);
  await sleep(1500);
  holds("after a long way down and back it is as it was", (await cardText(0)) === before);
  begin("Another day");
  await goTo("Another day");
  await until("T3 took the cards away", async () => (await browser.cards()) === 0);
  await goTo(TITLE);
  await until("T3 draws the card again", async () => {
    await browser.page(`${SCROLLER}.scrollTo(0, 0)`);
    return (await cardText(0))?.includes(TIDES.title);
  });
  holds("with the same facts", facts(await cardText(0)) === facts(first));
  const ticked = await browser.card(0, `document.querySelectorAll('[aria-pressed="true"]').length`);
  holds("and no pick marked: the page forgot it, T3 did not", ticked === 0, ticked);
  await pick(0, WATCH);
  // The next pick replaces the earlier one.
  await toldOf(WATCH, PICKED_AGAIN);
}

async function companionWindow(place) {
  step("The card in keeper's companion window, dark and light");
  const before = forward();
  const window = start(
    `${HOME}/bin/window-tests`,
    [
      ...["--ignored", "--exact", "--nocapture"],
      "companion_window::live_tests::an_atlas_card_in_the_window",
    ],
    {
      stdio: ["ignore", openSync(`${LOGS}/window.log`, "w"), openSync(`${LOGS}/window.err`, "w")],
      env: {
        ...process.env,
        ...{ KEEPER_COMPANION_LIVE: HOME, KEEPER_COMPANION_LIVE_SERVER: T3 },
        ...{ KEEPER_ATLAS_CARD_PORT: `${PORT}`, KEEPER_ATLAS_CARD_PLACE: place },
        WEBKIT_INSPECTOR_HTTP_SERVER: "127.0.0.1:9230",
      },
    },
  );
  const status = await new Promise((resolve) => window.on("exit", resolve));
  holds("drawn on keeper's own colours, a pick taken, a stone opened", status === 0, status);
  holds("and keeper's window came forward for it", forward() === before + 1, forward() - before);
}

async function doors() {
  step("What the door keeps closed (INV-1), and what opens nothing (E04-REQ-10)");
  const modulesDir = `${HOME}/bin/catalogue-modules`;
  const operations = readdirSync(modulesDir)
    .filter((name) => name.endsWith(".json"))
    .sort()
    .flatMap((name) => JSON.parse(readFileSync(`${modulesDir}/${name}`, "utf8")).operations)
    .map((op) => op.id)
    .filter((id) => id.startsWith("companion."))
    .sort();
  holds("the catalogue names the companion's operations", operations.length >= 9, operations);
  const answers = await doorOfOurOwn(
    operations.map((operation) => ["call_operation", { operation, arguments: {} }]),
  );
  for (const [at, operation] of operations.entries()) {
    const text = answers[at].content[0].text;
    const closed = answers[at].isError === true && text.startsWith("NOT_FOUND: ");
    const open = operation === "companion.status";
    holds(
      `${operation}: ${open ? "answers" : "NOT_FOUND"}`,
      open ? !answers[at].isError : closed,
      text,
    );
  }
  const before = forward();
  const others = [
    "keeper://d/harbor/path/tide.md",
    "keeper://view/journey",
    "https://example.com/",
    link(21, "quayside"),
    link(777),
  ];
  const results = await doorOfOurOwn([
    ["show_atlas", { links: others }],
    ...others.map((one) => ["open_in_atlas", { link: one }]),
  ]);
  const { stones } = results[0].structuredContent;
  holds(
    "show_atlas: five times unavailable",
    stones.every(({ state }) => state === "unavailable"),
    stones,
  );
  const refused = results.slice(1).map(({ isError, content }) => isError && content[0].text);
  holds(
    "open_in_atlas: five times the same NOT_FOUND",
    new Set(refused).size === 1 && refused[0].startsWith("NOT_FOUND"),
    refused,
  );
  await sleep(1000);
  holds("and keeper's window did not move", forward() === before);
}

async function last() {
  step("The last turn, and T3 stops (E04-REQ-04)");
  server.kill();
  await ended(server);
  await turnOver();
}

async function left() {
  step("What the run left alone (INV-3)");
  const { providerInstances: kept, ...own } = JSON.parse(readFileSync(SETTINGS, "utf8"));
  holds(
    "the agent programs T3 was given are as they were",
    isDeepStrictEqual(kept, providerInstances),
  );
  const marks = ["projectSettingsFolded", "providerDisplayNamesMigrated", "idleCompaction"];
  const others = Object.keys(own).filter((key) => !marks.includes(key));
  holds("and nothing is new but T3's marks of its own migrations", others.length === 0, own);
  holds(
    "the page and the card asked nobody else for anything",
    browser.strangers.length === 0,
    browser.strangers,
  );
}

const OWED = `
Only a real model or another machine can show:
  - that Claude Code and Codex find a link in keeper, choose show_atlas by themselves and use a pick;
  - keeper's window coming forward on a person's Wayland desktop;
  - the card in the companion window on a Mac, and an open with the app hosting keeper there.`;

let status = 0;
try {
  const place = await setOut();
  const text = await drawn();
  await offers();
  await walled();
  await told();
  await opened();
  await after(place, text);
  await list();
  await awayAndBack(text);
  if (flag("window") === "1") await companionWindow(place);
  await doors();
  await last();
  await left();
  say(`\n== all steps passed\n${OWED}`);
} catch (error) {
  status = 1;
  say(`\n${error.stack ?? error}`);
  desktop("failed-desktop");
  await browser?.shoot(`${SHOTS}/failed-browser.png`).catch(() => undefined);
}
for (const child of running) child.kill();
process.exit(status);
