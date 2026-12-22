/**
 * What was asked of the search bar lately, on this device alone (JS/AD-7): at most
 * {@link MOST_RECENT} questions that found something, each with how many, the last one first.
 *
 * In `localStorage`, not in a cookie as the rest of keeper's small memory is: eight questions, some
 * of them queries, do not fit one. A store that is full or refused costs the memory, never a search.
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

function isRecent(value: unknown): value is RecentSearch {
  if (typeof value !== "object" || value === null) return false;
  const { question, found } = value as { question?: { text?: unknown } | null; found?: unknown };
  return typeof found === "number" && typeof question?.text === "string" && question.text !== "";
}

export function readRecent(): RecentSearch[] {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
    if (!Array.isArray(kept)) return [];
    return kept
      .filter(isRecent)
      .slice(0, MOST_RECENT)
      .map(({ question, found }) => ({ question: { ...NO_QUESTION, ...question }, found }));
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
