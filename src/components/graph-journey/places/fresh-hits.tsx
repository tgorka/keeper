/**
 * What is new in the kept search that stands (epic-journey-places, E06-REQ-31): each new result is
 * marked, and a person who pressed `3 new` sees those three alone, with the rest one press away.
 *
 * It is what was new when the answer came to stand: leaving it makes it known, and nothing loses its
 * mark while a person is still reading.
 */
import { type RefObject, useEffect, useMemo, useState } from "react";
import type { SearchAnswer } from "../use-search";
import type { SavedSearch } from "./contract";
import type { KeptAnswers } from "./kept-search";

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
  /** Narrowing an answer to its new hits comes with the search stone (`SEARCH_ANSWER`). */
  narrow?: (answer: SearchAnswer, links: ReadonlySet<string>) => SearchAnswer,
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
  const shown = useMemo(
    () => (answer === null || !only || narrow === undefined ? answer : narrow(answer, links)),
    [answer, only, links, narrow],
  );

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

export { FreshSwitch } from "./fresh-switch";
