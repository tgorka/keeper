/**
 * The built atlas card in a host that plays T3 Code 0.1.17 (companion E04 S3): a frame with no
 * origin, T3's policy for a page that names no origin, its theme variables, its height limits, and
 * messages relayed inside the frame, so that they are not `isTrusted`. No keeper and no T3 run.
 *
 * `bun run dev`, then `/dev/atlas-card-study.html?card=<a name of card.vectors.json>`, with
 * - `card=fullest`, about the tallest card the contract allows;
 * - `theme=dark`, `width=280` and `plain` (a host that gives no colours);
 * - `running` (the call has no answer yet; `atlasStudy.answer()` gives it);
 * - `session=over` (no open runs, a pick still does), `open=error`, `open=lost` (the error as T3 passes
 *   it on from Claude Code), and `pick=refuse`;
 * - `late` (a pick and an open wait for `atlasStudy.release()`), `opaque` (a host with no origin).
 * `atlasStudy.sent` is every message the card posted, and `atlasStudy.targets` the origin it posted
 * each to; `dev/atlas-card-review.ts` drives it.
 */

import vectors from "../src/atlas-card/card.vectors.json";
import { readCard } from "../src/atlas-card/contract";

const params = new URLSearchParams(window.location.search);

// The dev server does not watch `src-tauri`, so it would keep the page it read first: `at` makes each
// load a file of its own.
const PAGE = "/src-tauri/crates/keeper-cli/assets/atlas-v1.html";
const built: { default: string } = await import(/* @vite-ignore */ `${PAGE}?raw&at=${Date.now()}`);

