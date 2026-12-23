/**
 * The atlas card's contract, the page's side (companion E04 S1, CO/AD-14, D-51): the shapes and
 * limits of `show_atlas`'s answer and the few messages keeper's page may send to its host.
 *
 * Its twin is `src-tauri/crates/keeper-cli/src/mcp/atlas/mod.rs`. Both read `card.vectors.json`, so
 * a name, a shape or a limit changed on one side alone fails that side's test. The page imports this
 * file, so it stays free of React, of `@a2ui/*` and of anything that reaches keeper.
 */
import { parseKeeperLink } from "@/lib/links/keeper-link";

/** The page's address and media type. */
export const PAGE_URI = "ui://keeper/atlas/v1";
export const PAGE_MIME = "text/html;profile=mcp-app";

/** The model's tool, whose answer the page draws. */
export const SHOW_ATLAS = "show_atlas";
/** The card's tool, the only one the page may call (E04-REQ-10). */
export const OPEN_IN_ATLAS = "open_in_atlas";

/** The version of a card's answer. */
export const CARD_VERSION = 1;

/** The contract's limits. A character is a Unicode scalar value, not a UTF-16 unit. */
export const LIMITS = {
  /** Links one card is asked for. */
  links: 12,
  /** Bytes of a link. */
  link_bytes: 400,
  /** Members a collection shown alone lists. */
  members: 8,
  /** Characters of a title. */
  title_chars: 120,
  /** Characters of a path step; of a kind and a date too. */
  label_chars: 60,
  /**
   * Bytes of an answer, as compact JSON. To fit, keeper cuts paths, then members, then titles; then a
   * time is only its day, then there is no date, and last a kind is empty. It never drops a stone.
   */
  answer_bytes: 7_000,
  /** Milliseconds since 1970 of the latest time: the last one a `Date` can show. */
  latest_ms: 8_640_000_000_000_000,
  /** Bytes of the built page. */
  page_bytes: 64 * 1024,
} as const;

/** One member in a collection's list. */
export interface CardMember {
  link: string;
  kind: string;
  title: string;
}

/** A stone keeper shows. Every text is keeper's own and is drawn as text only. */
export interface ShownStone {
  state: "shown";
  link: string;
  /** Whole, or empty where a label or the answer's bytes left no room. */
  kind: string;
  title: string;
  /** The titles from the domain's root to the stone, itself not included. */
  path: string[];
  date?: string;
  /** A collection's members that are not collections. */
  entries?: number;
  /** A collection's members that are collections. */
  collections?: number;
  /** A collection's first members, when it is the card's only stone. */
  members?: CardMember[];
  /** How many members there are beyond `members`. */
  more?: number;
}

/** A link keeper cannot show, with no cause; `link` is empty when it was no node link. */
export interface UnavailableStone {
  state: "unavailable";
  link: string;
}

export type CardStone = ShownStone | UnavailableStone;

/** `show_atlas`'s answer: a dated record that is never read again. */
export interface AtlasCard {
  v: typeof CARD_VERSION;
  /** When keeper read the facts, in milliseconds since 1970. */
  as_of_ms: number;
  /** One stone for each link, in the agent's order. */
  stones: CardStone[];
}

const byteLength = (text: string) => new TextEncoder().encode(text).length;

type Fields = Record<string, unknown>;

