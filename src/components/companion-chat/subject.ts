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

/** Pinned Unicode version shared with Rust `keeper_ports::companion` range tables (story 3.4). */
export const SUBJECT_UNICODE_VERSION = "17.0.0";

/**
 * Sorted, disjoint inclusive Unicode 17.0 code-point ranges for
 * `Cc | Cf | Default_Ignorable_Code_Point | U+2028 | U+2029 | U+2800` excluding the conditional
 * joiner/variation-selector set `{U+200C, U+200D, U+FE0E, U+FE0F}`. Shared verbatim with Rust
 * `keeper_ports::companion::FORBIDDEN_UNSEEN_ALWAYS_RANGES` so every JS engine and webview
 * enforces the exact same Unicode version.
 */
export const FORBIDDEN_UNSEEN_ALWAYS_RANGES: readonly (readonly [number, number])[] = [
  [0x0000, 0x001f],
  [0x007f, 0x009f],
  [0x00ad, 0x00ad],
  [0x034f, 0x034f],
  [0x0600, 0x0605],
  [0x061c, 0x061c],
  [0x06dd, 0x06dd],
  [0x070f, 0x070f],
  [0x0890, 0x0891],
  [0x08e2, 0x08e2],
  [0x115f, 0x1160],
  [0x17b4, 0x17b5],
  [0x180b, 0x180f],
  [0x200b, 0x200b],
  [0x200e, 0x200f],
  [0x2028, 0x202e],
  [0x2060, 0x206f],
  [0x2800, 0x2800],
  [0x3164, 0x3164],
  [0xfe00, 0xfe0d],
  [0xfeff, 0xfeff],
  [0xffa0, 0xffa0],
  [0xfff0, 0xfffb],
  [0x110bd, 0x110bd],
  [0x110cd, 0x110cd],
  [0x13430, 0x1343f],
  [0x1bca0, 0x1bca3],
  [0x1d173, 0x1d17a],
  [0xe0000, 0xe0fff],
];

/**
 * Sorted, disjoint inclusive Unicode 17.0 code-point ranges for the exact allowed predecessor set
 * of conditional joiners (`U+200C`, `U+200D`) and variation selectors (`U+FE0E`, `U+FE0F`):
 * `Extended_Pictographic | Emoji_Modifier | (Script=Arabic & !Cf) | U+FE0F`. Shared verbatim with
 * Rust `keeper_ports::companion::ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES`.
 */
