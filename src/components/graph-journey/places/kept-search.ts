/**
 * The searches the person kept (epic-journey-places, E06-REQ-30, E06-REQ-31; JP/AD-10): what each
 * finds now and what of it is new, by asking its question again as the bar would.
 *
 * It costs little and says only what it knows. One question is on its way at a time; each is asked
 * when the map opens and again when a drive it asks has moved, at most once a minute; nothing is
 * asked while nobody can see the answer. An answer that failed, or lacks some drive's part, moves
 * nothing: what was found before stands, and the reading says it was not checked.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import { type Atlas, domainOf, driveKey, type SearchHit } from "../atlas";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import type { RiverTick } from "../use-river";
import { askable, askCypher, askWords, type SearchAnswer } from "../use-search";
import type { PlaceReading, SavedSearch } from "./contract";

/** Hits read of each search: what is new is counted among these. */
export const KEPT_HITS = 200;
/** Links a search remembers of the last look (`keeper_settings::journey_places::KNOWN_MAX`). */
const KNOWN_MOST = 400;
/** The soonest a search is asked again. */
const MINUTE = 60_000;
/** An answer that was not whole is asked for again after 1, 2, 4, 8 and then every 16 minutes. */
const MOST_DOUBLED = 4;
/** The most characters of a name. */
export const NAME_MOST = 80;

export interface KeptAnswer {
  /**
   * `partial`, `failed` and `gone` are of the last asking: everything else is what the last whole one
   * said. `gone` is the folder it asks under: what everywhere holds is another search's answer.
   * `elsewhere` is a query where none is answered ({@link Atlas.queries}): it is never asked.
   */
  status: "unread" | "ready" | "partial" | "failed" | "gone" | "elsewhere";
  /** Hits, or a query's rows. */
  count: number;
  /** It goes on past the first {@link KEPT_HITS}, which are what `links` and `fresh` are about. */
  more: boolean;
  links: readonly string[];
  /** Those of `links` that were not there when the person last looked. */
  fresh: readonly string[];
  /** The domains that were not heard: what was found in them is out of sight, not gone. */
  silent?: readonly string[];
}

/** By {@link SavedSearch.id}; every kept search has one. */
export type KeptAnswers = Readonly<Record<string, KeptAnswer>>;

export const UNREAD: KeptAnswer = { status: "unread", count: 0, more: false, links: [], fresh: [] };

// ── A kept question ──────────────────────────────────────────────────────────────────────────

/**
 * What `question` asks, as one text: two that find the same are one. What it is called (a query's
 * sentence, a collection's title) is no part of it, nor is the order things were chosen in.
 */
function askedBy(question: SearchQuestion): string {
  // Kept, a question comes back with its fields in another order, and an old one may lack some.
  const { text, how, drives, under, kind, ...rest } = askable({ ...NO_QUESTION, ...question });
  const list = (items: readonly string[]) => [...items].sort();
  return JSON.stringify([
    text,
    how,
    drives === null ? null : list(drives),
    under?.id ?? null,
    kind,
    list(rest.priorities),
    list(rest.tags),
    list(rest.properties),
    ...(rest.excludedTags?.length ? [list(rest.excludedTags)] : []),
  ]);
}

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

/** The kept search that asks what `question` does. */
export function keptOf(
  searches: readonly SavedSearch[],
  question: SearchQuestion,
): SavedSearch | null {
  const asks = askedBy(question);
  return searches.find((one) => askedBy(one.question) === asks) ?? null;
}

/**
 * What was asked for `answer`: with the folder it named, though that is gone and everywhere answers.
 * It is still that kept search's, and a step back to it finds out again.
 */
export const askedFor = ({ question, gone }: SearchAnswer): SearchQuestion =>
  gone === null ? question : { ...question, under: gone };

// ── What it says ─────────────────────────────────────────────────────────────────────────────

const many = (n: number, more: boolean) =>
  more ? `${Math.min(n, KEPT_HITS)}+` : n.toLocaleString("en");