function isFields(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Whether `value` has every field of `required` and none beyond `optional`. */
function hasOnly(value: Fields, required: readonly string[], optional: readonly string[] = []) {
  return (
    required.every((field) => value[field] !== undefined) &&
    Object.keys(value).every((field) => required.includes(field) || optional.includes(field))
  );
}

/**
 * What no text of a card holds: a control character, a line or paragraph separator, or a character
 * that turns the direction of the text (`is_plain` in Rust).
 */
const NOT_PLAIN = /[\p{Cc}\u061C\u200E\u200F\u2028-\u202E\u2066-\u2069]/u;

function isText(value: unknown, chars: number): value is string {
  return typeof value === "string" && [...value].length <= chars && !NOT_PLAIN.test(value);
}

/** A whole number from 0 to `most`. */
function isWhole(value: unknown, most: number): value is number {
  return Number.isInteger(value) && (value as number) >= 0 && (value as number) <= most;
}

/** A count is a `u32` in keeper. */
const isCount = (value: unknown) => isWhole(value, 0xffff_ffff);

/** Whether `link` is a node link a card takes, in keeper's one grammar. */
export function isNodeLink(link: unknown): link is string {
  return (
    typeof link === "string" &&
    byteLength(link) <= LIMITS.link_bytes &&
    parseKeeperLink(link)?.kind === "node"
  );
}

function isNamed(value: Fields): boolean {
  return (
    isNodeLink(value.link) &&
    isText(value.kind, LIMITS.label_chars) &&
    isText(value.title, LIMITS.title_chars)
  );
}

function isMember(value: unknown): value is CardMember {
  return isFields(value) && hasOnly(value, ["link", "kind", "title"]) && isNamed(value);
}

function isShown(value: Fields, alone: boolean): boolean {
  const { path, date, entries, collections, members, more } = value;
  return (
    hasOnly(
      value,
      ["state", "link", "kind", "title", "path"],
      ["date", "entries", "collections", "members", "more"],
    ) &&
    isNamed(value) &&
    Array.isArray(path) &&
    path.every((step) => isText(step, LIMITS.label_chars)) &&
    (date === undefined || isText(date, LIMITS.label_chars)) &&
    (entries === undefined || isCount(entries)) &&
    (collections === undefined || isCount(collections)) &&
    (members === undefined
      ? more === undefined
      : alone &&
        Array.isArray(members) &&
        members.length <= LIMITS.members &&
        members.every(isMember)) &&
    (more === undefined || isCount(more))
  );
}

function isStone(value: unknown, alone: boolean): value is CardStone {
  if (!isFields(value)) return false;
  if (value.state === "shown") return isShown(value, alone);
  return (
    value.state === "unavailable" &&
    hasOnly(value, ["state", "link"]) &&
    (value.link === "" || isNodeLink(value.link))
  );
}

/**
 * A tool result's `structuredContent` as a card, or `null` for anything the contract does not allow:
 * the page then draws nothing of it.
 */
export function readCard(value: unknown): AtlasCard | null {
  if (!isFields(value) || !hasOnly(value, ["v", "as_of_ms", "stones"])) return null;
  const { v, as_of_ms, stones } = value;
  if (v !== CARD_VERSION || !isWhole(as_of_ms, LIMITS.latest_ms) || !Array.isArray(stones))
    return null;
  if (stones.length === 0 || stones.length > LIMITS.links) return null;
  if (!stones.every((stone) => isStone(stone, stones.length === 1))) return null;
  if (byteLength(JSON.stringify(value)) > LIMITS.answer_bytes) return null;
  return value as unknown as AtlasCard;
}

/** The MCP Apps revision the page speaks (`ui/initialize`). */
export const PROTOCOL_VERSION = "2026-01-26";

/** Every method the page may send its host. It sends no other: no message, link, file or read. */
export const PAGE_METHODS = [
  "ui/initialize",
  "ui/notifications/initialized",
  "ui/notifications/size-changed",
  "ui/update-model-context",
  "tools/call",
] as const;

/** The stones picked so far, as the agent reads them with the person's next message. */
export interface PickedContext {
  structuredContent?: { keeper_picked: string[] };
}

/** What the page may post to its host, each inside `{jsonrpc: "2.0", …}`. */
export type PageMessage =
  | {
      id: number;
      method: "ui/initialize";
      params: {
        protocolVersion: typeof PROTOCOL_VERSION;
        appInfo: { name: string; version: string };
        appCapabilities: Record<string, never>;
      };
    }
  | { method: "ui/notifications/initialized" }
  | { method: "ui/notifications/size-changed"; params: { height: number } }
  | { id: number; method: "ui/update-model-context"; params: PickedContext }
  | {
      id: number;
      method: "tools/call";
      params: { name: typeof OPEN_IN_ATLAS; arguments: { link: string } };
    }
  /**
   * The answer to the host's own `ui/resource-teardown`, the one request the page answers: a host
   * waits for it before it takes the frame away (T3 0.1.17 up to 2 s). It says nothing.
   */
  | { id: string | number; result: Record<string, never> };

/**
 * `ui/update-model-context`'s params for `links`, each update replacing the one before. With no link
 * there is no content at all: that is how a host clears it, while an empty list would be kept and
 * told to the agent.
 */
export function pickedContext(links: readonly string[]): PickedContext {
  return links.length === 0 ? {} : { structuredContent: { keeper_picked: [...links] } };
}
