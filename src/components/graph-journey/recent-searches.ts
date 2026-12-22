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

export interface RecentSearch {
  question: SearchQuestion;
  found: number;
}

const same = (a: SearchQuestion, b: SearchQuestion): boolean =>
  JSON.stringify({ ...NO_QUESTION, ...a }) === JSON.stringify({ ...NO_QUESTION, ...b });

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
  properties: isListOf(isText),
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

export function readRecent(): RecentSearch[] {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
    if (!Array.isArray(kept)) return [];
    return kept.flatMap((one) => recentOf(one) ?? []).slice(0, MOST_RECENT);
  } catch {
    return [];
  }
}

/** `recent` with `question` first; asked again, it moves up and says what it found now. */
export function withRecent(
  recent: readonly RecentSearch[],
  question: SearchQuestion,
  found: number,
): RecentSearch[] {
  return [{ question, found }, ...recent.filter((one) => !same(one.question, question))].slice(
    0,
    MOST_RECENT,
  );
}

export function keepRecent(recent: readonly RecentSearch[]): void {
  try {
    localStorage.setItem(RECENT_KEY, JSON.stringify(recent));
  } catch {
    // The person keeps their search; only its place under Recent is lost.
  }
}
