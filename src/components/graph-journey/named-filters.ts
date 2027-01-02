/**
 * Named filter chips and placeholder summaries for a {@link SearchQuestion} (E05-REQ-02).
 * Kept out of the eager river chunk so only press-loaded search chips, answer stones, and saved
 * surfaces pull it in (`check:journey-chunks`).
 */
import type { DomainVm } from "@/lib/core/gen/operations";
import { domainOf, driveKey } from "./atlas";
import { KINDS } from "./find-words";
import { PRIORITY_LABEL } from "./layout";
import type { SearchQuestion } from "./search-question";

/** One filter that is on: what it is called, and the question without it. */
export interface NamedFilter {
  key: string;
  label: string;
  excluded?: boolean;
  without: SearchQuestion;
}

/** Every filter on `question`, each with its name (E05-REQ-02). */
export function namedFilters(question: SearchQuestion, drives: readonly DomainVm[]): NamedFilter[] {
  const { drives: named, under, kind, priorities, tags, properties } = question;
  const excludedTags = question.excludedTags ?? [];
  const out: NamedFilter[] = [];
  // Those of the map, all of them, narrow nothing.
  if (
    named !== null &&
    (named.length !== drives.length || !drives.every((drive) => named.includes(driveKey(drive))))
  ) {
    out.push({
      key: "drives",
      label: `Only in ${named.map(domainOf).join(" and ")}`,
      without: { ...question, drives: null },
    });
  }
  if (under !== null) {
    out.push({
      key: "under",
      label: `Only under ${under.title}`,
      without: { ...question, under: null },
    });
  }
  if (kind !== null) {
    out.push({
      key: kind,
      label: KINDS.find(({ id }) => id === kind)?.label ?? kind,
      without: { ...question, kind: null },
    });
  }
  for (const band of priorities) {
    out.push({
      key: band,
      label: PRIORITY_LABEL[band],
      without: { ...question, priorities: priorities.filter((one) => one !== band) },
    });
  }
  for (const tag of tags) {
    out.push({
      key: `#${tag}`,
      label: `#${tag}`,
      without: { ...question, tags: tags.filter((one) => one !== tag) },
    });
  }
  for (const tag of excludedTags) {
    out.push({
      key: `-#${tag}`,
      label: `−#${tag}`,
      excluded: true,
      without: { ...question, excludedTags: excludedTags.filter((one) => one !== tag) },
    });
  }
  for (const pair of properties) {
    out.push({
      key: pair,
      label: pair,
      without: { ...question, properties: properties.filter((one) => one !== pair) },
    });
  }
  return out;
}

/** What narrows `question`, in words that go on from “Search”; `null` when nothing does. */
export function limits(question: SearchQuestion, drives: readonly DomainVm[]): string | null {
  const named = namedFilters(question, drives).map(({ label }) => label);
  return named.length === 0 ? null : named.join(", ").replace(/^Only/, "only");
}
