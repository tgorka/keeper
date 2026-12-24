/**
 * How a dropped, pasted, or entered address is classified before it enters the inbox or a stone.
 *
 * Story 4.1 treats every accepted web address — including Google Docs, Sheets, Slides, Forms and
 * Drive URLs — as an ordinary web-page item. Story 4.2 extends {@link classifyAddress} to
 * recognise Google addresses so the owner can choose to follow them or keep a link.
 */
import { keptAddress, oneAddress, programScheme } from "./program";

export type ClassifiedAddress =
  | { kind: "web-page"; address: string; defaultTitle: string }
  | { kind: "program"; address: string; scheme: string; defaultTitle: string };

/**
 * Derive a readable, non-empty fallback title for an address when none was typed (e.g., on drop or
 * paste directly into the inbox). Never reads anything over the network.
 */
export function defaultTitleForAddress(address: string): string {
  try {
    const parsed = new URL(address);
    const host = parsed.hostname.replace(/^www\./i, "");
    const segments = parsed.pathname
      .split("/")
      .map((part) => {
        try {
          return decodeURIComponent(part).trim();
        } catch {
          return part.trim();
        }
      })
      .filter((part) => part !== "" && part !== "edit" && part !== "view");
    const last = segments[segments.length - 1];
    if (host !== "" && last !== undefined) {
      const joined = `${host} — ${last}`;
      return joined.length <= 80 ? joined : `${joined.slice(0, 79)}…`;
    }
    if (host !== "") return host;
  } catch {
    // Non-standard program URL: fall through to plain trimmed text.
  }
  const clean = address.trim();
  return clean.length <= 80 ? clean : `${clean.slice(0, 79)}…`;
}

/**
 * Extract the first usable address from a browser drag-drop `text/uri-list` or `text/plain`
 * payload (ignoring RFC 2483 `#` comment lines).
 */
export function firstDroppedAddress(uriList: string, plainText: string): string | null {
  for (const line of uriList.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed === "" || trimmed.startsWith("#")) continue;
    if (oneAddress(trimmed) !== null) return trimmed;
  }
  const plain = plainText.trim();
  return plain !== "" && oneAddress(plain) !== null ? plain : null;
}

/**
 * Single seam where a dropped, pasted, or entered address is classified before it enters the inbox
 * or a stone.
 *
 * Story 4.2 hooks Google Docs, Sheets, Slides, Forms and Drive recognition here.
 */
export function classifyAddress(raw: string): ClassifiedAddress | null {
  const one = oneAddress(raw);
  if (one === null) return null;
  const address = keptAddress(one);
  const scheme = programScheme(address);
  if (scheme !== null) {
    return {
      kind: "program",
      address,
      scheme,
      defaultTitle: defaultTitleForAddress(address),
    };
  }
  return {
    kind: "web-page",
    address,
    defaultTitle: defaultTitleForAddress(address),
  };
}
