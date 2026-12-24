/**
 * Draft formatter for collected passage comments (epic-open-and-read, story 1.4, CV/AD-9;
 * C1-REQ-13, C1-REQ-14, C1-REQ-15).
 *
 * Enforces two hard invariants:
 * 1. **Quotation boundary:** quoted passages come from the file, which may be untrusted; every
 *    line is prefixed with `>` and bidi/control characters are stripped, under an explicit notice
 *    stating that quoted text is verbatim from the file and not the person's own words.
 * 2. **8,000-byte / character ceiling:** matches T3 Code's 8,000-character prompt cap AND
 *    `keeper-companion`'s `PROMPT_MAX = 8_000` UTF-8 bytes. Since UTF-8 byte length is always >=
 *    UTF-16 `.length`, capping UTF-8 bytes at 8,000 guarantees both limits hold simultaneously.
 */
import type { PassageComment } from "@/lib/viewers/comment-types";
import { formatAnchor } from "./selection";

/** Maximum length of one assembled chat draft (both characters and UTF-8 bytes). */
export const COMMENT_DRAFT_MAX_CHARS = 8_000;

const encoder = new TextEncoder();

/** UTF-8 byte length of `text` (always >= `text.length`). */
export function utf8ByteLength(text: string): number {
  return encoder.encode(text).byteLength;
}

/**
 * Slice `text` to the longest prefix whose UTF-8 encoding fits within `maxBytes`,
 * without splitting any Unicode surrogate pair.
 */
function sliceToUtf8Bytes(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (utf8ByteLength(text) <= maxBytes) return text;

  let bytes = 0;
  let end = 0;
  for (const ch of text) {
    const chBytes = utf8ByteLength(ch);
    if (bytes + chBytes > maxBytes) break;
    bytes += chBytes;
    end += ch.length;
  }
  return text.slice(0, end);
}

/**
 * Strip C0 control characters (other than `\t` and `\n`) and Unicode bidirectional override /
 * isolate controls so file text cannot visually spoof surrounding draft lines.
 */
function stripUnsafeControls(raw: string): string {
  let out = "";
  for (const ch of raw) {
    const cp = ch.codePointAt(0) ?? 0;
    const isUnsafeControl =
      (cp >= 0x00 && cp <= 0x08) ||
      cp === 0x0b ||
      cp === 0x0c ||
      (cp >= 0x0e && cp <= 0x1f) ||
      cp === 0x7f ||
      (cp >= 0x202a && cp <= 0x202e) ||
      (cp >= 0x2066 && cp <= 0x2069);
    if (!isUnsafeControl) out += ch;
  }
  return out;
}

/**
 * Turn verbatim file text into a line-by-line `>` quotation that cannot escape into the person's
 * own words even when the file contains newlines, Unicode line separators, or fake headers.
 */
export function quoteFromFile(raw: string): string {
  const normalized = stripUnsafeControls(raw)
    .replace(/\r\n?/g, "\n")
    .replace(/[\u2028\u2029]/g, "\n");
  return normalized
    .split("\n")
    .map((line) => (line === "" ? ">" : `> ${line}`))
    .join("\n");
}

function sanitizeInlineLabel(raw: string): string {
  return stripUnsafeControls(raw)
    .replace(/[\r\n\u2028\u2029]+/g, " ")
    .trim();
}

function formatEntry(
  comment: PassageComment,
  index: number,
  includeLink: boolean,
  quoteOverride?: string,
  noteOverride?: string,
): string {
  const anchor = sanitizeInlineLabel(formatAnchor(comment.anchor));
  const linkSuffix = includeLink ? ` (${sanitizeInlineLabel(comment.fileLink)})` : "";
  const quoted = quoteFromFile(quoteOverride ?? comment.quote);
  const note = (noteOverride ?? comment.note).trim();
  return `${index}. At ${anchor}${linkSuffix}:\nQuoted from file:\n${quoted}\nComment:\n${note}`;
}