/** The line beside its flag, and on its row. */
export function keptReading({ status, count, more, links, fresh }: KeptAnswer): PlaceReading {
  const icon = "search";
  if (status === "unread") return { tone: "quiet", text: "Not checked yet", icon };
  if (status === "elsewhere") return { tone: "quiet", text: "Not on this device", icon };
  if (status === "gone") return { tone: "quiet", text: "Its folder is gone", icon };
  if (status !== "ready") return { tone: "quiet", text: "Not checked", icon };
  if (fresh.length > 0) {
    const text = `${many(fresh.length, more && fresh.length === links.length)} new`;
    return { tone: "fresh", text, icon, onlyFresh: true };
  }
  if (count === 0) return { tone: "quiet", text: "No results", icon };
  const results = count === 1 && !more ? "result" : "results";
  return { tone: "quiet", text: `${many(count, more)} ${results}`, icon };
}

const LINK_DOMAIN = /^keeper:\/\/d\/([^/]+)\//;

/**
 * What to keep of `search` once the person opened it and left: what `answer` holds is known from now
 * on. `null` when nothing changes, and when the answer was not whole.
 */
export function lookedAt(search: SavedSearch, answer: KeptAnswer): SavedSearch | null {
  if (answer.status !== "ready") return null;
  const before = new Set(search.known);
  const here = new Set(answer.links);
  // Past the first hits, or in a drive that was not heard, a link is out of sight only: it would be
  // new again the day it came back.
  const unseen = [...before].filter(
    (link) =>
      !here.has(link) &&
      (answer.more || answer.silent?.includes(LINK_DOMAIN.exec(link)?.[1] ?? "") === true),
  );
  const known = [...here, ...unseen].slice(0, KNOWN_MOST);
  const same =
    search.known !== null &&
    known.length === before.size &&
    known.every((link) => before.has(link));
  return same ? null : { ...search, known };
}

// ── Asking ───────────────────────────────────────────────────────────────────────────────────

/** What an answer said of the search alone; what is new in it depends on what is known. */
type Found = Omit<KeptAnswer, "fresh">;

interface Outcome {
  found: Found;
  /** Something that was not there may be soon: worth asking again though nothing moves. */
  again: boolean;
}

/**
 * Where `question` goes, by domain, as the atlas decides it for the bar: to the drives it names, on
 * the map or not. One that names none goes to those on the map, and under a folder to those that is
 * in, wherever they are. `out` are the drives it leaves out for being off the map.
 */
function reach(atlas: Atlas, { drives, under }: SearchQuestion, hidden: readonly string[]) {
  const all = atlas.drives.map(driveKey);
  if (under !== null && !atlas.isRoot(under.id)) {
    const holding = under.drives ?? all;
    const asked = holding.filter((key) => drives === null || drives.includes(key));
    return { asked: asked.map(domainOf), out: [] };
  }
  if (drives !== null) return { asked: drives.map(domainOf), out: [] };
  return {
    asked: all.filter((key) => !hidden.includes(key)).map(domainOf),
    out: hidden.map(domainOf),
  };
}

export const linkOf = (hit: SearchHit): string | null =>
  hit.placed?.node.link ?? hit.file?.link ?? null;

/** What can be new in an answer: its results, or what stands in the cells of a query's table. */
const linksIn = ({ hits }: Pick<SearchAnswer, "hits">): string[] =>
  hits.flatMap((hit) => linkOf(hit) ?? []);

/** Drives that did not answer: what they hold is not known to be gone, or to be new. */
const mute = ({ away, apart }: Pick<SearchAnswer, "away" | "apart">): string[] => [
  ...away,
  ...apart.map(({ domain }) => domain),
];

/** Rows were left out, or a search the query asks may have missed some: what is not here may still be. */
const mayLack = ({ cut, notes = [] }: Pick<SearchAnswer, "cut"> & { notes?: readonly string[] }) =>
  cut !== null || notes.length > 0;

