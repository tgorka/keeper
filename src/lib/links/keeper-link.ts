/**
 * The `keeper://` grammar's TypeScript twin (KD/AD-8, story D1.3).
 *
 * The grammar is authored in Rust (`keeper-link-api`); this file mirrors it so the webview can
 * classify a link and build one, and `syncular/link.vectors.json` — which both suites load — keeps
 * the two from drifting. The webview never resolves a new-form link itself: it navigates by the
 * target the shell resolved through `link.resolve` (`open-link.ts`).
 *
 * - The scheme, `keeper:` or `dev.tgorka.keeper:`, and `keeper://`'s first segment are matched
 *   ASCII-case-insensitively. `dev.tgorka.keeper:` anything, and the first segments `voice`,
 *   `setup`, `oauth`, `notes`, `menu`, `transcript`, `recording`, `sessions` and `agents/pair`, are
 *   app links.
 * - `keeper://d/<domain>/node/<id>`, `keeper://d/<domain>/path/<segment>/…` and
 *   `keeper://view/<id>[?focus=<d/ link>]` are the new forms: no `#`, no query but the view's one
 *   `focus`; each segment non-empty, raw bytes RFC 3986 `pchar` or `%XX`, decoded UTF-8; a path's
 *   segments are plain (not `.` or `..`, no decoded `/`, no U+FFFD — `keeper_paths::plain_segments`);
 *   no decoded name holds a control character or U+FEFF; a domain is a domain name; `focus` is
 *   decoded once and must be a `d/` link read by the `d/` reader alone (no nesting, no `?`); a link
 *   is at most {@link MAX_LINK_BYTES} bytes.
 */
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";

/** What the grammar reads a link as: its target with no server (the resolve adds it), or `null`. */
export type KeeperLinkTarget = Omit<LinkTargetVm, "server" | "focus"> & {
  focus?: KeeperLinkTarget;
};

/** The first segments of the app links keeper already routes. */
export const APP_FIRST_SEGMENTS = [
  "voice",
  "setup",
  "oauth",
  "notes",
  "menu",
  "transcript",
  "recording",
  "sessions",
] as const;

const PCHAR = /^[A-Za-z0-9\-._~!$&'()*+,;=:@]$/;
const HEX = /^[0-9A-Fa-f]{2}$/;
// `ignoreBOM: true` keeps a leading U+FEFF, as Rust's `String::from_utf8` does, so the check below
// sees it rather than the decoder silently stripping it.
const UTF8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** The most bytes a link may have (`keeper_link_api::MAX_LINK_BYTES`). */
export const MAX_LINK_BYTES = 8192;

/** Whether `text` holds a control character (U+0000–U+001F, U+007F) or a byte-order mark. */
export function hasRefusedChar(text: string): boolean {
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f || code === 0xfeff) {
      return true;
    }
  }
  return false;
}

/**
 * keeper's one domain-name grammar, `^[a-z][a-z0-9]{2,55}$`: the twin of
 * `keeper_files_api::agent_write::is_domain_name`, which the Rust grammar calls.
 */
export function isDomainName(name: string): boolean {
  return /^[a-z][a-z0-9]{2,55}$/.test(name);
}

/** `text` with ASCII letters only folded to lowercase, as Rust's `eq_ignore_ascii_case` compares. */
function asciiLower(text: string): string {
  return text.replace(/[A-Z]/g, (char) => char.toLowerCase());
}

function isPchar(char: string): boolean {
  return PCHAR.test(char);
}

/** `text` with every `%XX` decoded once, or `null` for a bad escape or bytes that are not UTF-8. */
function percentDecode(text: string): string | null {
  const bytes: number[] = [];
  const raw = new TextEncoder().encode(text);
  for (let at = 0; at < raw.length; ) {
    if (raw[at] === 0x25) {
      const pair = String.fromCharCode(raw[at + 1] ?? 0, raw[at + 2] ?? 0);
      if (!HEX.test(pair)) {
        return null;
      }
      bytes.push(Number.parseInt(pair, 16));
      at += 3;
    } else {
      bytes.push(raw[at] as number);
      at += 1;
    }
  }
  try {
    return UTF8.decode(new Uint8Array(bytes));
  } catch {
    return null;
  }
}

/** One segment: non-empty, raw `pchar` or `%`, decoded UTF-8. */
function decodeSegment(segment: string): string | null {
  if (segment.length === 0) {
    return null;
  }
  for (const char of segment) {
    if (!isPchar(char) && char !== "%") {
      return null;
    }
  }
  const decoded = percentDecode(segment);
  return decoded === null || hasRefusedChar(decoded) ? null : decoded;
}

/** `keeper_paths::plain_segments`' rule on one decoded segment, as Linux and macOS read it. */
function plainSegment(segment: string): boolean {
  return (
    segment.length > 0 &&
    segment !== "." &&
    segment !== ".." &&
    !segment.includes("/") &&
    !segment.includes("�")
  );
}

