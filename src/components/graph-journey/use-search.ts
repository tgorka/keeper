/**
 * The search bar's state (epic-journey-search, JS/AD-7): what is asked, how, of which drives, and
 * the answer that stands on the search stone. It searches every drive on the map whatever the
 * current stone is, and never touches that stone's own filter (`use-finder.ts`).
 *
 * The whole question is one {@link SearchQuestion}, so anything outside the bar needs {@link Search}
 * alone: what is in the bar, what the stone answers, and to ask and to end.
 *
 * - A drive that takes long holds up no other: what the others found stands meanwhile
 *   ({@link SearchAnswer.slow}), and what it finds is laid in when it comes.
 * - Words are asked {@link ASK_PAUSE_MS} after the last keystroke, a filter at once, a query when it
 *   is run. What stands stays until the next answer lands, so a title always belongs to its rows.
 * - A watch tick, an index still being built, and a drive that has come to this device, ask again
 *   behind what is shown, and only once what is being read has landed.
 */
import {
  startTransition,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { DomainVm, GraphCypherCellVm, GraphSearchIndexVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import {
  type AskedWhere,
  type Atlas,
  type AtlasFound,
  byQuery,
  type CypherApart,
  type CypherMistake,
  driveKey,
  type SearchHit,
  type SoFar,
} from "./atlas";
import { CLAUSE, isCommandInput, isQuery } from "./commands/detect";

export { isQuery };

import type { CypherTitle, CypherVocabulary } from "./cypher/contract";
import {
  keepQuery,
  keepRecent,
  type RecentSearch,
  readQuery,
  readRecent,
  withRecent,
} from "./recent-searches";
import { NO_QUESTION, type SearchQuestion } from "./search-question";
import { type Page, usePages } from "./use-pages";
import type { RiverTick } from "./use-river";

/** The pause after a keystroke before the words are asked. */
export const ASK_PAUSE_MS = 200;
/** The most characters `graph.search` takes. */
export const MAX_ASKED = 512;
/** Hits a page holds: `graphFindPage`. */
const SEARCH_PAGE = 100;
/** `graph.search` has its own order alone: another is made of at most so many of the best. */
export const SORTED_MOST = 500;
/** How soon ticks are followed: a burst of them is one more reading. */
const TICK_PAUSE_MS = 500;
/** The least time from one reading to the one a tick asks for. */
const TICK_LEAST_MS = 1_000;
/**
 * How often what nothing ticks for is asked again: an index still being built, soon while the words
 * are read, seldom once only the meanings are, which takes hours; and a drive that is not here, when
 * the map has not said first that it came.
 */
const AGAIN_MS = { words: 2_500, soon: 3_000, meaning: 30_000, away: 30_000 };
/** Names offered where a query names a thing. */
const MOST_TITLES = 10;

export type SearchOrder = "best" | "newest" | "name";

/** A cell of a query's answer. */
export interface AnswerCell extends GraphCypherCellVm {
  /** What each of its nodes is as a result; `null` for a tag, which stands nowhere on the map. */
  hits: readonly (SearchHit | null)[];
}

/** One drive's rows of a query's answer. */
export interface AnswerPart {
  drive: DomainVm;
  columns: readonly string[];
  rows: readonly (readonly AnswerCell[])[];
  elapsedMs: number;
}

/** The drives with more rows than were read of them, each with how many were. */
export interface AnswerCut {
  rows: readonly { domain: string; rows: number }[];
  /** Every drive that ran the query is among them. */
  all: boolean;
}

export interface SearchAnswer {
  /** What this answers: not always what is in the bar by now. */
  question: SearchQuestion;
  /** The collection it was asked under, when that is gone: {@link question} was asked instead. */
  gone: SearchQuestion["under"];
  status: "ready" | "failed";
  /** What was found, or every node in a table's cells: what can be opened, picked and inspected. */
  hits: readonly SearchHit[];
  /** What it was that was found, for where most of it is: of a table, the first thing of each row. */
  about: readonly SearchHit[];
  /** How many there are: hits, or a query's rows. */
  count: number;
  /** There are more than {@link count}: nobody counted further. */
  beyond: boolean;
  /** The drives something was found in. */
  drives: readonly string[];
  /** A query's rows when they are more than a list of nodes. */
  table: readonly AnswerPart[] | null;
  index: GraphSearchIndexVm | null;
  /** A query found more rows than were read; `null` when these are all. */
  cut: AnswerCut | null;
  /** The drives that could not run a query others ran, and why. */
  apart: readonly CypherApart[];
  problem: CypherMistake | null;
  /** What a query's drives say of its rows, each once. */
  notes: readonly string[];
  error: string | null;
  partial: string | null;
  /** The drives still searched: this is what the others found, and the whole answer comes. */
  slow: readonly string[];
  /** The drives asked that are not on this device yet; they are asked when they come. */
  away: readonly string[];
  /** None of the drives asked is here, or none could run the query: nothing was searched. */
  nowhere: boolean;
  /** Another page can be read. */
  more: boolean;
  /** Not all of it is listed: what is counted in the list is counted so far. */
  rest: boolean;
}

/** What anything outside the bar needs of it. */
export interface Search {
  /**
   * What is in the bar now. While the person types, or a query waits to be run, it is ahead of the
   * stone: it may be half a word. `NO_QUESTION` when the bar is empty.
   */
  question: SearchQuestion;
  /**
   * What the answer that stands on the search stone answers, `null` when none stands: the one to
   * keep, or to compare with. It changes when an answer lands, never as the person types.
   */
  answered: SearchQuestion | null;
  /** Fold the bar and stand this question's answer up on the search stone. */
  ask(question: SearchQuestion): void;
  /** Put the lantern out: the river is as it was left. */
  end(): void;
}

export interface ChangeOptions {
  /** The text was replaced as a whole rather than typed on. */
  whole?: boolean;
  /** Ask at once rather than waiting `ASK_PAUSE_MS`. */
  now?: boolean;
  /** Defer the React state commit via `startTransition` (debounced typing commit). */
  deferred?: boolean;
  /** External replacement (e.g. a search-stone chip) so an uncommitted bar draft resets. */
  external?: boolean;
}

export interface SearchState extends Search {
  /** The answer that stands, `null` for none. */
  answer: SearchAnswer | null;
  /** Something is asked and has not answered yet. */
  waiting: boolean;
  /** What that is. */
  asking: SearchQuestion | null;
  /** How often somebody asked, by Enter or from outside the bar: the same question twice is two. */
  presses: number;
  unfolded: boolean;
  unfold(): void;
  fold(): void;
  /** Change some of the question, as typing or a press does; `whole` when that is not typing on. */
  change(part: Partial<SearchQuestion>, options?: boolean | ChangeOptions): void;
  /** Bumped when the question is replaced from outside live typing (reset, recent, tab switch). */
  revision?: number;
  /** Synchronous external-revision reader, ahead of pending React renders. */
  syncRevision?(): number;
  /** Synchronous latest question text, ahead of pending `startTransition` commits. */
  liveText?(): string;
  /**
   * Another way to ask. Each keeps its own text for when the person comes back to it, a query even
   * after the search ended; where it is asked is one row of chips for both.
   */
  setHow(how: SearchQuestion["how"]): void;
  /** Text that begins as a query does, given whole: it is one. */
  paste(query: string): void;
  /** Empty the field a query is written in, and stay there. */
  drop(): void;
  /** What a person wrote that something else took the place of, or that they emptied. */
  dropped: string | null;
  /** Put that back. */
  putBack(): void;
  /** Ask nothing any more, and leave in the bar what is written there. */
  stop(): void;
  /** Ask what is in the bar now, with `part` of it changed. */
  run(part?: Partial<SearchQuestion>, external?: boolean): void;
  /** The text was read as a query by itself, and the person may say it is not one. */
  switched: boolean;
  /** Search for the query's text as words, and do not read it as a query again. */
  asWords(): void;
  order: SearchOrder;
  setOrder(order: SearchOrder): void;
  loadMore(): void;
  retry(): void;
  recent: readonly RecentSearch[];
}

/** `question` as it is asked: a query has no words, kinds or tags of the bar's to be narrowed by. */
export function askable(question: SearchQuestion): SearchQuestion {
  const text = question.text.trim();
  if (question.how !== "cypher") {
    return { ...question, text, excludedTags: question.excludedTags ?? [] };
  }
  return {
    ...question,
    text,
    kind: null,
    priorities: [],
    tags: [],
    excludedTags: [],
    properties: [],
  };
}

/** Whether a filter set on the bar narrows `question`. */
export function narrowedBy(question: SearchQuestion): boolean {
  return (
    question.drives !== null ||
    question.under !== null ||
    question.kind !== null ||
    question.priorities.length > 0 ||
    question.tags.length > 0 ||
    (question.excludedTags?.length ?? 0) > 0 ||
    question.properties.length > 0
  );
}

/** `question` with no filter: everywhere. */
export const everywhere = ({ text, how, sentence }: SearchQuestion): SearchQuestion => ({
  ...NO_QUESTION,
  text,
  how,
  sentence,
});

export interface Asked {
  question: SearchQuestion;
  hidden: readonly string[];
  after?: string | null;
}

export interface AnswerPage extends Page<SearchHit> {
  drives: readonly string[];
  away: readonly string[];
  nowhere: boolean;
  index: GraphSearchIndexVm | null;
  underGone: boolean;
  /** There are more than were counted. */
  beyond?: boolean;
  /** A query's rows; `null` for words. */
  rows: number | null;
  /** As {@link SearchAnswer.about}, where it is not the hits. */
  about: readonly SearchHit[] | null;
  table: readonly AnswerPart[] | null;
  cut: AnswerCut | null;
  apart: readonly CypherApart[];
  problem: CypherMistake | null;
  notes?: readonly string[];
}

/** A query's answer: what asks it comes with the first one (`atlas-cypher.ts`). */
const askCypher = async (
  atlas: Atlas,
  asked: Asked,
  soFar?: SoFar<AnswerPage>,
): Promise<AnswerPage> => (await byQuery()).askCypher(atlas, asked, soFar);

async function askWords(
  atlas: Atlas,
  { question, hidden, after }: Asked,
  soFar?: SoFar<AnswerPage>,
): Promise<AnswerPage> {
  const page = (found: AtlasFound): AnswerPage => ({
    ...found,
    nowhere: found.away.length > 0 && found.index === null,
    rows: null,
    about: null,
    table: null,
    cut: null,
    apart: NONE,
    problem: null,
  });
  const found = await atlas.searchAll(
    {
      text: question.text,
      mode: question.how === "cypher" ? "best" : question.how,
      drives: question.drives,
      hidden,
      under: question.under,
      kind: question.kind,
      priorities: question.priorities,
      tags: question.tags,
      excludedTags: question.excludedTags ?? [],
      properties: question.properties,
      limit: SEARCH_PAGE,
      after,
    },
    soFar && ((some) => soFar(page(some))),
  );
  return page(found);
}

/** A kept search asks its question again as the bar does (`places/kept-search.ts`). */
export { askCypher, askWords };

/** What is kept under Recent now, `held` where nothing can be read. */
function recentNow(held: readonly RecentSearch[]): readonly RecentSearch[] {
  const kept = readRecent();
  return kept.length === 0 ? held : kept;
}

const NONE: readonly never[] = [];

const titleOf = (hit: SearchHit) => hit.title.map((part) => part.text).join("");

function ordered(hits: readonly SearchHit[], order: SearchOrder): readonly SearchHit[] {
  if (order === "best") return hits;
  const date = (hit: SearchHit) => hit.placed?.node.date ?? "";
  return [...hits].sort((a, b) =>
    order === "newest"
      ? // One with no date is the oldest.
        date(a) < date(b)
        ? 1
        : date(a) > date(b)
          ? -1
          : 0
      : titleOf(a).localeCompare(titleOf(b), undefined, { numeric: true, sensitivity: "base" }),
  );
}

const PAGES = {
  // Words wait in the bar, before they are asked.
  pause: 0,
  quiet: true,
  idOf: (hit: SearchHit) => hit.id,
  failure: "keeper could not search here.",
};

/**
 * `here` says which drives' graphs were read for the map: another says one came, or went. Without
 * `stone`, what an answer stands on is not loaded yet: the answer is still on its way.
 */
export function useSearch(
  atlas: Atlas | null,
  hidden: readonly string[],
  tick: RiverTick,
  here = "",
  stone = true,
): SearchState {
  const [question, setShown] = useState<SearchQuestion>(NO_QUESTION);
  const [revision, setRevision] = useState(0);
  const revisionRef = useRef(0);
  const [asked, setAsked] = useState<SearchQuestion | null>(null);
  const [again, setAgain] = useState(0);
  const [presses, setPresses] = useState(0);
  const [unfolded, setUnfolded] = useState(false);
  const [switched, setSwitched] = useState(false);
  const [order, setOrder] = useState<SearchOrder>("best");
  const [recent, setRecent] = useState<readonly RecentSearch[]>(readRecent);
  /**
   * The question left when the person went from words to a query, or back. A query stays until the
   * person empties it, whatever ends the search or closes the River: it takes work to write.
   */
  const [stored] = useState(readQuery);
  const left = useRef<Partial<Record<"words" | "cypher", SearchQuestion>>>(
    stored === null ? {} : { cypher: stored },
  );
  /** A query that is written nowhere now; one the person emptied until the bar folds. */
  const [dropped, setDropped] = useState<{ query: SearchQuestion; meant: boolean } | null>(null);
  /** How the word began that is written large in the query it became. */
  const raised = useRef<{ from: string; to: string } | null>(null);
  /** The query that was left there before words were read as another. */
  const earlier = useRef<SearchQuestion | undefined>(undefined);
  /** The words were read as a query once: they are not again, until there are others. */
  const read = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  /** When the drives were last asked anything. */
  const askedAt = useRef(Number.NEGATIVE_INFINITY);
  /** The question asked in the place of one that named a gone folder: its answer stands already. */
  const instead = useRef<SearchQuestion | null>(null);
  const ask = useMemo(
    () =>
      atlas === null
        ? null
        : (input: Asked, soFar?: SoFar<AnswerPage>) => {
            askedAt.current = performance.now();
            const some = input.question === instead.current ? undefined : soFar;
            return (input.question.how === "cypher" ? askCypher : askWords)(atlas, input, some);
          },
    [atlas],
  );
  const { results, loadMore, retry } = usePages(
    ask,
    asked === null ? null : ({ question: asked, hidden } satisfies Asked as Asked),
    { ...PAGES, refresh: again, transition: unfolded && asked?.how !== "cypher" },
  );

  /** The collection a question named that is gone, by the question asked in its place. */
  const [lost, setLost] = useState<{ asked: SearchQuestion; under: SearchQuestion["under"] }>();
  const landed = useMemo<SearchAnswer | null>(() => {
    if (!stone || asked === null) return null;
    if (results.status !== "ready" && results.status !== "failed") return null;
    const { first } = results;
    const hits = ordered(results.hits, order);
    return {
      // Everywhere was asked when what it was under is gone: that is what this answers.
      question: first?.underGone ? { ...asked, under: null } : asked,
      gone: first?.underGone ? asked.under : lost?.asked === asked ? lost.under : null,
      status: results.status,
      hits,
      about: first?.about ?? hits,
      count: first?.rows ?? results.count,
      beyond: first?.beyond ?? false,
      drives: first?.drives ?? [],
      table: first?.table ?? null,
      index: first?.index ?? null,
      cut: first?.cut ?? null,
      apart: first?.apart ?? NONE,
      problem: first?.problem ?? null,
      notes: first?.notes ?? NONE,
      error: results.error,
      partial: results.partial,
      slow: results.slow,
      away: first?.away ?? [],
      nowhere: first?.nowhere ?? false,
      more: results.next !== null && (order === "best" || results.hits.length < SORTED_MOST),
      rest: results.next !== null,
    };
  }, [stone, asked, lost, results, order]);
  // What stood before stays until this lands.
  const [stood, setStood] = useState<SearchAnswer | null>(null);
  useEffect(() => {
    if (asked === null) setStood(null);
    else if (landed !== null) {
      if (unfolded && asked.how !== "cypher") startTransition(() => setStood(landed));
      else setStood(landed);
    }
  }, [asked, landed, unfolded]);
  const answer = asked === null ? null : (landed ?? stood);

  const latest = useRef({ question, answer: landed, recent, unfolded });
  useLayoutEffect(() => {
    latest.current.answer = landed;
  }, [landed]);

  /** The question from now on, for what is done next in the same breath too. */
  const setQuestion = useCallback((next: SearchQuestion, external = false, deferred = false) => {
    latest.current.question = next;
    if (external) revisionRef.current += 1;
    const rev = revisionRef.current;
    const apply = () => {
      setShown(next);
      if (external) setRevision(rev);
    };
    if (deferred) startTransition(apply);
    else apply();
  }, []);

  /** `next` with the drives its collection is in, when this map knows them. */
  const placed = useCallback(
    (next: SearchQuestion): SearchQuestion => {
      const { under } = next;
      const drives = under === null ? [] : (atlas?.drivesOf(under.id) ?? []).map(driveKey);
      if (under === null || drives.length !== under.id.split("+").length) return next;
      return { ...next, under: { ...under, drives } };
    },
    [atlas],
  );

  const settle = useCallback(() => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  }, []);
  useEffect(() => settle, [settle]);

  /** Keep what stands under Recent: words that found something, and every query that ran. */
  const remember = useCallback(() => {
    const { answer } = latest.current;
    if (answer === null || answer.status !== "ready") return;
    const ran = answer.question.how === "cypher" && answer.problem === null && !answer.nowhere;
    if (answer.count === 0 && !ran) return;
    // As it is kept by now: another window may have asked something since.
    const next = withRecent(recentNow(latest.current.recent), answer.question, answer.count);
    latest.current = { ...latest.current, recent: next };
    keepRecent(next);
    setRecent(next);
  }, []);

  /** The query that is written, in the bar or where it was left; `null` when there is none. */
  const written = useCallback((): SearchQuestion | null => {
    const { question } = latest.current;
    const query = question.how === "cypher" ? question : left.current.cypher;
    return query === undefined || query.text.trim() === "" ? null : query;
  }, []);
  useEffect(() => () => keepQuery(written()), [written]);
  /** `text` takes that one's place: it can be put back, unless it ran and is under Recent. */
  const displace = useCallback(
    (text: string, meant = false) => {
      const query = written();
      if (query === null || query.text.trim() === text.trim()) return;
      const kept = recentNow(latest.current.recent).some(
        ({ question }) => question.how === "cypher" && question.text === query.text.trim(),
      );
      if (meant || !kept) setDropped({ query, meant });
    },
    [written],
  );

  /** Ask `next` now, or nothing when it says nothing or is a bar command (C3-REQ-05). */
  const put = useCallback(
    (next: SearchQuestion, deferred = false) => {
      settle();
      const commands = shellRegistryStore.getState().registry?.commands ?? [];
      if (next.how !== "cypher" && next.literal !== true && isCommandInput(next.text, commands)) {
        setAsked(null);
        return;
      }
      const asking = askable(next);
      const target = asking.text === "" ? null : asking;
      if (deferred && target !== null) startTransition(() => setAsked(target));
      else setAsked(target);
    },
    [settle],
  );

  const setHow = useCallback(
    (how: SearchQuestion["how"]) => {
      const now = latest.current.question;
      const [from, to] = [now.how, how].map((one) => (one === "cypher" ? "cypher" : "words"));
      if (from === to) {
        const next = { ...now, how };
        setQuestion(next, true);
        if (how !== "cypher") put(next);
        return;
      }
      left.current[from as "words" | "cypher"] = now;
      const { drives, under } = now;
      const before = left.current[to as "words" | "cypher"] ?? NO_QUESTION;
      const next = { ...before, how, drives, under };
      setQuestion(next, true);
      setSwitched(false);
      // A query runs when it is told to; words come back with their answer.
      put(how === "cypher" ? NO_QUESTION : next);
    },
    [put, setQuestion],
  );

  /** `words` are a query: `text`. */
  const become = useCallback(
    (words: SearchQuestion, text: string) => {
      const { drives, under } = words;
      read.current = true;
      earlier.current = left.current.cypher;
      displace(text);
      left.current.words = words;
      setQuestion({ ...NO_QUESTION, how: "cypher", text, drives, under }, true);
      setSwitched(true);
      put(NO_QUESTION);
    },
    [displace, put, setQuestion],
  );

  const change = useCallback(
    (part: Partial<SearchQuestion>, options: boolean | ChangeOptions = false) => {
      const {
        whole = false,
        now = false,
        deferred = false,
        external = false,
      } = typeof options === "boolean" ? { whole: options } : options;
      const current = latest.current.question;
      const next = placed({ ...current, ...part });
      const typed = part.text !== undefined && part.text !== current.text;
      // Once the person edits text, any agent-supplied literal guard clears.
      if (typed && part.literal === undefined) next.literal = undefined;
      // A sentence says the query it came with, no other.
      if (typed && part.sentence === undefined) next.sentence = null;
      if (typed && next.text.trim() === "") read.current = false;
      const clause =
        typed &&
        next.how !== "cypher" &&
        next.literal !== true &&
        !read.current &&
        atlas?.queries !== false &&
        CLAUSE.exec(next.text);
      if (clause) {
        const [from, before, word] = clause;
        const to = before + word.toUpperCase();
        raised.current = { from, to };
        become(next, to + next.text.slice(from.length));
        return;
      }
      if (typed && current.how === "cypher" && (whole || part.sentence != null)) {
        displace(next.text);
      }
      const defer = deferred && !external && next.how !== "cypher" && next.text.trim() !== "";
      setQuestion(next, external, defer);
      const commands = shellRegistryStore.getState().registry?.commands ?? [];
      if (next.how !== "cypher" && next.literal !== true && isCommandInput(next.text, commands)) {
        // Commands and unknown commands never reach `graph.search` (C3-REQ-05).
        settle();
        return;
      }
      if (next.how === "cypher" || next.text.trim() === "") {
        // A query stands until it is run again, or taken out.
        if (next.text.trim() === "") put(NO_QUESTION);
        return;
      }
      if (!typed || now || external) {
        put(next, defer);
        return;
      }
      settle();
      timer.current = setTimeout(() => put(next, true), ASK_PAUSE_MS);
    },
    [atlas, become, displace, placed, put, settle, setQuestion],
  );

  const outside = useCallback(
    (given: SearchQuestion) => {
      remember();
      const next = placed({ ...NO_QUESTION, ...given });
      const query = written();
      if (next.how === "cypher") displace(next.text);
      left.current = query === null || next.how === "cypher" ? {} : { cypher: query };
      read.current = next.how !== "cypher";
      latest.current.unfolded = false;
      setUnfolded(false);
      setSwitched(false);
      setOrder("best");
      setQuestion(next, true);
      put(next);
      setPresses((n) => n + 1);
      // The same question asked again is read again.
      setAgain((n) => n + 1);
    },
    [displace, placed, put, remember, setQuestion, written],
  );

  const end = useCallback(() => {
    remember();
    const query = written();
    left.current = query === null ? {} : { cypher: query };
    read.current = false;
    setSwitched(false);
    setOrder("best");
    setQuestion(NO_QUESTION, true);
    put(NO_QUESTION);
  }, [put, remember, setQuestion, written]);

  // The collection searched under is gone: the question says what was asked instead.
  const underGone = results.first?.underGone === true;
  useEffect(() => {
    if (!underGone || asked === null || asked.under === null) return;
    const { question } = latest.current;
    // The person may have named another in the meantime.
    if (question.under?.id === asked.under.id) setQuestion({ ...question, under: null }, false);
    const everywhere = { ...asked, under: null };
    instead.current = everywhere;
    setLost({ asked: everywhere, under: asked.under });
    setAsked((now) => (now === asked ? everywhere : now));
  }, [underGone, asked, setQuestion]);

  const standing = asked !== null;
  const { seq } = tick;
  const followed = useRef(seq);
  const following = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => {
    if (followed.current === seq) return;
    followed.current = seq;
    // The ticks that come while one waits are read with it, however many they are.
    if (!standing || following.current !== null) return;
    const follow = () => {
      const wait = askedAt.current + TICK_LEAST_MS - performance.now();
      following.current = wait > 0 ? setTimeout(follow, wait) : null;
      if (wait <= 0) setAgain((n) => n + 1);
    };
    following.current = setTimeout(follow, TICK_PAUSE_MS);
  }, [seq, standing]);
  // A drive that has come is asked what the others were.
  const there = useRef(here);
  useEffect(() => {
    if (there.current === here) return;
    there.current = here;
    if (standing) setAgain((n) => n + 1);
  }, [here, standing]);
  useEffect(
    () => () => {
      if (following.current !== null) clearTimeout(following.current);
    },
    [],
  );

  const unfinished =
    landed?.index?.words === "building"
      ? "words"
      : landed !== null && landed.away.length > 0
        ? "away"
        : landed?.index?.meaning === "building"
          ? "meaning"
          : null;
  // The model may only have been waking up: a question is asked again soon, once.
  const soon = useRef<SearchQuestion | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: every reading that still finds it so waits again.
  useEffect(() => {
    if (unfinished === null) return;
    const first = unfinished === "meaning" && soon.current !== asked;
    const wait = setTimeout(
      () => {
        if (first) soon.current = asked;
        setAgain((n) => n + 1);
      },
      AGAIN_MS[first ? "soon" : unfinished],
    );
    return () => clearTimeout(wait);
  }, [unfinished, results]);

  // Another order is made here, of what is read: read on until it is worth making.
  const sorting = order !== "best" && landed?.more === true;
  // biome-ignore lint/correctness/useExhaustiveDependencies: every page read asks for the next.
  useEffect(() => {
    if (sorting) loadMore();
  }, [sorting, results, loadMore]);

  const syncRevision = useCallback(() => revisionRef.current, []);
  const liveText = useCallback(() => latest.current.question.text, []);

  return {
    question,
    revision,
    syncRevision,
    liveText,
    answered: answer?.question ?? null,
    ask: outside,
    end,
    answer,
    waiting: standing && landed === null,
    asking: landed === null ? asked : null,
    presses,
    unfolded,
    unfold: useCallback(() => {
      if (latest.current.unfolded) return;
      latest.current.unfolded = true;
      setUnfolded(true);
      const next = recentNow(latest.current.recent);
      latest.current.recent = next;
      setRecent(next);
    }, []),
    fold: useCallback(() => {
      latest.current.unfolded = false;
      setUnfolded(false);
      remember();
      keepQuery(written());
      setDropped((held) => (held?.meant ? null : held));
      // An empty query is nothing to come back to: the bar asks for words again.
      const { how, text, drives, under } = latest.current.question;
      if (how !== "cypher" || text.trim() !== "") return;
      left.current = {};
      setQuestion({ ...NO_QUESTION, drives, under }, true);
    }, [remember, setQuestion, written]),
    change,
    setHow,
    paste: useCallback(
      (query: string) => {
        raised.current = null;
        become(latest.current.question, query);
      },
      [become],
    ),
    drop: useCallback(() => {
      remember();
      displace("", true);
      setQuestion({ ...latest.current.question, text: "", sentence: null }, true);
      put(NO_QUESTION);
    }, [displace, put, remember, setQuestion]),
    dropped: dropped?.query.text ?? null,
    putBack: useCallback(() => {
      if (dropped === null) return;
      const { drives, under } = latest.current.question;
      setDropped(null);
      displace(dropped.query.text);
      setQuestion({ ...dropped.query, how: "cypher", drives, under }, true);
    }, [displace, dropped, setQuestion]),
    stop: useCallback(() => put(NO_QUESTION), [put]),
    run: useCallback(
      (part: Partial<SearchQuestion> = {}, external = false) => {
        setPresses((n) => n + 1);
        const current = latest.current.question;
        const next = placed({ ...current, ...part });
        const typed = part.text !== undefined && part.text !== current.text;
        if (typed && part.literal === undefined) next.literal = undefined;
        if (typed && part.sentence === undefined) next.sentence = null;
        setQuestion(next, external);
        put(next);
        setAgain((n) => n + 1);
      },
      [placed, put, setQuestion],
    ),
    switched,
    asWords: useCallback(() => {
      const { from, to } = raised.current ?? { from: "", to: "" };
      const said = latest.current.question.text;
      const typed = said.startsWith(to) ? from + said.slice(to.length) : said;
      const text = typed.replace(/\s*\n\s*/g, " ").slice(0, MAX_ASKED);
      const words = { ...(left.current.words ?? NO_QUESTION), text };
      left.current.words = words;
      setHow(words.how === "cypher" ? "best" : words.how);
      // It was never a query: the one written before is still there.
      left.current.cypher = earlier.current;
      setDropped(null);
    }, [setHow]),
    order,
    setOrder,
    loadMore,
    retry,
    recent,
  };
}

