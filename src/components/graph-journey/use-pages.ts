/**
 * One question's pages, first to last, for the current stone's list (`use-finder.ts`) and the search
 * bar's answer (`use-search.ts`): all the two share (JS/AD-7).
 *
 * Answers land in order: a first page asked later wins over one asked earlier, and a first page (a
 * new question, a tick, Retry) drops any next page still in flight. One exception, so that an answer
 * slower than its drives change still lands: with `quiet`, a tick lets a reading of the same question
 * finish, and reads again once after it.
 *
 * A first page may be told in part before it lands, when a drive takes long: that part stands as
 * long as nothing else of the question does, and nothing is read after it until the page is whole.
 */
import { startTransition, useCallback, useEffect, useRef, useState } from "react";
import { sentenceOf } from "./core-sentence";

/** One page as an atlas answers it. */
export interface Page<H> {
  hits: H[];
  count: number;
  next: string | null;
  /** The drives that could not answer. */
  failed: readonly string[];
  /** The drives still on their way: what the others found, told before the page itself. */
  slow?: readonly string[];
}

export interface Results<H, P extends Page<H> = Page<H>> {
  status: "idle" | "loading" | "ready" | "failed";
  hits: H[];
  count: number;
  next: string | null;
  error: string | null;
  /** Which drives could not answer, in one sentence, beside the results of the others. */
  partial: string | null;
  /** These are what some drives found: the rest, of these drives, comes by itself. */
  slow: readonly string[];
  /** What these results answer: a later answer for another question is dropped. */
  key: string;
  /** The first page, whole: what else it said. */
  first: P | null;
}

export interface PagesOptions<H> {
  /** A new number reads the question again. */
  refresh: number;
  /** How long to wait before a new question is asked, in milliseconds. */
  pause: number;
  /**
   * Read again behind the results on screen, as many as are loaded, and lay them in at once; after
   * a reading still in flight, never instead of it.
   */
  quiet?: boolean;
  /**
   * Read on before anything of a new question is laid in, until this many are there or all: for a
   * list whose later pages would stand among the first.
   */
  whole?: number;
  /** Lay incoming pages in via `startTransition` so typing stays uninterrupted. */
  transition?: boolean | (() => boolean);
  idOf(hit: H): string;
  /** What to say of a failure that carries no sentence of its own. */
  failure: string;
}

const EMPTY = {
  status: "idle",
  hits: [],
  count: 0,
  next: null,
  error: null,
  partial: null,
  slow: [],
  key: "",
  first: null,
} as const satisfies Results<never, never>;

const empty = <H, P extends Page<H>>(): Results<H, P> => ({ ...EMPTY, hits: [] });

/**
 * A cursor belongs to a specific first page. Switching questions, clearing a filter, or
 * refreshing the replica retires the entire chain, including an outstanding append.
 *
 * `ask` is kept by its caller: a new one is a new source, and reads the question again.
 */