const POLICY = [
  "default-src 'none'",
  "script-src 'unsafe-inline'",
  "style-src 'unsafe-inline'",
  "img-src data: blob:",
  "font-src data:",
  "media-src data: blob:",
  "connect-src 'none'",
  "frame-src blob:",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");

/**
 * Runs before the page's own script, as T3's does: hands the host a port and relays what comes, with
 * the origin the host says it has. The page's `parent` is a stand-in that tells the host where each
 * message was addressed, which a browser tells nobody, and then posts it there.
 */
const RELAY = `<script>(() => {
  const { port1, port2 } = new MessageChannel();
  const holder = window.parent;
  const host = {
    postMessage(message, target) {
      port1.postMessage({ target });
      holder.postMessage(message, target);
    },
  };
  window.parent = host;
  document.currentScript.remove();
  port1.onmessage = ({ data }) => {
    const relayed = new MessageEvent("message", { data: data.message, origin: data.origin });
    Object.defineProperty(relayed, "source", { value: host });
    window.dispatchEvent(relayed);
  };
  document.addEventListener("securitypolicyviolation", (event) => {
    port1.postMessage({ blocked: event.violatedDirective });
  });
  holder.postMessage("study-port", "*", [port2]);
})();</script>`;

type Theme = "light" | "dark";
const FONTS = {
  "--font-sans": '-apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif',
  "--border-radius-md": "0.625rem",
};
/** T3's standard palettes, by the names it sends them under. */
const T3: Record<Theme, Record<string, string>> = {
  light: {
    "--color-background-primary": "#fcfcfc",
    "--color-background-secondary": "#ffffff",
    "--color-background-tertiary": "#fafafa",
    "--color-text-primary": "#27272a",
    "--color-text-secondary": "#71717b",
    "--color-text-danger": "#c10007",
    "--color-border-primary": "#e4e4e7",
    "--color-border-secondary": "#d4d4d8",
    "--color-ring-primary": "#1b4ed8",
  },
  dark: {
    "--color-background-primary": "#000000",
    "--color-background-secondary": "#111111",
    "--color-background-tertiary": "#111111",
    "--color-text-primary": "#f5f5f5",
    "--color-text-secondary": "#818181",
    "--color-text-danger": "#ff6467",
    "--color-border-primary": "#191919",
    "--color-border-secondary": "#1e1e1e",
    "--color-ring-primary": "#346bf1",
  },
};

interface Message {
  id?: string | number;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
}

let theme: Theme = params.get("theme") === "dark" ? "dark" : "light";
const width = Number(params.get("width") ?? 720);
/** About the tallest card the contract allows: twelve stones, each text of them cut. */
const FULLEST = {
  v: 1,
  as_of_ms: 1797926400000,
  stones: Array.from({ length: 12 }, (_, n) => ({
    state: "shown",
    link: `keeper://d/harbor/node/${n}`,
    kind: "Collection",
    title: "Tide tables of the harbor ".repeat(4).trim(),
    path: ["The harbor and its boats, one after another", "Boats of the north quay"],
    date: "潮".repeat(50),
    entries: 4294967295,
    collections: 4294967295,
  })),
};
const chosen =
  params.get("card") === "fullest"
    ? FULLEST
    : (vectors.cards.find(({ name }) => name === params.get("card")) ?? vectors.cards[0])?.card;
const read = readCard(chosen);
if (read === null) throw new Error("the contract does not allow this card");
const card = read;

const context = () => ({
  theme,
  styles: { variables: params.has("plain") ? {} : { ...FONTS, ...T3[theme] } },
  displayMode: "inline",
  availableDisplayModes: ["inline"],
  containerDimensions: { width, maxHeight: 2000 },
  platform: "web",
});

const sent: Message[] = [];
const blocked: string[] = [];
const targets: string[] = [];
let port: MessagePort | undefined;
const origin = params.has("opaque") ? "null" : window.location.origin;
const post = (message: object) =>
  port?.postMessage({ message: { jsonrpc: "2.0", ...message }, origin });
/** What waits for `release()` where the host is `late`. */
const held: (() => void)[] = [];
const inTime = (reply: () => void) => {
  if (params.has("late")) held.push(reply);
  else reply();
};

const answer = () =>
  post({
    method: "ui/notifications/tool-result",
    params: { content: [{ type: "text", text: JSON.stringify(card) }], structuredContent: card },
  });

const frame = document.createElement("iframe");

function receive(message: Message): void {
  sent.push(message);
  const { id, method } = message;
  const fail = (said: string) => post({ id, error: { code: -32000, message: said } });
  if (method === "ui/initialize") {
    post({
      id,
      result: {
        protocolVersion: "2026-01-26",
        hostInfo: { name: "t3-code", version: "0.1.17" },
        hostCapabilities: { serverTools: {}, updateModelContext: { structuredContent: {} } },
        hostContext: context(),
      },
    });
  } else if (method === "ui/notifications/initialized") {
    const links = card.stones.map(({ link }) => link);
    post({ method: "ui/notifications/tool-input", params: { arguments: { links } } });
    if (!params.has("running")) answer();
  } else if (method === "ui/notifications/size-changed") {
    const height = Number(message.params?.height);
    frame.style.height = `${Math.round(Math.min(2000, Math.max(80, height)))}px`;
  } else if (method === "ui/update-model-context") {
    inTime(() => {
      if (params.get("pick") === "refuse") fail("Request failed.");
      else post({ id, result: {} });
    });
  } else if (method === "tools/call") {
    inTime(() => {
      if (params.get("session") === "over") fail("The app's thread is not running.");
      else if (params.get("open") === "lost") fail("The app's MCP server request failed.");
      else if (params.get("open") === "error") {
        const text = "UNAVAILABLE: this keeper has no window to open";
        post({ id, result: { content: [{ type: "text", text }], isError: true } });
      } else post({ id, result: { content: [], structuredContent: { opened: true } } });
    });
  }
}

window.addEventListener("message", (event) => {
  if (event.source !== frame.contentWindow) return;
  const [given] = event.ports;
  if (port === undefined && given !== undefined) {
    port = given;
    port.onmessage = ({ data }) => {
      if (data.blocked === undefined) targets.push(String(data.target));
      else blocked.push(String(data.blocked));
    };
  } else receive(event.data as Message);
});

function paint(): void {
  document.documentElement.style.colorScheme = theme;
  document.body.style.background = T3[theme]["--color-background-primary"] ?? "";
  frame.style.colorScheme = theme;
  box.style.borderColor = T3[theme]["--color-border-primary"] ?? "";
}

const box = document.createElement("div");
box.style.cssText = `width:${width}px;border:1px solid;border-radius:10px;overflow:hidden`;
frame.title = "keeper app";
// `srcdoc` with no `allow-same-origin`: no origin, as T3's own frame has none.
frame.setAttribute("sandbox", "allow-scripts allow-forms");
frame.referrerPolicy = "no-referrer";
frame.style.cssText = "display:block;width:100%;height:320px;border:0";
frame.srcdoc = built.default.replace(
  /^<!doctype html>/i,
  (doctype) => `${doctype}<meta http-equiv="Content-Security-Policy" content="${POLICY}">${RELAY}`,
);
box.append(frame);
document.body.style.margin = "16px";
document.getElementById("study")?.append(box);
paint();

const atlasStudy = {
  sent,
  targets,
  blocked,
  answer,
  release() {
    for (const reply of held.splice(0)) reply();
  },
  setTheme(next: Theme) {
    theme = next;
    paint();
    post({ method: "ui/notifications/host-context-changed", params: context() });
  },
  teardown: () => post({ id: "study-1", method: "ui/resource-teardown", params: {} }),
};
export type AtlasStudy = typeof atlasStudy;
Object.assign(window, { atlasStudy });