const logHelp = logFailure("journey.cypherHelp");

/** A question of the panel's as the bar offers it before anything is typed. */
export interface Question {
  id: string;
  /** Its sentence, cut at its blanks. */
  parts: readonly { text: string; blank: boolean }[];
  query: string;
}

/** The panel's questions that these names can ask. They load with the panel, not with the map. */
const offeredQuestions = async (vocabulary: CypherVocabulary) =>
  (await byQuery()).questionsOf(vocabulary);

const NO_WORDS: CypherVocabulary = {
  kinds: [],
  relations: [],
  joins: [],
  properties: [],
  tags: [],
  functions: [],
};

/** Where a query is asked, as the bar's question says. */
type Where = Pick<SearchQuestion, "drives" | "under">;

/** What helps to write a query that is asked `where`, read while `active`. */
export function useCypherHelp(
  atlas: Atlas | null,
  hidden: readonly string[],
  active: boolean,
  { drives, under }: Where = NO_QUESTION,
) {
  // The same value says the same place: what is asked again is asked for another alone.
  const key = JSON.stringify([drives, under]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `key` is what they say.
  const where = useMemo((): AskedWhere => ({ hidden, drives, under }), [hidden, key]);
  const [vocabulary, setVocabulary] = useState<CypherVocabulary | null>(null);
  const [questions, setQuestions] = useState<readonly Question[] | null>(null);
  useEffect(() => {
    if (vocabulary === null) return;
    let live = true;
    offeredQuestions(vocabulary).then(
      (all) => {
        if (live) setQuestions(all);
      },
      (error: unknown) => {
        logHelp(error);
        if (live) setQuestions([]);
      },
    );
    return () => {
      live = false;
    };
  }, [vocabulary]);
  useEffect(() => {
    if (!active || atlas === null) return;
    let live = true;
    (atlas.queries ? atlas.vocabulary(where) : Promise.resolve(NO_WORDS)).then(
      (names) => {
        if (live) setVocabulary(names);
      },
      (error: unknown) => {
        logHelp(error);
        // The language itself can still be written.
        if (live) setVocabulary(NO_WORDS);
      },
    );
    return () => {
      live = false;
    };
  }, [atlas, where, active]);
  const check = useCallback(
    async (query: string) => (atlas?.queries ? atlas.checkCypher(query, where) : null),
    [atlas, where],
  );
  /** Names that say `text`; with `collection`, of folders alone or of files alone. */
  const titles = useCallback(
    async (text: string, collection?: boolean): Promise<CypherTitle[]> => {
      if (atlas === null) return [];
      const kind = collection === undefined ? null : collection ? "Collection" : "Resource";
      const { hidden, drives, under } = where;
      const placed =
        text.trim() === ""
          ? // Nothing said yet: what changed last.
            (
              await atlas.search({
                priorities: ["high", "normal", "low"],
                ...(kind === null ? {} : { kind }),
                sort: "date",
                limit: MOST_TITLES,
                hidden:
                  drives === null
                    ? hidden
                    : atlas.drives.map(driveKey).filter((one) => !drives.includes(one)),
                ...(under === null ? {} : { collection: under.id, direct: false }),
              })
            ).hits
          : (
              await atlas.searchAll({
                text: text.trim().slice(0, MAX_ASKED),
                mode: "words",
                drives,
                hidden,
                under,
                kind,
                priorities: [],
                tags: [],
                properties: [],
                limit: SEARCH_PAGE,
              })
            ).hits.flatMap((hit) =>
              hit.placed !== null && hit.reasons.includes("name") ? [hit.placed] : [],
            );
      return placed.slice(0, MOST_TITLES).map(({ node, path }) => ({
        title: node.title,
        where:
          path
            .slice(1)
            .map((one) => one.title)
            .join(" › ") ||
          (path[0]?.title ?? ""),
        collection: node.kind === "Collection",
      }));
    },
    [atlas, where],
  );
  /** The properties `written` may be, whole. */
  const propertiesCalled = useCallback(
    async (written: string) =>
      (await atlas?.propertiesCalled(written, where.hidden).catch(logHelp)) ?? [],
    [atlas, where],
  );
  const queries = atlas?.queries !== false;
  return { queries, vocabulary, questions, check, titles, propertiesCalled };
}