export function usePages<H, Q extends { after?: string | null }, P extends Page<H>>(
  ask: ((question: Q, soFar?: (page: P) => void) => Promise<P>) | null,
  question: Q | null,
  options: PagesOptions<H>,
) {
  const [results, setResults] = useState<Results<H, P>>(empty);
  const generation = useRef(0);
  const pending = useRef(false);
  /** Cursor already fetched in this generation, cleared once `results` commits or retires. */
  const requestedAfter = useRef<{ page: number; after: string } | null>(null);
  /** A refresh came while the same question was being read: read it once more after that. */
  const behind = useRef(false);
  /** What is read now: a refresh of anything else is a new reading. */
  const reading = useRef<{ key: string; read: unknown } | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const latest = useRef(results);
  latest.current = results;
  const given = useRef(options);
  given.current = options;
  const key = question === null ? "" : JSON.stringify(question);

  /**
   * Read a page: the next one, or the first with as many after it as hold `held` hits, or `whole`.
   * Behind an answer that `stands` whole, a part is no news.
   */
  const read = useCallback(
    async (input: Q, page: number, held = 0, stands = false) => {
      if (ask === null) return;
      pending.current = true;
      const { idOf } = given.current;
      const apply = (update: (previous: Results<H, P>) => Results<H, P>) => {
        const defer = given.current.transition;
        if (typeof defer === "function" ? defer() : defer === true) {
          startTransition(() => setResults(update));
        } else {
          setResults(update);
        }
      };
      const soFar = (part: P) => {
        if (generation.current !== page || !pending.current) return;
        const hits = [...new Map(part.hits.map((hit) => [idOf(hit), hit])).values()];
        apply((previous) => {
          if (generation.current !== page || !pending.current) return previous;
          return {
            status: "ready",
            hits,
            count: part.count,
            next: null,
            error: null,
            partial: null,
            slow: part.slow ?? [],
            key,
            first: part,
          };
        });
      };
      try {
        const first = await ask(input, input.after == null && !stands ? soFar : undefined);
        let output = first;
        const read = [...first.hits];
        const most = input.after == null ? Math.max(held, given.current.whole ?? 0) : 0;
        while (read.length < most && output.next !== null && generation.current === page) {
          output = await ask({ ...input, after: output.next });
          read.push(...output.hits);
        }
        if (generation.current !== page) return;
        pending.current = false;
        apply((previous) => {
          if (generation.current !== page) return previous;
          if (input.after != null && (previous.key !== key || previous.next !== input.after))
            return previous;
          const items = input.after == null ? [] : previous.hits;
          const seen = new Set(items.map(idOf));
          const merged = [...items];
          for (const hit of read) {
            if (seen.has(idOf(hit))) continue;
            merged.push(hit);
            seen.add(idOf(hit));
          }
          return {
            status: "ready",
            hits: merged,
            count: output.next === null ? merged.length : output.count,
            next: output.next,
            error: null,
            partial:
              output.failed.length === 0
                ? null
                : `keeper could not read ${output.failed.join(", ")} here.`,
            slow: [],
            key,
            first: input.after == null ? first : previous.first,
          };
        });
      } catch (error) {
        if (generation.current !== page) return;
        pending.current = false;
        const sentence = sentenceOf(error, given.current.failure);
        apply((previous) => {
          if (generation.current !== page) return previous;
          // What is on screen still answers the question: say what went wrong beside it.
          if (input.after == null && previous.key === key && previous.status === "ready")
            return { ...previous, partial: sentence, slow: [] };
          return {
            ...(input.after == null ? empty<H, P>() : previous),
            status: "failed",
            error: sentence,
            key,
          };
        });
      }
    },
    [ask, key],
  );

  const retire = useCallback(() => {
    generation.current += 1;
    pending.current = false;
    requestedAfter.current = null;
    behind.current = false;
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  }, []);

  // A page of folders is legitimate. A cursor, including one after an empty page, is
  // authoritative about whether more results can be read.
  const begin = () => {
    retire();
    const page = generation.current;
    if (question === null) {
      setResults(empty);
      return;
    }
    const shown = latest.current;
    const again = given.current.quiet === true && shown.key === key && shown.status === "ready";
    if (!again) {
      setResults((previous) => ({
        ...(previous.key === key ? previous : empty<H, P>()),
        key,
        status: "loading",
        error: null,
        next: null,
      }));
    }
    const { pause } = given.current;
    // Also when a page after it failed.
    const stands = shown.key === key && shown.first !== null && shown.slow.length === 0;
    const start = () => void read(question, page, again ? shown.hits.length : 0, stands);
    if (pause > 0 && !again) timer.current = setTimeout(start, pause);
    else start();
  };
  const start = useRef(begin);
  start.current = begin;
  // biome-ignore lint/correctness/useExhaustiveDependencies: key contains every field of question. An entries refresh invalidates its cursor.
  useEffect(() => {
    const same = reading.current?.key === key && reading.current.read === read;
    reading.current = { key, read };
    if (same && pending.current && given.current.quiet === true) {
      behind.current = true;
      return;
    }
    start.current();
  }, [key, options.refresh, read]);
  useEffect(
    () => () => {
      reading.current = null;
      retire();
    },
    [retire],
  );
  // Whatever landed, a page more or a failure too, is behind what changed meanwhile.
  // biome-ignore lint/correctness/useExhaustiveDependencies: every landing is a new `results`.
  useEffect(() => {
    if (!pending.current) requestedAfter.current = null;
    if (behind.current && !pending.current) start.current();
  }, [results]);

  const loadMore = useCallback(() => {
    if (
      pending.current ||
      question === null ||
      results.key !== key ||
      results.next === null ||
      results.status !== "ready" ||
      (requestedAfter.current?.page === generation.current &&
        requestedAfter.current.after === results.next)
    )
      return;
    requestedAfter.current = { page: generation.current, after: results.next };
    void read({ ...question, after: results.next }, generation.current);
  }, [read, key, question, results.key, results.next, results.status]);

  const retry = () => {
    if (results.partial !== null && results.status === "ready") {
      reloadFromStart();
      return;
    }
    if (pending.current || question === null || results.key !== key) return;
    requestedAfter.current =
      results.next === null ? null : { page: generation.current, after: results.next };
    setResults({ ...results, status: "loading", error: null });
    void read(
      results.next === null ? question : { ...question, after: results.next },
      generation.current,
    );
  };
  const reloadFromStart = () => {
    if (question === null) return;
    retire();
    setResults({ ...empty<H, P>(), key, status: "loading" });
    void read(question, generation.current);
  };
  // Never paint a previous folder or query while waiting for the effect to run.
  const current: Results<H, P> =
    results.key === key ? results : { ...empty<H, P>(), key, status: "loading" };
  return { results: current, loadMore, retry, refresh: reloadFromStart };
}
