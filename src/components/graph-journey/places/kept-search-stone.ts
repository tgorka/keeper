/**
 * Naming, creating and reading kept searches on a stone (`FEATURE_STONE`, `SEARCH_ANSWER`,
 * `SAVED_INSPECTOR`, `WAYS_BACK`): kept separate from `kept-search.ts` so opening the map never
 * loads what only a stone or search answer uses.
 */
import type { Atlas } from "../atlas";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import { askable, type SearchAnswer } from "../use-search";
import type { SavedSearch } from "./contract";
import {
  askedBy,
  type KeptAnswer,
  linksIn,
  mayLack,
  mute,
  reach,
  UNREAD,
  unfinished,
} from "./kept-search";

/** The most characters of a name. */
export const NAME_MOST = 80;

/** The one drive `question` asks, as `driveKey` wrote it: the server, then the domain. */
export function oneDriveOf({ drives }: SearchQuestion): { domain: string; server: string } | null {
  const [key, ...others] = drives ?? [];
  if (key === undefined || others.length > 0) return null;
  const at = key.lastIndexOf(" ");
  return { server: key.slice(0, at), domain: key.slice(at + 1) };
}

/**
 * The id a search of `question` is kept under. Made of the question (FNV-1a), so keeping it twice,
 * in two windows or by a double press, keeps one.
 */
export function searchId(question: SearchQuestion): string {
  let hash = 0xcbf29ce484222325n;
  for (const byte of new TextEncoder().encode(askedBy(question))) {
    hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  }
  return `search-${hash.toString(16).padStart(16, "0")}`;
}

/** `text` on one line, cut where a name ends. */
function shortened(text: string): string {
  const letters = [...text.replace(/\s+/g, " ").trim()];
  if (letters.length <= NAME_MOST) return letters.join("");
  return `${letters
    .slice(0, NAME_MOST - 1)
    .join("")
    .trimEnd()}…`;
}

/** What a search of `question` is called until the person says otherwise. */
export function nameOf({ how, text, sentence }: SearchQuestion): string {
  if (how !== "cypher") return shortened(text);
  return shortened(sentence?.trim() || text.trim().split("\n", 1)[0]);
}

/** The search to keep for `question`; nobody has looked at it yet. */
export function newSearch(question: SearchQuestion, name = ""): SavedSearch {
  const asked = askable({ ...NO_QUESTION, ...question });
  return {
    id: searchId(asked),
    name: shortened(name) || nameOf(asked),
    question: asked,
    savedAtMs: Date.now(),
    known: null,
  };
}

/**
 * What the answer on the search stone says of the kept search it is of, as asking for it here would;
 * `null` when it is not whole. The person sees it, and it may be newer than the last asking.
 */
export function readOnStone(
  atlas: Atlas,
  answer: SearchAnswer,
  hidden: readonly string[],
): KeptAnswer | null {
  const { question, status, count, partial, problem, slow } = answer;
  if (answer.gone !== null) return { ...UNREAD, status: "gone" };
  if (status !== "ready" || partial !== null || problem !== null || slow.length > 0) return null;
  if (unfinished(question, answer)) return null;
  return {
    status,
    count,
    more: answer.rest || answer.beyond || mayLack(answer),
    links: [...new Set(linksIn(answer))],
    fresh: [],
    silent: [...mute(answer), ...reach(atlas, question, hidden).out],
  };
}