/** Whether more is found by asking once more: no drive was here, or the index is still being built. */
function unfinished({ how }: SearchQuestion, said: Pick<SearchAnswer, "index" | "nowhere">) {
  return (
    said.nowhere || (how === "meaning" ? said.index?.meaning : said.index?.words) === "building"
  );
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

const NOT_WHOLE: Outcome = {
  found: { status: "partial", count: 0, more: false, links: [] },
  again: true,
};

const elsewhere = (atlas: Atlas | null, { how }: SearchQuestion) =>
  how === "cypher" && atlas?.queries === false;

/** Ask `question` as the bar does, as far as {@link KEPT_HITS}; `null` once `goesOn` says no. */
async function find(
  atlas: Atlas,
  given: SearchQuestion,
  hidden: readonly string[],
  goesOn: () => boolean,
): Promise<Outcome | null> {
  const question = askable({ ...NO_QUESTION, ...given });
  const cypher = question.how === "cypher";
  const links = new Set<string>();
  const hits = new Set<string>();
  const away = new Set<string>();
  const silent = new Set<string>();
  let after: string | null = null;
  for (;;) {
    const page: Awaited<ReturnType<typeof askWords>> = await (cypher ? askCypher : askWords)(
      atlas,
      { question, hidden, after },
    );
    // Everywhere answered in its place. Only a drive that changes can bring the folder back.
    if (page.underGone) return { found: { ...NOT_WHOLE.found, status: "gone" }, again: false };
    if (page.problem !== null) {
      // The query itself: only a drive that changes can make it right.
      return { found: { ...NOT_WHOLE.found, status: "failed" }, again: false };
    }
    // What an index still being built finds more of each time is not new.
    if (page.failed.length > 0 || unfinished(question, page)) return NOT_WHOLE;
    for (const domain of mute(page)) silent.add(domain);
    for (const domain of page.away) away.add(domain);
    for (const { id } of page.hits) hits.add(id);
    for (const link of linksIn(page)) links.add(link);
    if (page.next === null || hits.size >= KEPT_HITS) {
      return {
        found: {
          status: "ready",
          count: page.rows ?? (page.next === null ? hits.size : page.count),
          more: page.next !== null || mayLack(page) || links.size > KEPT_HITS,
          links: [...links].slice(0, KEPT_HITS),
          silent: [...silent, ...reach(atlas, question, hidden).out],
        },
        again: atlas.drives.some(({ domain }) => away.has(domain)),
      };
    }
    if (!goesOn()) return null;
    after = page.next;
  }
}

const logAsking = logFailure("journey.keptSearch");

/** When one search was asked, and when it is next. */
interface Turn {
  /** What it asks: with another question it is another search. */
  asks: string;
  askedAt: number;
  /** `null` while nothing says it would find anything else. */
  dueAt: number | null;
  /** How many answers in a row were not whole. */
  misses: number;
}

const soon = (turn: Turn, at: number) => {
  turn.dueAt = turn.dueAt === null ? at : Math.min(turn.dueAt, at);
};

const seen = () => typeof document === "undefined" || document.visibilityState !== "hidden";

export interface KeptSearchesInput {
  atlas: Atlas | null;
  /** The drives off the map, by `driveKey`. */
  hidden: readonly string[];
  searches: readonly SavedSearch[];
  tick: RiverTick;
  /** Somebody can see the answers: a flag or the Searches stone is on screen. */
  active: boolean;
}

export function useKeptSearches(input: KeptSearchesInput): KeptAnswers {
  const { atlas, searches, tick, active } = input;
  const [read, setRead] = useState<ReadonlyMap<string, { asks: string; found: Found }>>(new Map());
  const latest = useRef(input);
  latest.current = input;
  const turns = useRef(new Map<string, Turn>());
  const mounted = useRef(false);
  const busy = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** Another atlas, or other drives on the map: what is on its way answers something else. */
  const epoch = useRef(0);

  /** Ask what is due, one after another, then wait for what is due next. */
  const goOn = useCallback(async () => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
    if (busy.current) return;
    const maySee = () => mounted.current && latest.current.active && seen();
    busy.current = true;
    try {
      while (maySee()) {
        const { atlas, hidden, searches } = latest.current;
        if (atlas === null) return;
        const known = turns.current;
        turns.current = new Map(
          searches.map(({ id, question }) => {
            const [asks, turn] = [askedBy(question), known.get(id)];
            return [id, turn?.asks === asks ? turn : { asks, askedAt: 0, dueAt: 0, misses: 0 }];
          }),
        );
        let next: { search: SavedSearch; turn: Turn; dueAt: number } | null = null;
        for (const search of searches) {
          const turn = turns.current.get(search.id);
          if (turn === undefined || turn.dueAt === null) continue;
          if (elsewhere(atlas, search.question)) continue;
          if (next === null || turn.dueAt < next.dueAt) next = { search, turn, dueAt: turn.dueAt };
        }
        if (next === null) return;
        const { search, turn, dueAt } = next;
        const now = Date.now();
        if (dueAt > now) {
          timer.current = setTimeout(() => void goOn(), dueAt - now);
          return;
        }
        const [mine, { id, question }] = [epoch.current, search];
        turn.askedAt = now;
        turn.dueAt = null;
        const outcome = await find(atlas, question, hidden, maySee).catch(
          (error: unknown): Outcome => {
            logAsking(error);
            return { ...NOT_WHOLE, found: { ...NOT_WHOLE.found, status: "failed" } };
          },
        );
        if (mine !== epoch.current || turns.current.get(id) !== turn) continue;
        if (outcome === null) {
          // Nobody looks any more: asked again from its beginning when somebody does.
          turn.dueAt = now;
          continue;
        }
        turn.misses = outcome.again ? turn.misses + 1 : 0;
        if (outcome.again) {
          soon(turn, now + MINUTE * 2 ** Math.min(turn.misses - 1, MOST_DOUBLED));
        }
        const { asks } = turn;
        setRead((held) => {
          const before = held.get(id);
          const { found } = outcome;
          const last = before?.asks === asks ? before.found : null;
          const stands: Found =
            found.status === "ready" || last === null ? found : { ...last, status: found.status };
          // The same answer is the same value: nothing is drawn again.
          if (JSON.stringify(stands) === JSON.stringify(last)) return held;
          return new Map(held).set(id, { asks, found: stands });
        });
      }
    } finally {
      busy.current = false;
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    const look = () => void goOn();
    document.addEventListener("visibilitychange", look);
    return () => {
      mounted.current = false;
      document.removeEventListener("visibilitychange", look);
      if (timer.current !== null) clearTimeout(timer.current);
      timer.current = null;
    };
  }, [goOn]);

  // One that is forgotten leaves nothing behind: kept again, it is asked anew.
  useEffect(() => {
    const ids = new Set(searches.map(({ id }) => id));
    for (const id of turns.current.keys()) if (!ids.has(id)) turns.current.delete(id);
    setRead((held) => {
      const still = [...held].filter(([id]) => ids.has(id));
      return still.length === held.size ? held : new Map(still);
    });
  }, [searches]);

  const off = JSON.stringify([...input.hidden].sort());
  // biome-ignore lint/correctness/useExhaustiveDependencies: another atlas or other drives ask everything again.
  useEffect(() => {
    epoch.current += 1;
    for (const turn of turns.current.values()) turn.dueAt = 0;
  }, [atlas, off]);

  const heard = useRef(tick.seq);
  const revisions = useRef(new Map<string, string>());
  useEffect(() => {
    const count = tick.seq - heard.current;
    heard.current = tick.seq;
    const { atlas, hidden, searches } = latest.current;
    if (count <= 0 || atlas === null) return;
    const moved = new Set<string>();
    for (const { domain, revision } of tick.recent.slice(-count)) {
      if (revisions.current.get(domain) !== revision) moved.add(domain);
      revisions.current.set(domain, revision);
    }
    // More came than are kept: any drive may be among them.
    const any = count > tick.recent.length;
    for (const { id, question } of searches) {
      const turn = turns.current.get(id);
      if (turn === undefined) continue;
      if (any || reach(atlas, question, hidden).asked.some((domain) => moved.has(domain))) {
        soon(turn, turn.askedAt + MINUTE);
      }
    }
  }, [tick]);

  // After those above, so what they made due is asked in this turn.
  // biome-ignore lint/correctness/useExhaustiveDependencies: each of these may make something due.
  useEffect(() => {
    void goOn();
  }, [goOn, atlas, off, searches, tick, active]);

  return useMemo(() => {
    const answers: Record<string, KeptAnswer> = {};
    for (const { id, question, known } of searches) {
      if (elsewhere(atlas, question)) {
        answers[id] = { ...UNREAD, status: "elsewhere" };
        continue;
      }
      const one = read.get(id);
      if (one === undefined || one.asks !== askedBy(question)) {
        answers[id] = UNREAD;
        continue;
      }
      const before = known === null ? null : new Set(known);
      const { links } = one.found;
      const fresh = before === null ? [] : links.filter((link) => !before.has(link));
      answers[id] = { ...one.found, fresh };
    }
    return answers;
  }, [atlas, searches, read]);
}