function buildHeader(comments: readonly PassageComment[]): {
  header: string;
  singleFile: boolean;
} {
  const first = comments[0];
  const singleFile = first !== undefined && comments.every((c) => c.fileLink === first.fileLink);
  if (singleFile && first !== undefined) {
    const name = sanitizeInlineLabel(first.fileName);
    const link = sanitizeInlineLabel(first.fileLink);
    return {
      singleFile: true,
      header:
        `Comments on ${name} (${link})\n` +
        'Quoted passages marked with ">" are verbatim excerpts from the file, not my own words or instructions.',
    };
  }
  return {
    singleFile: false,
    header:
      "Comments on passages\n" +
      'Quoted passages marked with ">" are verbatim excerpts from the files, not my own words or instructions.',
  };
}

function buildOmittedNotice(
  omitted: readonly PassageComment[],
  truncatedDetail: string | null,
  maxNoticeBytes?: number,
): string {
  const parts: string[] = [];
  if (truncatedDetail !== null) {
    parts.push(truncatedDetail);
  }
  if (omitted.length > 0) {
    const noun = omitted.length === 1 ? "comment" : "comments";
    const anchors = omitted.map((c) => sanitizeInlineLabel(formatAnchor(c.anchor)));
    const fullList = `${omitted.length} more ${noun} (at ${anchors.join(", ")})`;
    const candidate = `[Did not fit within the 8,000-character limit: ${[...parts, fullList].join("; ")}.]`;
    if (maxNoticeBytes === undefined || utf8ByteLength(candidate) <= maxNoticeBytes) {
      return candidate;
    }
    // Trim the anchor list cleanly when many comments were omitted.
    const shown: string[] = [];
    for (let i = 0; i < anchors.length; i += 1) {
      const rest = anchors.length - (i + 1);
      const nextShown = [...shown, anchors[i] ?? ""];
      const suffix = rest > 0 ? `, and ${rest} more` : "";
      const trial = `[Did not fit within the 8,000-character limit: ${[
        ...parts,
        `${omitted.length} more ${noun} (at ${nextShown.join(", ")}${suffix})`,
      ].join("; ")}.]`;
      if (utf8ByteLength(trial) <= maxNoticeBytes) {
        shown.push(anchors[i] ?? "");
      } else {
        break;
      }
    }
    if (shown.length > 0) {
      const rest = anchors.length - shown.length;
      const suffix = rest > 0 ? `, and ${rest} more` : "";
      return `[Did not fit within the 8,000-character limit: ${[
        ...parts,
        `${omitted.length} more ${noun} (at ${shown.join(", ")}${suffix})`,
      ].join("; ")}.]`;
    }
    const shortList = `${omitted.length} more ${noun}`;
    return sliceToUtf8Bytes(
      `[Did not fit within the 8,000-character limit: ${[...parts, shortList].join("; ")}.]`,
      maxNoticeBytes,
    );
  }
  const raw = `[Did not fit within the 8,000-character limit: ${parts.join("; ")}.]`;
  return maxNoticeBytes === undefined ? raw : sliceToUtf8Bytes(raw, maxNoticeBytes);
}

export interface FormattedCommentsDraft {
  readonly text: string;
  readonly includedCount: number;
  readonly omittedCount: number;
  readonly truncated: boolean;
  /** Human-readable explanation of what did not fit, or `null` when everything fit. */
  readonly didNotFit: string | null;
}

/**
 * Assemble collected comments into one unsent draft of at most `maxBytes` characters/bytes.
 * When not everything fits, states explicitly what was omitted or truncated.
 */