function firstSegmentEnd(rest: string): number {
  const at = rest.search(/[/?#]/);
  return at === -1 ? rest.length : at;
}

function splitScheme(link: string): [string, string] | null {
  const colon = link.indexOf(":");
  return colon === -1 ? null : [link.slice(0, colon), link.slice(colon + 1)];
}

/** `/<domain>/node/<id>` or `/<domain>/path/<segment>/…`. */
function resource(after: string): KeeperLinkTarget | null {
  if (after.includes("#") || after.includes("?") || !after.startsWith("/")) {
    return null;
  }
  const [rawDomain, kind, ...rest] = after.slice(1).split("/");
  const domain = decodeSegment(rawDomain ?? "");
  if (domain === null || !isDomainName(domain)) {
    return null;
  }
  if (kind === "node") {
    if (rest.length !== 1) {
      return null;
    }
    const node = decodeSegment(rest[0] as string);
    return node === null ? null : { kind: "node", domain, node };
  }
  if (kind === "path") {
    if (rest.length === 0) {
      return null;
    }
    const segments: string[] = [];
    for (const raw of rest) {
      const segment = decodeSegment(raw);
      if (segment === null || !plainSegment(segment)) {
        return null;
      }
      segments.push(segment);
    }
    return { kind: "path", domain, path: segments.join("/") };
  }
  return null;
}

/** `/<view id>[?focus=<d/ link>]`. */
function view(after: string): KeeperLinkTarget | null {
  if (after.includes("#") || !after.startsWith("/")) {
    return null;
  }
  const question = after.indexOf("?");
  const path = question === -1 ? after : after.slice(0, question);
  const id = path.slice(1);
  if (id.includes("/")) {
    return null;
  }
  const viewId = decodeSegment(id);
  if (viewId === null) {
    return null;
  }
  if (question === -1) {
    return { kind: "view", view: viewId };
  }
  const query = after.slice(question + 1);
  if (query.includes("&") || !query.startsWith("focus=")) {
    return null;
  }
  const value = query.slice("focus=".length);
  for (const char of value) {
    if (!isPchar(char) && char !== "%" && char !== "/") {
      return null;
    }
  }
  const decoded = percentDecode(value);
  if (decoded === null || hasRefusedChar(decoded)) {
    return null;
  }
  const focus = parseResource(decoded);
  return focus === null ? null : { kind: "view", view: viewId, focus };
}

/** A `keeper://d/…` link alone, by the `d/` reader: a view's focus. It never re-enters the grammar. */
function parseResource(link: string): KeeperLinkTarget | null {
  const split = splitScheme(link);
  if (split === null || asciiLower(split[0]) !== "keeper" || !split[1].startsWith("//")) {
    return null;
  }
  const rest = split[1].slice(2);
  const end = firstSegmentEnd(rest);
  return asciiLower(rest.slice(0, end)) === "d" ? resource(rest.slice(end)) : null;
}

/** Read `link` (the whole string, nothing trimmed) as the grammar does, or `null` when refused. */
export function parseKeeperLink(link: string): KeeperLinkTarget | null {
  if (new TextEncoder().encode(link).length > MAX_LINK_BYTES) {
    return null;
  }
  const split = splitScheme(link);
  if (split === null) {
    return null;
  }
  const [scheme, afterScheme] = split;
  if (asciiLower(scheme) === "dev.tgorka.keeper") {
    return { kind: "app_link" };
  }
  if (asciiLower(scheme) !== "keeper" || !afterScheme.startsWith("//")) {
    return null;
  }
  const rest = afterScheme.slice(2);
  const end = firstSegmentEnd(rest);
  const first = asciiLower(rest.slice(0, end));
  const after = rest.slice(end);
  if ((APP_FIRST_SEGMENTS as readonly string[]).includes(first)) {
    return { kind: "app_link" };
  }
  if (first === "agents") {
    if (!after.startsWith("/pair")) {
      return null;
    }
    const next = after.charAt("/pair".length);
    return next === "" || next === "/" || next === "?" || next === "#"
      ? { kind: "app_link" }
      : null;
  }
  if (first === "d") {
    return resource(after);
  }
  if (first === "view") {
    return view(after);
  }
  return null;
}

/** Whether `link` names a new form (`keeper://d/…`, `keeper://view/…`), whether or not it parses. */
export function isNewForm(link: string): boolean {
  const split = splitScheme(link);
  if (split === null || asciiLower(split[0]) !== "keeper" || !split[1].startsWith("//")) {
    return false;
  }
  const rest = split[1].slice(2);
  const first = asciiLower(rest.slice(0, firstSegmentEnd(rest)));
  return first === "d" || first === "view";
}

/** Every byte of `text` but RFC 3986's unreserved ones as `%XX` (uppercase). */
export function encodeSegment(text: string): string {
  let out = "";
  for (const byte of new TextEncoder().encode(text)) {
    const char = String.fromCharCode(byte);
    out += /^[A-Za-z0-9\-._~]$/.test(char)
      ? char
      : `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
  }
  return out;
}

/** A graph node's link: `keeper://d/<domain>/node/<id>`. */
export function nodeLink(domain: string, id: string): string {
  return `keeper://d/${encodeSegment(domain)}/node/${encodeSegment(id)}`;
}

/** A drive path's link: `keeper://d/<domain>/path/<segment>/…`. */
export function pathLink(domain: string, path: string): string {
  return `keeper://d/${encodeSegment(domain)}/path/${path.split("/").map(encodeSegment).join("/")}`;
}

/** A view's link: `keeper://view/<id>`, with its focus (a `d/` link) encoded whole. */
export function viewLink(view: string, focus: string | null): string {
  const base = `keeper://view/${encodeSegment(view)}`;
  return focus === null ? base : `${base}?focus=${encodeSegment(focus)}`;
}
