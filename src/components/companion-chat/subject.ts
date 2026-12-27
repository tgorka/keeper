import { hasRefusedChar, nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import { plain } from "@/lib/people/people";

/**
 * What a message is about: the stone or file a person has before them on the map. `companion.send`
 * carries text alone, so the subject goes in the text, as one line the person can read in the
 * conversation and the agent can follow: its name and its `keeper://` address.
 */
export interface ChatSubject {
  title: string;
  /** `keeper://d/<drive>/node/<id>`. */
  link: string;
}

/** Validated canonical node target parsed from a subject line's `keeper://` link. */
export interface SubjectNodeLink {
  domain: string;
  node: string;
  link: string;
}

/** A name comes from a drive, where others write too: one line of it, and no longer than it needs. */
export const TITLE_MAX = 120;

/** Maximum UTF-8 byte length of a single subject node link (matches Rust `MAX_OPERAND_BYTES`). */
export const MAX_SUBJECT_LINK_BYTES = 1_024;

/** Maximum UTF-8 byte length of the formatted subject prompt (matches Rust `PROMPT_MAX`). */
export const MAX_SUBJECT_PROMPT_BYTES = 8_000;

/** Neutral fallback label when a node title is empty or embeds another Keeper URI. */
export const NEUTRAL_NODE_LABEL = "Node";

const UTF8_ENCODER = new TextEncoder();

/** Raw percent-escapes forbidden in canonical subject node links (matches Rust neighbour checks). */
const FORBIDDEN_LINK_ESCAPE = /%(?:2f|5c|2e|25|00)/i;

/** Keeper URI schemes that must never appear nested inside a quoted subject title. */
const NESTED_KEEPER_URI = /(?:keeper:\/\/|dev\.tgorka\.keeper:)/i;

function utf8ByteLength(text: string): number {
  return UTF8_ENCODER.encode(text).length;
}

function isUnsafeScalar(code: number): boolean {
  return (
    code < 0x20 ||
    (code >= 0x7f && code <= 0x9f) ||
    (code >= 0xd800 && code <= 0xdfff) ||
    code === 0x2028 ||
    code === 0x2029 ||
    (code >= 0x202a && code <= 0x202e) ||
    (code >= 0x2066 && code <= 0x2069) ||
    code === 0xfeff
  );
}

function hasUnsafeControlOrInvisible(text: string): boolean {
  for (const ch of text) {
    if (isUnsafeScalar(ch.codePointAt(0) ?? 0)) return true;
  }
  return plain(text) !== text;
}

/**
 * Validate a canonical `keeper://d/<domain>/node/<id>` subject link against the shared TS/Rust
 * grammar: exact `nodeLink` round-trip, <= 1,024 UTF-8 bytes, no forbidden escapes, dot segments,
 * separators, replacement characters, or invisible/control characters.
 */
export function parseSubjectNodeLink(link: string): SubjectNodeLink | null {
  if (link.length === 0 || utf8ByteLength(link) > MAX_SUBJECT_LINK_BYTES) return null;
  if (FORBIDDEN_LINK_ESCAPE.test(link)) return null;
  const parsed = parseKeeperLink(link);
  if (
    parsed === null ||
    parsed.kind !== "node" ||
    typeof parsed.domain !== "string" ||
    typeof parsed.node !== "string"
  ) {
    return null;
  }
  const { domain, node } = parsed;
  if (
    node.length === 0 ||
    node === "." ||
    node === ".." ||
    node.includes("/") ||
    node.includes("\\") ||
    node.includes("\uFFFD") ||
    hasRefusedChar(node) ||
    hasUnsafeControlOrInvisible(node)
  ) {
    return null;
  }
  if (nodeLink(domain, node) !== link) return null;
  return { domain, node, link };
}

function oneLine(title: string): string {
  let line = "";
  for (const ch of title) {
    const at = ch.codePointAt(0) ?? 0;
    // Controls, line ends, lone surrogates, and the marks that turn the direction of writing.
    line += isUnsafeScalar(at) ? " " : ch === '"' ? "'" : ch;
  }
  // What else is not seen is drawn as a sign: nobody sends a mark they do not know of.
  const cleaned = plain(line.replace(/\s+/g, " ").trim());
  if (cleaned === "" || NESTED_KEEPER_URI.test(cleaned)) {
    return NEUTRAL_NODE_LABEL;
  }
  const scalars = Array.from(cleaned);
  if (scalars.length <= TITLE_MAX) return cleaned;
  const truncated = scalars
    .slice(0, TITLE_MAX - 1)
    .join("")
    .trimEnd();
  return truncated === "" ? NEUTRAL_NODE_LABEL : `${truncated}…`;
}

/**
 * Validate and format the one-line subject draft, or return `null` when the node link is invalid
 * or the formatted prompt exceeds {@link MAX_SUBJECT_PROMPT_BYTES}.
 */
export function formatAboutSubject({ title, link }: ChatSubject): string | null {
  const valid = parseSubjectNodeLink(link);
  if (valid === null) return null;
  const prompt = `About "${oneLine(title)}" (${valid.link}):\n\n`;
  if (utf8ByteLength(prompt) > MAX_SUBJECT_PROMPT_BYTES) return null;
  return prompt;
}

/** The line alone and room to write under it: a draft for the person to go on from. */
export function aboutSubject(subject: ChatSubject): string {
  const formatted = formatAboutSubject(subject);
  if (formatted === null) {
    throw new Error("Invalid subject node link.");
  }
  return formatted;
}

/** `text` as it is sent: below the line that says what it is about. */
export function withSubject(text: string, subject: ChatSubject | null | undefined): string {
  if (subject == null || text === "") return text;
  const formatted = formatAboutSubject(subject);
  return formatted === null ? text : `${formatted}${text}`;
}

const SAID = /^About "([^"\r\n]+)" \(([^()\s\r\n]+)\):(?:\r?\n\r?\n|$)/;

/**
 * A sent message taken apart again, so a conversation shows its subject as a line of its own.
 * Matches only line 1 at byte 0, requiring a canonical node link, a clean single-line title without
 * invisible controls or nested Keeper URIs, and either a blank separator (LF or CRLF) or end of
 * text right after the colon.
 */
export function readSubject(text: string): { subject: ChatSubject | null; text: string } {
  const found = SAID.exec(text);
  if (found === null) return { subject: null, text };
  const [, title, link] = found;
  if (title.trim() === "" || NESTED_KEEPER_URI.test(title) || hasUnsafeControlOrInvisible(title)) {
    return { subject: null, text };
  }
  const valid = parseSubjectNodeLink(link);
  if (valid === null) return { subject: null, text };
  return { subject: { title, link: valid.link }, text: text.slice(found[0].length) };
}