export const ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES: readonly (readonly [number, number])[] = [
  [0x00a9, 0x00a9],
  [0x00ae, 0x00ae],
  [0x0606, 0x060b],
  [0x060d, 0x061a],
  [0x061d, 0x061e],
  [0x0620, 0x063f],
  [0x0641, 0x064a],
  [0x0656, 0x066f],
  [0x0671, 0x06dc],
  [0x06de, 0x06ff],
  [0x0750, 0x077f],
  [0x0870, 0x088f],
  [0x0897, 0x08e1],
  [0x08e3, 0x08ff],
  [0x203c, 0x203c],
  [0x2049, 0x2049],
  [0x2122, 0x2122],
  [0x2139, 0x2139],
  [0x2194, 0x2199],
  [0x21a9, 0x21aa],
  [0x231a, 0x231b],
  [0x2328, 0x2328],
  [0x23cf, 0x23cf],
  [0x23e9, 0x23f3],
  [0x23f8, 0x23fa],
  [0x24c2, 0x24c2],
  [0x25aa, 0x25ab],
  [0x25b6, 0x25b6],
  [0x25c0, 0x25c0],
  [0x25fb, 0x25fe],
  [0x2600, 0x2604],
  [0x260e, 0x260e],
  [0x2611, 0x2611],
  [0x2614, 0x2615],
  [0x2618, 0x2618],
  [0x261d, 0x261d],
  [0x2620, 0x2620],
  [0x2622, 0x2623],
  [0x2626, 0x2626],
  [0x262a, 0x262a],
  [0x262e, 0x262f],
  [0x2638, 0x263a],
  [0x2640, 0x2640],
  [0x2642, 0x2642],
  [0x2648, 0x2653],
  [0x265f, 0x2660],
  [0x2663, 0x2663],
  [0x2665, 0x2666],
  [0x2668, 0x2668],
  [0x267b, 0x267b],
  [0x267e, 0x267f],
  [0x2692, 0x2697],
  [0x2699, 0x2699],
  [0x269b, 0x269c],
  [0x26a0, 0x26a1],
  [0x26a7, 0x26a7],
  [0x26aa, 0x26ab],
  [0x26b0, 0x26b1],
  [0x26bd, 0x26be],
  [0x26c4, 0x26c5],
  [0x26c8, 0x26c8],
  [0x26ce, 0x26cf],
  [0x26d1, 0x26d1],
  [0x26d3, 0x26d4],
  [0x26e9, 0x26ea],
  [0x26f0, 0x26f5],
  [0x26f7, 0x26fa],
  [0x26fd, 0x26fd],
  [0x2702, 0x2702],
  [0x2705, 0x2705],
  [0x2708, 0x270d],
  [0x270f, 0x270f],
  [0x2712, 0x2712],
  [0x2714, 0x2714],
  [0x2716, 0x2716],
  [0x271d, 0x271d],
  [0x2721, 0x2721],
  [0x2728, 0x2728],
  [0x2733, 0x2734],
  [0x2744, 0x2744],
  [0x2747, 0x2747],
  [0x274c, 0x274c],
  [0x274e, 0x274e],
  [0x2753, 0x2755],
  [0x2757, 0x2757],
  [0x2763, 0x2764],
  [0x2795, 0x2797],
  [0x27a1, 0x27a1],
  [0x27b0, 0x27b0],
  [0x27bf, 0x27bf],
  [0x2934, 0x2935],
  [0x2b05, 0x2b07],
  [0x2b1b, 0x2b1c],
  [0x2b50, 0x2b50],
  [0x2b55, 0x2b55],
  [0x3030, 0x3030],
  [0x303d, 0x303d],
  [0x3297, 0x3297],
  [0x3299, 0x3299],
  [0xfb50, 0xfd3d],
  [0xfd40, 0xfdcf],
  [0xfdf0, 0xfdff],
  [0xfe0f, 0xfe0f],
  [0xfe70, 0xfe74],
  [0xfe76, 0xfefc],
  [0x10e60, 0x10e7e],
  [0x10ec2, 0x10ec7],
  [0x10ed0, 0x10ed8],
  [0x10efa, 0x10eff],
  [0x1ee00, 0x1ee03],
  [0x1ee05, 0x1ee1f],
  [0x1ee21, 0x1ee22],
  [0x1ee24, 0x1ee24],
  [0x1ee27, 0x1ee27],
  [0x1ee29, 0x1ee32],
  [0x1ee34, 0x1ee37],
  [0x1ee39, 0x1ee39],
  [0x1ee3b, 0x1ee3b],
  [0x1ee42, 0x1ee42],
  [0x1ee47, 0x1ee47],
  [0x1ee49, 0x1ee49],
  [0x1ee4b, 0x1ee4b],
  [0x1ee4d, 0x1ee4f],
  [0x1ee51, 0x1ee52],
  [0x1ee54, 0x1ee54],
  [0x1ee57, 0x1ee57],
  [0x1ee59, 0x1ee59],
  [0x1ee5b, 0x1ee5b],
  [0x1ee5d, 0x1ee5d],
  [0x1ee5f, 0x1ee5f],
  [0x1ee61, 0x1ee62],
  [0x1ee64, 0x1ee64],
  [0x1ee67, 0x1ee6a],
  [0x1ee6c, 0x1ee72],
  [0x1ee74, 0x1ee77],
  [0x1ee79, 0x1ee7c],
  [0x1ee7e, 0x1ee7e],
  [0x1ee80, 0x1ee89],
  [0x1ee8b, 0x1ee9b],
  [0x1eea1, 0x1eea3],
  [0x1eea5, 0x1eea9],
  [0x1eeab, 0x1eebb],
  [0x1eef0, 0x1eef1],
  [0x1f004, 0x1f004],
  [0x1f02c, 0x1f02f],
  [0x1f094, 0x1f09f],
  [0x1f0af, 0x1f0b0],
  [0x1f0c0, 0x1f0c0],
  [0x1f0cf, 0x1f0d0],
  [0x1f0f6, 0x1f0ff],
  [0x1f170, 0x1f171],
  [0x1f17e, 0x1f17f],
  [0x1f18e, 0x1f18e],
  [0x1f191, 0x1f19a],
  [0x1f1ae, 0x1f1e5],
  [0x1f201, 0x1f20f],
  [0x1f21a, 0x1f21a],
  [0x1f22f, 0x1f22f],
  [0x1f232, 0x1f23a],
  [0x1f23c, 0x1f23f],
  [0x1f249, 0x1f25f],
  [0x1f266, 0x1f321],
  [0x1f324, 0x1f393],
  [0x1f396, 0x1f397],
  [0x1f399, 0x1f39b],
  [0x1f39e, 0x1f3f0],
  [0x1f3f3, 0x1f3f5],
  [0x1f3f7, 0x1f4fd],
  [0x1f4ff, 0x1f53d],
  [0x1f549, 0x1f54e],
  [0x1f550, 0x1f567],
  [0x1f56f, 0x1f570],
  [0x1f573, 0x1f57a],
  [0x1f587, 0x1f587],
  [0x1f58a, 0x1f58d],
  [0x1f590, 0x1f590],
  [0x1f595, 0x1f596],
  [0x1f5a4, 0x1f5a5],
  [0x1f5a8, 0x1f5a8],
  [0x1f5b1, 0x1f5b2],
  [0x1f5bc, 0x1f5bc],
  [0x1f5c2, 0x1f5c4],
  [0x1f5d1, 0x1f5d3],
  [0x1f5dc, 0x1f5de],
  [0x1f5e1, 0x1f5e1],
  [0x1f5e3, 0x1f5e3],
  [0x1f5e8, 0x1f5e8],
  [0x1f5ef, 0x1f5ef],
  [0x1f5f3, 0x1f5f3],
  [0x1f5fa, 0x1f64f],
  [0x1f680, 0x1f6c5],
  [0x1f6cb, 0x1f6d2],
  [0x1f6d5, 0x1f6e5],
  [0x1f6e9, 0x1f6e9],
  [0x1f6eb, 0x1f6f0],
  [0x1f6f3, 0x1f6ff],
  [0x1f7da, 0x1f7ff],
  [0x1f80c, 0x1f80f],
  [0x1f848, 0x1f84f],
  [0x1f85a, 0x1f85f],
  [0x1f888, 0x1f88f],
  [0x1f8ae, 0x1f8af],
  [0x1f8bc, 0x1f8bf],
  [0x1f8c2, 0x1f8cf],
  [0x1f8d9, 0x1f8ff],
  [0x1f90c, 0x1f93a],
  [0x1f93c, 0x1f945],
  [0x1f947, 0x1f9ff],
  [0x1fa58, 0x1fa5f],
  [0x1fa6e, 0x1faff],
  [0x1fc00, 0x1fffd],
];