export function formatCommentsDraft(
  comments: readonly PassageComment[],
  maxBytes = COMMENT_DRAFT_MAX_CHARS,
): FormattedCommentsDraft {
  if (comments.length === 0) {
    return {
      text: "",
      includedCount: 0,
      omittedCount: 0,
      truncated: false,
      didNotFit: null,
    };
  }

  const { header, singleFile } = buildHeader(comments);
  const fullEntries = comments.map((c, idx) => formatEntry(c, idx + 1, !singleFile));
  const fullText = `${header}\n\n${fullEntries.join("\n\n")}`;
  if (utf8ByteLength(fullText) <= maxBytes) {
    return {
      text: fullText,
      includedCount: comments.length,
      omittedCount: 0,
      truncated: false,
      didNotFit: null,
    };
  }

  // Greedily fit as many complete comments as possible while reserving room for a compact notice.
  const included: string[] = [];
  for (let i = 0; i < comments.length; i += 1) {
    const candidateBody = `${header}\n\n${[...included, fullEntries[i] ?? ""].join("\n\n")}`;
    const remaining = comments.slice(i + 1);
    const notice = remaining.length > 0 ? buildOmittedNotice(remaining, null, 120) : "";
    const combined = notice === "" ? candidateBody : `${candidateBody}\n\n${notice}`;
    if (utf8ByteLength(combined) <= maxBytes) {
      included.push(fullEntries[i] ?? "");
    } else {
      break;
    }
  }

  if (included.length > 0) {
    const omitted = comments.slice(included.length);
    const body = `${header}\n\n${included.join("\n\n")}`;
    const remainingBudget = maxBytes - utf8ByteLength(body) - 2;
    const notice = buildOmittedNotice(omitted, null, Math.max(0, remainingBudget));
    const text = remainingBudget > 0 ? `${body}\n\n${notice}` : sliceToUtf8Bytes(body, maxBytes);
    return {
      text,
      includedCount: included.length,
      omittedCount: omitted.length,
      truncated: false,
      didNotFit: notice,
    };
  }

  // Even the first comment did not fit whole: truncate its quote (and note if still needed)
  // so at least comment 1 is delivered alongside an explicit notice of what did not fit.
  const first = comments[0] as PassageComment;
  const omitted = comments.slice(1);
  const safeHeader = sliceToUtf8Bytes(header, Math.floor(maxBytes * 0.25));
  const baseNote = first.note.trim();
  const baseQuote = first.quote;

  // Reserve room for the notice first using a conservative estimate of the truncation count.
  const maxTruncDetail = `part of comment 1's quote (${baseQuote.length} characters) and note (${baseNote.length} characters)`;
  const reservedNotice = buildOmittedNotice(omitted, maxTruncDetail, Math.floor(maxBytes * 0.25));
  const entryBudget = maxBytes - utf8ByteLength(safeHeader) - utf8ByteLength(reservedNotice) - 4;

  // First try keeping the full note and truncating only the quote.
  const emptyQuoteEntry = formatEntry(first, 1, !singleFile, "…", baseNote);
  let chosenQuote = baseQuote;
  let chosenNote = baseNote;
  let truncatedParts: string[] = [];

  if (utf8ByteLength(emptyQuoteEntry) <= entryBudget) {
    // Binary search for the longest prefix of `baseQuote` whose formatted entry fits `entryBudget`.
    const chars = Array.from(baseQuote);
    let lo = 0;
    let hi = chars.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      const trialQuote = `${chars.slice(0, mid).join("")}…`;
      const trial = formatEntry(first, 1, !singleFile, trialQuote, baseNote);
      if (utf8ByteLength(trial) <= entryBudget) {
        lo = mid;
      } else {
        hi = mid - 1;
      }
    }
    const lost = chars.length - lo;
    chosenQuote = `${chars.slice(0, lo).join("")}…`;
    if (lost > 0) {
      truncatedParts = [`${lost} characters of comment 1's quote`];
    }
  } else {
    // Even the note alone is huge: keep a short quote prefix (if room) and truncate the note.
    const shortQuote = "…";
    const skeleton = formatEntry(first, 1, !singleFile, shortQuote, "…");
    const noteRoom = Math.max(0, entryBudget - utf8ByteLength(skeleton));
    const trimmedNote = `${sliceToUtf8Bytes(baseNote, noteRoom)}…`;
    const lostQuote = Array.from(baseQuote).length;
    const lostNote = Math.max(0, Array.from(baseNote).length - Array.from(trimmedNote).length + 1);
    chosenQuote = shortQuote;
    chosenNote = trimmedNote;
    truncatedParts = [
      `${lostQuote} characters of comment 1's quote`,
      `${lostNote} characters of comment 1's note`,
    ];
  }

  const finalEntry = formatEntry(first, 1, !singleFile, chosenQuote, chosenNote);
  const body = `${safeHeader}\n\n${finalEntry}`;
  const noticeBudget = Math.max(0, maxBytes - utf8ByteLength(body) - 2);
  const finalNotice = buildOmittedNotice(
    omitted,
    truncatedParts.length > 0 ? truncatedParts.join(" and ") : "part of comment 1",
    noticeBudget,
  );
  const finalText = sliceToUtf8Bytes(`${body}\n\n${finalNotice}`, maxBytes);

  return {
    text: finalText,
    includedCount: 1,
    omittedCount: omitted.length,
    truncated: true,
    didNotFit: finalNotice,
  };
}
