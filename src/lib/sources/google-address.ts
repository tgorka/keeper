/**
 * Pure recognition of Google Docs, Sheets, Slides, Forms and Drive addresses (Story 4.2,
 * C4-REQ-06). An address is treated strictly as data: nothing is fetched over the network.
 *
 * Recognised IDs match the connections contract (`keeper-settings-api/src/connections.rs`):
 * `[A-Za-z0-9_-]{1,128}` for `file:<id>` and `folder:<id>`. Published/responder links that carry
 * no usable Drive file ID (such as `/d/e/2PACX-.../pub` or `/forms/d/e/1FAIpQL.../viewform`)
 * return `null` so they stay ordinary web links.
 */

export type GoogleAddressKind = "file" | "folder";
export type GoogleService = "docs" | "sheets" | "slides" | "forms" | "drive";

export interface GoogleAddress {
  readonly kind: GoogleAddressKind;
  readonly id: string;
  readonly include: `${GoogleAddressKind}:${string}`;
  readonly service: GoogleService;
}

const GOOGLE_ID = /^[A-Za-z0-9_-]{1,128}$/;
const PUBLISHED_TOKEN = /^2PACX-/;
const ACCOUNT_INDEX = /^\d+$/;
const WORKSPACE_DOMAIN = /^[A-Za-z0-9.-]+$/;

const DOCS_SERVICES: Readonly<Record<string, Exclude<GoogleService, "drive">>> = {
  document: "docs",
  spreadsheets: "sheets",
  presentation: "slides",
  forms: "forms",
};

const FOLDER_COLLECTIONS = new Set(["folders", "shared-drives", "team-drives"]);

function validId(raw: string | undefined): string | null {
  if (raw === undefined || !GOOGLE_ID.test(raw) || PUBLISHED_TOKEN.test(raw)) return null;
  return raw;
}

function make(kind: GoogleAddressKind, id: string, service: GoogleService): GoogleAddress {
  return { kind, id, include: `${kind}:${id}`, service };
}

/**
 * Extract a single raw `id` query parameter without tolerating percent-encoding or duplicate `id`
 * keys: a valid Drive ID is plain `[A-Za-z0-9_-]{1,128}`.
 */
function rawQueryId(search: string): string | null {
  if (!search.startsWith("?")) return null;
  let found: string | null = null;
  for (const part of search.slice(1).split("&")) {
    if (part === "") continue;
    const eq = part.indexOf("=");
    if (eq < 0) continue;
    if (part.slice(0, eq) !== "id") continue;
    const value = part.slice(eq + 1);
    if (found !== null) return null;
    found = value;
  }
  return validId(found ?? undefined);
}

/** Drop optional `/u/<n>` or `/a/<workspace-domain>` account prefixes at `index`. */
function skipAccountPrefix(segments: readonly string[], start: number): number {
  let i = start;
  if (
    segments[i] === "a" &&
    segments[i + 1] !== undefined &&
    WORKSPACE_DOMAIN.test(segments[i + 1])
  ) {
    i += 2;
  }
  if (segments[i] === "u" && segments[i + 1] !== undefined && ACCOUNT_INDEX.test(segments[i + 1])) {
    i += 2;
  }
  return i;
}

/** Parse `/d/<id>(/...)` starting at `index`, rejecting published `/d/e/...` paths. */
function parseDocumentId(segments: readonly string[], index: number): string | null {
  if (segments[index] !== "d") return null;
  const candidate = segments[index + 1];
  // `/d/e/<token>/...` is a published-to-web or public Form responder URL with no Drive file ID.
  if (candidate === "e") return null;
  return validId(candidate);
}

function hasControlOrSpace(text: string): boolean {
  if (/\s/.test(text)) return true;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

/**
 * Recognise a Google Docs, Sheets, Slides, Forms or Drive address and return its connection kind
 * (`file` or `folder`) and Drive ID, or `null` for any other, invalid, or published-only address.
 */
export function parseGoogleAddress(raw: string): GoogleAddress | null {
  const trimmed = raw.trim();
  if (trimmed === "" || hasControlOrSpace(trimmed)) return null;

  const head = /^https:\/\/([^/?#\\]+)([/?#].*)?$/i.exec(trimmed);
  if (head === null) return null;
  const authority = head[1];
  // Reject user info (`user@host`, `@host`), ports (`host:443`), or anything other than the two
  // canonical HTTPS Google hosts before handing off to `URL`.
  if (authority.includes("@") || authority.includes(":")) return null;
  const host = authority.toLowerCase();
  if (host !== "docs.google.com" && host !== "drive.google.com") return null;

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (
    parsed.protocol !== "https:" ||
    parsed.username !== "" ||
    parsed.password !== "" ||
    parsed.port !== "" ||
    parsed.hostname.toLowerCase() !== host
  ) {
    return null;
  }

  const rawSegments = parsed.pathname.split("/").slice(1);
  if (rawSegments.length > 0 && rawSegments[rawSegments.length - 1] === "") {
    rawSegments.pop();
  }
  // Empty inner segment (e.g. `//`) is never a valid Google document path.
  if (rawSegments.some((segment) => segment === "")) return null;

  const idx = skipAccountPrefix(rawSegments, 0);
  const headSeg = rawSegments[idx];
  if (headSeg === undefined) return null;

  if (host === "docs.google.com") {
    if (headSeg === "open" && idx === rawSegments.length - 1) {
      const id = rawQueryId(parsed.search);
      return id === null ? null : make("file", id, "drive");
    }
    const service = DOCS_SERVICES[headSeg];
    if (service === undefined) return null;
    const afterService = skipAccountPrefix(rawSegments, idx + 1);
    const id = parseDocumentId(rawSegments, afterService);
    return id === null ? null : make("file", id, service);
  }

  // host === "drive.google.com"
  if (headSeg === "file") {
    const afterFile = skipAccountPrefix(rawSegments, idx + 1);
    const id = parseDocumentId(rawSegments, afterFile);
    return id === null ? null : make("file", id, "drive");
  }
  if (headSeg === "drive") {
    let at = skipAccountPrefix(rawSegments, idx + 1);
    if (rawSegments[at] === "mobile") at += 1;
    const collection = rawSegments[at];
    if (
      collection !== undefined &&
      FOLDER_COLLECTIONS.has(collection) &&
      at + 2 === rawSegments.length
    ) {
      const id = validId(rawSegments[at + 1]);
      return id === null ? null : make("folder", id, "drive");
    }
    return null;
  }
  if ((headSeg === "open" || headSeg === "uc") && idx === rawSegments.length - 1) {
    const id = rawQueryId(parsed.search);
    return id === null ? null : make("file", id, "drive");
  }
  if (headSeg === "folderview" && idx === rawSegments.length - 1) {
    const id = rawQueryId(parsed.search);
    return id === null ? null : make("folder", id, "drive");
  }
  return null;
}

/** Human-readable name for a recognised Google item. */
export function googleAddressLabel(google: GoogleAddress): string {
  switch (google.service) {
    case "docs":
      return "Google Docs document";
    case "sheets":
      return "Google Sheets spreadsheet";
    case "slides":
      return "Google Slides presentation";
    case "forms":
      return "Google Forms form";
    case "drive":
      return google.kind === "folder" ? "Google Drive folder" : "Google Drive file";
  }
}