function inRanges(code: number, ranges: readonly (readonly [number, number])[]): boolean {
  let lo = 0;
  let hi = ranges.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const [start, end] = ranges[mid];
    if (code < start) hi = mid - 1;
    else if (code > end) lo = mid + 1;
    else return true;
  }
  return false;
}

function isUnpairedSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdfff;
}

function isForbiddenUnseenAlways(code: number): boolean {
  return isUnpairedSurrogate(code) || inRanges(code, FORBIDDEN_UNSEEN_ALWAYS_RANGES);
}

function isConditionalJoinerOrVs(code: number): boolean {
  return code === 0x200c || code === 0x200d || code === 0xfe0e || code === 0xfe0f;
}

function isAllowedJoinerOrVsPredecessor(code: number): boolean {
  return inRanges(code, ALLOWED_JOINER_OR_VS_PREDECESSOR_RANGES);
}

function hasUnsafeControlOrInvisible(text: string, allowConditionalJoiners = true): boolean {
  let prevCode: number | null = null;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (isForbiddenUnseenAlways(code)) return true;
    if (isConditionalJoinerOrVs(code)) {
      if (
        !allowConditionalJoiners ||
        prevCode === null ||
        !isAllowedJoinerOrVsPredecessor(prevCode)
      ) {
        return true;
      }
    }
    prevCode = code;
  }
  return false;
}

function sanitizeTitleScalars(text: string): string {
  let out = "";
  let prevCode: number | null = null;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    const unsafe =
      isForbiddenUnseenAlways(code) ||
      (isConditionalJoinerOrVs(code) &&
        (prevCode === null || !isAllowedJoinerOrVsPredecessor(prevCode)));
    if (unsafe) {
      out += "\uFFFD";
      prevCode = 0xfffd;
    } else {
      out += ch;
      prevCode = code;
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

/** A title holds no `"` and a link no `)`: where the line ends is certain, whatever follows it. */
const SAID = /^About "([^"\r\n]+)" \(([^()\s\r\n]+)\):[ \t]*(?:\r\n|\n|\r){0,2}/;

/**
 * A sent message taken apart again, so a conversation shows its subject as a line of its own.
 * Matches only line 1 at byte 0, requiring a canonical node link and a clean single-line title
 * (`1..=120` Unicode scalars and `<= 480` UTF-8 bytes, without invisible controls or nested
 * Keeper URIs). What follows the colon is the message, on the same line or below: T3 Code cuts the
 * blank line off a draft that ends with it, and the person writes on right behind the colon.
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
