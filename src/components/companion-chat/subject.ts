import { hasRefusedChar, nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";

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

/** Maximum UTF-8 byte length of a single subject title (matches Rust `ABOUT_SUBJECT_TITLE_MAX_BYTES`). */
export const MAX_SUBJECT_TITLE_BYTES = 480;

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
    code === 0x00ad ||
    code === 0x034f ||
    code === 0x061c ||
    code === 0x115f ||
    code === 0x1160 ||
    code === 0x17b4 ||
    code === 0x17b5 ||
    (code >= 0x180b && code <= 0x180f) ||
    code === 0x200b ||
    code === 0x200e ||
    code === 0x200f ||
    (code >= 0x2028 && code <= 0x202e) ||
    (code >= 0x2060 && code <= 0x206f) ||
    code === 0x2800 ||
    code === 0x3164 ||
    (code >= 0xfe00 && code <= 0xfe0d) ||
    code === 0xfeff ||
    code === 0xffa0 ||
    (code >= 0xfff0 && code <= 0xfffb) ||
    (code >= 0x1bca0 && code <= 0x1bca3) ||
    (code >= 0x1d173 && code <= 0x1d17a) ||
    (code >= 0xe0000 && code <= 0xe0fff)
  );
}

function isConditionalJoinerOrVs(code: number): boolean {
  return code === 0x200c || code === 0x200d || code === 0xfe0e || code === 0xfe0f;
}

function isArabicScript(code: number): boolean {
  if (code === 0x061c || code === 0xfeff) return false;
  return (
    (code >= 0x0600 && code <= 0x06ff) ||
    (code >= 0x0750 && code <= 0x077f) ||
    (code >= 0x0870 && code <= 0x08ff) ||
    (code >= 0xfb50 && code <= 0xfdff) ||
    (code >= 0xfe70 && code <= 0xfeff)
  );
}

function isEmojiModifier(code: number): boolean {
  return code >= 0x1f3fb && code <= 0x1f3ff;
}

function isExtendedPictographic(code: number): boolean {
  return (
    (code >= 0x2600 && code <= 0x27bf) ||
    (code >= 0x1f000 && code <= 0x1faff) ||
    (code >= 0x231a && code <= 0x231b) ||
    (code >= 0x23e9 && code <= 0x23f3) ||
    (code >= 0x23f8 && code <= 0x23fa) ||
    (code >= 0x25aa && code <= 0x25ab) ||
    code === 0x25b6 ||
    code === 0x25c0 ||
    (code >= 0x25fb && code <= 0x25fe) ||
    (code >= 0x2934 && code <= 0x2935) ||
    (code >= 0x2b05 && code <= 0x2b07) ||
    (code >= 0x2b1b && code <= 0x2b1c) ||
    code === 0x2b50 ||
    code === 0x2b55 ||
    code === 0x3030 ||
    code === 0x303d ||
    code === 0x3297 ||
    code === 0x3299
  );
}

function isAllowedJoinerOrVsPredecessor(code: number): boolean {
  return (
    code === 0xfe0f || isArabicScript(code) || isEmojiModifier(code) || isExtendedPictographic(code)
  );
}

function hasUnsafeControlOrInvisible(text: string, allowConditionalJoiners = true): boolean {
  let prev: number | null = null;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (isUnsafeScalar(code)) return true;
    if (isConditionalJoinerOrVs(code)) {
      if (!allowConditionalJoiners || prev === null || !isAllowedJoinerOrVsPredecessor(prev)) {
        return true;
      }
    }
    prev = code;
  }
  return false;
}

function sanitizeTitleScalars(text: string): string {
  let out = "";
  let prev: number | null = null;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    const unsafe =
      isUnsafeScalar(code) ||
      (isConditionalJoinerOrVs(code) && (prev === null || !isAllowedJoinerOrVsPredecessor(prev)));
    if (unsafe) {
      out += "\uFFFD";
      prev = 0xfffd;
    } else {
      out += ch;
      prev = code;
    }
  }
  return out;
}

/**
 * Validate a canonical `keeper://d/<domain>/node/<id>` subject link against the shared TS/Rust
 * grammar: exact `nodeLink` round-trip, <= 1,024 UTF-8 bytes, no forbidden escapes, dot segments,
 * separators, replacement characters, or invisible/control characters.
 */
export function parseSubjectNodeLink(link: string): SubjectNodeLink | null {
  if (link.length === 0 || utf8ByteLength(link) > MAX_SUBJECT_LINK_BYTES) return null;
  if (link.includes("\\") || FORBIDDEN_LINK_ESCAPE.test(link)) return null;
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
    hasUnsafeControlOrInvisible(node, false)
  ) {
    return null;
  }
  if (nodeLink(domain, node) !== link) return null;
  return { domain, node, link };
}

function isWhitespaceOrLineControl(code: number): boolean {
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

function oneLine(title: string): string {
  let line = "";
  for (const ch of title) {
    const at = ch.codePointAt(0) ?? 0;
    // Controls, line ends, lone surrogates, and the marks that turn the direction of writing.
    line += isWhitespaceOrLineControl(at) ? " " : ch === '"' ? "'" : ch;
  }
  // What else is not seen is drawn as a sign: nobody sends a mark they do not know of.
  const cleaned = sanitizeTitleScalars(line.replace(/\s+/g, " ").trim());
  if (cleaned === "" || NESTED_KEEPER_URI.test(cleaned)) {
    return NEUTRAL_NODE_LABEL;
  }
  const scalars = Array.from(cleaned);
  if (scalars.length <= TITLE_MAX && utf8ByteLength(cleaned) <= MAX_SUBJECT_TITLE_BYTES) {
    return cleaned;
  }
  const ellipsisBytes = utf8ByteLength("…");
  const kept: string[] = [];
  let bytes = 0;
  for (const scalar of scalars) {
    if (kept.length >= TITLE_MAX - 1) break;
    const scalarBytes = utf8ByteLength(scalar);
    if (bytes + scalarBytes + ellipsisBytes > MAX_SUBJECT_TITLE_BYTES) break;
    kept.push(scalar);
    bytes += scalarBytes;
  }
  const truncated = kept.join("").trimEnd();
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

const SAID = /^About "([^"\r\n]+)" \(([^()\s\r\n]+)\):(?:\r\n\r\n|\n\n|$)/;

/**
 * A sent message taken apart again, so a conversation shows its subject as a line of its own.
 * Matches only line 1 at byte 0, requiring a canonical node link, a clean single-line title
 * (`1..=120` Unicode scalars and `<= 480` UTF-8 bytes, without invisible controls or nested
 * Keeper URIs), and either an exact LF (`\n\n`) or CRLF (`\r\n\r\n`) blank separator or immediate
 * end of text right after the colon.
 */
export function readSubject(text: string): { subject: ChatSubject | null; text: string } {
  const found = SAID.exec(text);
  if (found === null) return { subject: null, text };
  const [, title, link] = found;
  if (
    title.trim() === "" ||
    Array.from(title).length > TITLE_MAX ||
    utf8ByteLength(title) > MAX_SUBJECT_TITLE_BYTES ||
    NESTED_KEEPER_URI.test(title) ||
    hasUnsafeControlOrInvisible(title)
  ) {
    return { subject: null, text };
  }
  const valid = parseSubjectNodeLink(link);
  if (valid === null) return { subject: null, text };
  return { subject: { title, link: valid.link }, text: text.slice(found[0].length) };
}
