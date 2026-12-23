/**
 * What is new in the kept search that stands (epic-journey-places, E06-REQ-31): each new result is
 * marked, and a person who pressed `3 new` sees those three alone, with the rest one press away.
 *
 * It is what was new when the answer came to stand: leaving it makes it known, and nothing loses its
 * mark while a person is still reading.
 */
import { type RefObject, useEffect, useMemo, useState } from "react";
import type { SearchHit } from "../atlas";
import type { SearchAnswer } from "../use-search";
import type { SavedSearch } from "./contract";
import { type KeptAnswers, linkOf } from "./kept-search";

export interface FreshHits {
  /** The answer as it is to be shown: whole, or its new results alone. */
  shown: SearchAnswer | null;
  links: ReadonlySet<string>;
  /** How many there are, and whether they are shown alone. */
  count: number;
  only: boolean;
  setOnly(only: boolean): void;
}

const NONE: ReadonlySet<string> = new Set();
const isThere = (hit: SearchHit | null): hit is SearchHit => hit !== null;

interface Held {
  id: string;
  links: ReadonlySet<string>;
  only: boolean;
}

export function useFreshHits(
  answer: SearchAnswer | null,
  kept: SavedSearch | null,
  answers: KeptAnswers,
  loadMore: () => void,
  /** The person pressed what counts the new ones: the next answer shows them alone. */
  wanted: RefObject<boolean>,
): FreshHits {
  const [held, setHeld] = useState<Held | null>(null);
  const keptId = kept?.id ?? null;
  // What everywhere holds, in the place of a folder that is gone, is not new in the search.
  const id = answer?.gone == null ? keptId : null;
  const news = id === null ? undefined : answers[id]?.fresh;
  if (id !== (held?.id ?? null)) {
    const links = new Set(news);
    setHeld(id === null ? null : { id, links, only: wanted.current && links.size > 0 });
  }
  useEffect(() => {
    if (keptId !== null) wanted.current = false;
  }, [keptId, wanted]);

  // What arrived while it stands is new too.
  const links = useMemo(
    () => (held === null ? NONE : new Set([...held.links, ...(news ?? [])])),
    [held, news],
  );
  const only = held?.only === true;
  const shown = useMemo(() => {
    if (answer === null || !only) return answer;
    const isNew = (hit: SearchHit | null) => hit !== null && links.has(linkOf(hit) ?? "");
    // A row of a table is new with any thing in it that is, and all in it can be opened.
    const table = answer.table?.map((part) => ({
      ...part,
      rows: part.rows.filter((row) => row.some((cell) => cell.hits.some(isNew))),
    }));
    const hits =
      table === undefined
        ? answer.hits.filter(isNew)
        : table.flatMap(({ rows }) => rows.flat().flatMap((cell) => cell.hits.filter(isThere)));
    return {
      ...answer,
      hits,
      about: table === undefined ? hits : hits.filter(isNew),
      table: table?.filter(({ rows }) => rows.length > 0) ?? null,
      // A table counts its rows, and one new node may stand in several. Of a drive that is still
      // searched there is none to see yet.
      count:
        table?.reduce((sum, { rows }) => sum + rows.length, 0) ??
        (answer.slow.length > 0 ? hits.length : links.size),
      drives: [...new Set(hits.map(({ drive }) => drive.domain))],
      more: false,
      rest: false,
    };
  }, [answer, only, links]);

  // A new one may be on a page not read yet.
  const missing = only && shown !== null && shown.hits.length < links.size && answer?.more === true;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each page read may still lack one.
  useEffect(() => {
    if (missing) loadMore();
  }, [missing, answer, loadMore]);

  return {
    shown,
    links,
    count: links.size,
    only,
    setOnly: (next) => setHeld((now) => (now === null ? now : { ...now, only: next })),
  };
}

/** `New 3` or `All 24`, at the head of the answer. */
export function FreshSwitch({ fresh, all }: { fresh: FreshHits; all: number }) {
  const options = [
    { only: true, label: `New ${fresh.count}` },
    { only: false, label: `All ${all}` },
  ];
  return (
    <div
      role="radiogroup"
      aria-label="Show"
      className="place-stone-choice place-stone-choice-joined"
      onKeyDown={(event) => {
        if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) return;
        event.preventDefault();
        event.stopPropagation();
        fresh.setOnly(!fresh.only);
        const [first, last] = event.currentTarget.querySelectorAll<HTMLElement>('[role="radio"]');
        (fresh.only ? last : first)?.focus();
      }}
    >
      {options.map(({ only, label }) => (
        // biome-ignore lint/a11y/useSemanticElements: the look of the other switches of a stone.
        <button
          key={label}
          type="button"
          role="radio"
          aria-checked={fresh.only === only}
          tabIndex={fresh.only === only ? 0 : -1}
          className="place-stone-choice-option"
          onClick={() => fresh.setOnly(only)}
        >
          <span className="place-stone-choice-name">{label}</span>
        </button>
      ))}
    </div>
  );
}
