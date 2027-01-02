/**
 * What was asked of the search bar lately, on this device alone (JS/AD-7): at most
 * {@link MOST_RECENT} questions that found something, each with how many, the last one first.
 *
 * In `localStorage`, not in a cookie as the rest of keeper's small memory is: eight questions, some
 * of them queries, do not fit one. A store that is full or refused costs the memory, never a search.
 * What is read there may be another keeper's, or anything: only a whole question is one.
 */
import { NO_QUESTION, type SearchQuestion } from "./search-question";

export const MOST_RECENT = 8;
export const RECENT_KEY = "keeper.river.recent-searches";
/** The query that was written and not emptied, run or not. */
export const QUERY_KEY = "keeper.river.query";

export interface RecentSearch {
  question: SearchQuestion;
  found: number;
}

const normalised = (q: SearchQuestion): SearchQuestion => ({
  ...NO_QUESTION,
  ...q,
  excludedTags: q.excludedTags ?? [],
});

const same = (a: SearchQuestion, b: SearchQuestion): boolean =>
  JSON.stringify(normalised(a)) === JSON.stringify(normalised(b));

type Is = (value: unknown) => boolean;
const isText: Is = (value) => typeof value === "string";
const isOneOf =
  (...all: unknown[]): Is =>
  (value) =>
    all.includes(value);
const isListOf =
  (is: Is): Is =>
  (value) =>
    Array.isArray(value) && value.every(is);
const orNull =
  (is: Is): Is =>
  (value) =>
    value === null || is(value);

const isUnder: Is = (value) => {
  if (typeof value !== "object" || value === null) return false;
  const { id, title, drives } = value as Record<string, unknown>;
  return isText(id) && isText(title) && (drives === undefined || isListOf(isText)(drives));
};

/** What each field of a question is; one that is not there yet is `NO_QUESTION`'s. */
const FIELDS: Record<keyof SearchQuestion, Is> = {
  text: (value) => typeof value === "string" && value.trim() !== "",
  how: isOneOf("best", "words", "meaning", "cypher"),
  sentence: orNull(isText),
  drives: orNull((value) => isListOf(isText)(value) && (value as unknown[]).length > 0),
  under: orNull(isUnder),
  kind: isOneOf(null, "Collection", "Resource"),
  priorities: isListOf(isOneOf("high", "normal", "low")),
  tags: isListOf(isText),
  excludedTags: (value) => value === undefined || isListOf(isText)(value),
  properties: isListOf(isText),
  literal: (value) => value === undefined || typeof value === "boolean",
};

/** The search `value` is, with nothing in it that is no part of one; `null` when it is none. */
function recentOf(value: unknown): RecentSearch | null {
  if (typeof value !== "object" || value === null) return null;
  const { question, found } = value as { question?: unknown; found?: unknown };
  if (typeof found !== "number" || !Number.isInteger(found) || found < 0) return null;
  if (typeof question !== "object" || question === null) return null;
  const all: Record<string, unknown> = { ...NO_QUESTION, ...question };
  const fields = Object.entries(FIELDS);
  if (!fields.every(([field, is]) => is(all[field]))) return null;
  const whole = Object.fromEntries(fields.map(([field]) => [field, all[field]]));
  return { question: whole as unknown as SearchQuestion, found };
}

let cachedRecent: { raw: string | null; items: readonly RecentSearch[] } | null = null;

export function readRecent(): readonly RecentSearch[] {
  try {
    const raw = localStorage.getItem(RECENT_KEY);
    if (cachedRecent !== null && cachedRecent.raw === raw) return cachedRecent.items;
    const kept: unknown = JSON.parse(raw ?? "[]");
    const items = Object.freeze(
      Array.isArray(kept) ? kept.flatMap((one) => recentOf(one) ?? []).slice(0, MOST_RECENT) : [],
    );
    cachedRecent = { raw, items };
    return items;
  } catch {
    return [];
  }
}

/** `recent` with `question` first; asked again, it moves up and says what it found now. */
export function withRecent(
  recent: readonly RecentSearch[],
  question: SearchQuestion,
  found: number,
): readonly RecentSearch[] {
  const q = normalised(question);
  if (recent[0]?.found === found && same(recent[0].question, q)) return recent;
  return [{ question: q, found }, ...recent.filter((one) => !same(one.question, q))].slice(
    0,
    MOST_RECENT,
  );
}

/** The query left in the River when it was last closed, asked of nowhere in particular. */
export function readQuery(): SearchQuestion | null {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(QUERY_KEY) ?? "null");
    const { text, sentence, how } = recentOf({ question: kept, found: 0 })?.question ?? NO_QUESTION;
    return how === "cypher" ? { ...NO_QUESTION, how, text, sentence } : null;
  } catch {
    return null;
  }
}

export function keepQuery(query: SearchQuestion | null): void {
  try {
    localStorage.setItem(QUERY_KEY, JSON.stringify(query));
  } catch {
    // It is still in the bar, until the River is closed.
  }
}

export function keepRecent(recent: readonly RecentSearch[]): readonly RecentSearch[] {
  const items = Object.freeze(recent.flatMap((one) => recentOf(one) ?? []).slice(0, MOST_RECENT));
  try {
    const raw = JSON.stringify(items);
    localStorage.setItem(RECENT_KEY, raw);
    cachedRecent = { raw, items };
  } catch {
    // The person keeps their search; only its place under Recent is lost.
  }
  return items;
}
