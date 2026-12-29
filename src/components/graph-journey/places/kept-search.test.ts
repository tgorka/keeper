/**
 * The kept searches (E06-REQ-30, E06-REQ-31; JP/AD-10) over the fixture's three drives and the real
 * {@link Atlas}: when each is asked, what is new in it, and what an answer that is not whole leaves
 * alone.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type {
  Cypher,
  GraphCypherOutput,
  GraphFindInput,
  GraphRiverInput,
  GraphSearchInput,
  GraphSearchOutput,
} from "@/lib/core/gen/operations";
import {
  findNodes,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  resetRiverFixture,
  riverFrame,
  TEAM_DOMAIN,
} from "../../../../dev/river-fixture";
import { growSearch, searchNodes } from "../../../../dev/river-search-fixture";
import { Atlas, byQuery, driveKey } from "../atlas";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import type { RiverTick } from "../use-river";
import type { SearchAnswer } from "../use-search";
import type { SavedSearch } from "./contract";
import {
  type KeptAnswer,
  keptOf,
  keptReading,
  lookedAt,
  UNREAD,
  useKeptSearches,
} from "./kept-search";
import { nameOf, newSearch, readOnStone } from "./kept-search-stone";

const MINUTE = 60_000;
const [TG, NEURA] = [RIVER_DOMAIN, TEAM_DOMAIN];
const words = (text: string, more: Partial<SearchQuestion> = {}): SearchQuestion => ({
  ...NO_QUESTION,
  text,
  ...more,
});
const cypher = (text: string): SearchQuestion => words(text, { how: "cypher" });
const search = (question: SearchQuestion, known: string[] | null = null): SavedSearch => ({
  ...newSearch(question),
  known,
});
const link = (domain: string, id: string) => `keeper://d/${domain}/node/${id}`;

type Answer = (operation: string, input: GraphSearchInput & Cypher) => unknown;

/** The fixture's drives; `answer` stands in for one operation, and `asked` is what was asked. */
function open(answer: Answer = () => undefined, away: string[] = []) {
  const asked: string[] = [];
  const now = { on: 0, most: 0 };
  const call = async (operation: string, given: unknown) => {
    const input = given as GraphSearchInput & Cypher;
    // The atlas reads the tops of the drives before it can lay their hits side by side.
    if (away.includes(input.target.domain)) {
      throw { code: "UNAVAILABLE", reason: "graph_unavailable", message: "no", retryable: true };
    }
    if (operation === "graph.river") return riverFrame(given as GraphRiverInput);
    if (operation === "graph.find") return findNodes(given as GraphFindInput);
    asked.push(`${input.text ?? input.query} ${input.target.domain}`);
    now.on += 1;
    now.most = Math.max(now.most, now.on);
    await new Promise((resolve) => setTimeout(resolve, 5));
    now.on -= 1;
    return answer(operation, input) ?? searchNodes(input);
  };
  const atlas = new Atlas({ call } as unknown as Pick<CoreClient, "call">, RIVER_DRIVES);
  return { atlas, asked, now, take: () => asked.splice(0) };
}

const REFUSED = { code: "UNAVAILABLE", reason: "storage", message: "no", retryable: true };
const NO_TICK: RiverTick = { seq: 0, event: null, recent: [] };

function moved(tick: RiverTick, domain: string, revision: string): RiverTick {
  const event = { domain, revision, changed: [], more: false };
  return { seq: tick.seq + 1, event, recent: [...tick.recent, event] };
}

interface Props {
  atlas: Atlas | null;
  hidden: readonly string[];
  searches: readonly SavedSearch[];
  tick: RiverTick;
  active: boolean;
}

function kept(first: Partial<Props>) {
  let props: Props = {
    atlas: null,
    hidden: [],
    searches: [],
    tick: NO_TICK,
    active: true,
    ...first,
  };
  const hook = renderHook((given: Props) => useKeptSearches(given), { initialProps: props });
  return {
    answer: (at = 0) => hook.result.current[props.searches[at].id],
    answers: () => hook.result.current,
    change(part: Partial<Props>) {
      props = { ...props, ...part };
      hook.rerender(props);
    },
    tick(domain: string, revision: string) {
      this.change({ tick: moved(props.tick, domain, revision) });
    },
    unmount: hook.unmount,
  };
}

const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

function seen(state: "visible" | "hidden") {
  vi.spyOn(document, "visibilityState", "get").mockReturnValue(state);
  act(() => void document.dispatchEvent(new Event("visibilitychange")));
}

// What asks a query comes with the first one, and no clock of a test's moves that on.
beforeAll(() => byQuery());
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  resetRiverFixture();
  growSearch();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("asking", () => {
  it("asks each once when the map opens, one after another, and says what it finds", async () => {
    const { atlas, take, now } = open();
    const searches = [
      search(words("bosman")),
      search(words("harbor", { drives: [driveKey(NEURA)] })),
    ];
    const hook = kept({ atlas, searches });
    expect(hook.answer()).toBe(UNREAD);
    await pass(1000);
    expect(take()).toEqual([
      "bosman tgdrive",
      "bosman neuradrive",
      "bosman makidrive",
      "harbor neuradrive",
    ]);
    // Three drives answer one question together; two questions never overlap.
    expect(now.most).toBe(3);
    expect(hook.answer()).toEqual({
      status: "ready",
      count: 1,
      more: false,
      links: [link("tgdrive", "f-search-bosman")],
      fresh: [],
      silent: [],
    });
    expect(hook.answer(1).links.every((one) => one.startsWith("keeper://d/neuradrive/"))).toBe(
      true,
    );
    await pass(30 * MINUTE);
    expect(take()).toEqual([]);
  });

  it("asks again when a drive it asks moves, at most once a minute", async () => {
    const { atlas, take } = open();
    const only = search(words("berth", { drives: [driveKey(TG)] }));
    const hook = kept({ atlas, searches: [only] });
    await pass(1000);
    take();
    hook.tick("neuradrive", "r1");
    hook.tick("tgdrive", "r1");
    hook.tick("tgdrive", "r2");
    await pass(MINUTE - 2000);
    expect(take()).toEqual([]);
    await pass(2000);
    expect(take()).toEqual(["berth tgdrive"]);
    // The same revision said twice is no move; another drive's is none of this question's.
    hook.tick("tgdrive", "r2");
    hook.tick("neuradrive", "r2");
    await pass(5 * MINUTE);
    expect(take()).toEqual([]);
    // Long after the last asking a move is followed at once.
    hook.tick("tgdrive", "r3");
    await pass(50);
    expect(take()).toEqual(["berth tgdrive"]);
  });

  it("asks nothing while nobody can see the answer, and what moved meanwhile once they can", async () => {
    const { atlas, take } = open();
    const only = search(words("berth", { drives: [driveKey(TG)] }));
    const hook = kept({ atlas, searches: [only], active: false });
    await pass(1000);
    expect(take()).toEqual([]);
    hook.change({ active: true });
    await pass(1000);
    expect(take()).toEqual(["berth tgdrive"]);
    seen("hidden");
    hook.tick("tgdrive", "r1");
    await pass(10 * MINUTE);
    expect(take()).toEqual([]);
    seen("visible");
    await pass(50);
    expect(take()).toEqual(["berth tgdrive"]);
    hook.tick("tgdrive", "r2");
    hook.unmount();
    await pass(10 * MINUTE);
    expect(take()).toEqual([]);
  });

  it("asks everything anew over other drives, and drops what was on its way", async () => {
    const { atlas, take } = open();
    const hook = kept({ atlas, searches: [search(words("berth"))] });
    await pass(2);
    hook.change({ hidden: [driveKey(TG)] });
    await pass(1000);
    expect(take().slice(-2)).toEqual(["berth neuradrive", "berth makidrive"]);
    expect(hook.answer().links.some((one) => one.startsWith("keeper://d/tgdrive/"))).toBe(false);
    expect(hook.answer().silent).toEqual(["tgdrive"]);
  });

  it("asks the drives it names though they are off the map, and follows them", async () => {
    const { atlas, take } = open();
    const only = search(words("berth", { drives: [driveKey(TG)] }));
    const hook = kept({ atlas, searches: [only], hidden: [driveKey(TG)] });
    await pass(1000);
    expect(take()).toEqual(["berth tgdrive"]);
    expect(hook.answer()).toMatchObject({ status: "ready", silent: [] });
    expect(hook.answer().count).toBeGreaterThan(0);
    await pass(MINUTE);
    hook.tick("tgdrive", "r1");
    await pass(50);
    expect(take()).toEqual(["berth tgdrive"]);
  });

  it("asks one that was forgotten anew when it is kept again", async () => {
    const { atlas, take } = open();
    const one = search(words("bosman"));
    const hook = kept({ atlas, searches: [one] });
    await pass(1000);
    take();
    hook.change({ searches: [] });
    await pass(MINUTE);
    hook.change({ searches: [one] });
    expect(hook.answer()).toBe(UNREAD);
    await pass(1000);
    expect(take()).toHaveLength(3);
    expect(hook.answer().status).toBe("ready");
  });

  it("asks one whose question changed, and forgets one that is gone", async () => {
    const { atlas, take } = open();
    const first = search(words("bosman"));
    const hook = kept({ atlas, searches: [first] });
    await pass(1000);
    take();
    hook.change({ searches: [{ ...first, question: words("crane") }] });
    expect(hook.answer()).toBe(UNREAD);
    await pass(1000);
    expect(take()).toHaveLength(3);
    expect(hook.answer().count).toBeGreaterThan(0);
    hook.change({ searches: [] });
    expect(hook.answers()).toEqual({});
  });
});

describe("what is new", () => {
  it("is what was not there at the last look, and nothing is before one", async () => {
    const { atlas, take } = open();
    const one = search(words("berth", { drives: [driveKey(TG)] }));
    const hook = kept({ atlas, searches: [one] });
    await pass(1000);
    const { links } = hook.answer();
    expect(links.length).toBeGreaterThan(3);
    expect(hook.answer().fresh).toEqual([]);
    take();
    hook.change({ searches: [{ ...one, known: links.slice(2) }] });
    expect(hook.answer().fresh).toEqual(links.slice(0, 2));
    expect(keptReading(hook.answer())).toMatchObject({ tone: "fresh", text: "2 new" });
    // The person opened it and left: nothing is asked for that.
    const looked = lookedAt({ ...one, known: links.slice(2) }, hook.answer());
    hook.change({ searches: [looked as SavedSearch] });
    expect(hook.answer().fresh).toEqual([]);
    expect(take()).toEqual([]);
  });

  it("is counted among the nodes of a query's table, and its rows are the count", async () => {
    const placed = (id: string) => ({
      node: { ...riverFrame({ target: TG } as GraphRiverInput).stones[0].node, id },
      incoming: 0,
      path: [],
    });
    const cell = (kind: string, text: string, ids: string[] = []) => ({
      kind,
      text,
      nodes: ids.map((id) => {
        const one = placed(id);
        return { ...one, node: { ...one.node, link: link("tgdrive", id) } };
      }),
    });
    const { atlas } = open((operation, input) => {
      if (operation !== "graph.cypher") return undefined;
      const rows =
        input.target.domain === "tgdrive"
          ? [
              [cell("node", "Plan", ["a"]), cell("integer", "3")],
              [cell("node", "Brief", ["b"]), cell("integer", "1")],
              [cell("null", ""), cell("integer", "9")],
            ]
          : [];
      return {
        ok: true,
        domain: input.target.domain,
        revision: "1",
        columns: ["n", "links"],
        rows,
        truncated: false,
        elapsed_ms: 1,
        problem: null,
      } as unknown as GraphCypherOutput;
    });
    const table = search(cypher("MATCH (n) RETURN n, 1"), [link("tgdrive", "a")]);
    const hook = kept({ atlas, searches: [table] });
    await pass(1000);
    expect(hook.answer()).toMatchObject({
      status: "ready",
      count: 3,
      links: [link("tgdrive", "a"), link("tgdrive", "b")],
      fresh: [link("tgdrive", "b")],
    });
  });

  it("is read among the first 200 hits, in pages, of a search that finds more", async () => {
    const many = (input: GraphSearchInput): GraphSearchOutput => {
      const from = Number(input.after ?? 0);
      const [like] = searchNodes({ ...input, text: "harbor", after: undefined }).hits;
      return {
        ...searchNodes({ ...input, text: "harbor", after: undefined }),
        count: 450,
        next: from + 100 < 450 ? String(from + 100) : null,
        hits: Array.from({ length: 100 }, (_, i) => {
          const id = `n${from + i}`;
          const node = { ...like.placed?.node, id, link: link("tgdrive", id) };
          return { ...like, placed: { ...like.placed, node } } as typeof like;
        }),
      };
    };
    const { atlas, take } = open((_, input) => many(input));
    const hook = kept({
      atlas,
      searches: [search(words("harbor", { drives: [driveKey(TG)] }), [])],
    });
    await pass(1000);
    expect(take()).toHaveLength(2);
    expect(hook.answer()).toMatchObject({ count: 450, more: true });
    expect(hook.answer().links).toHaveLength(200);
    expect(keptReading(hook.answer()).text).toBe("200+ new");
    expect(keptReading({ ...hook.answer(), fresh: [] }).text).toBe("200+ results");
  });
});

describe("an answer that is not whole", () => {
  it("moves nothing, and is asked for again though no drive moves", async () => {
    let broken = "";
    const { atlas, take } = open((_, input) => {
      if (broken === "all" || broken === input.target.domain) throw REFUSED;
      return undefined;
    });
    vi.spyOn(console, "error").mockImplementation(() => {});
    const one = search(words("berth"), []);
    const hook = kept({ atlas, searches: [one] });
    await pass(1000);
    const whole = hook.answer();
    expect(whole.status).toBe("ready");

    broken = "neuradrive";
    hook.tick("tgdrive", "r1");
    await pass(MINUTE);
    expect(hook.answer()).toEqual({ ...whole, status: "partial" });
    expect(keptReading(hook.answer())).toMatchObject({ tone: "quiet", text: "Not checked" });
    expect(lookedAt(one, hook.answer())).toBeNull();

    broken = "all";
    await pass(MINUTE);
    expect(hook.answer()).toEqual({ ...whole, status: "failed" });
    // Ever more rarely while it stays so.
    take();
    await pass(MINUTE);
    expect(take()).toEqual([]);
    await pass(MINUTE);
    expect(take()).not.toEqual([]);

    broken = "";
    await pass(4 * MINUTE);
    expect(hook.answer()).toEqual(whole);
  });

  it("is one from an index still being built", async () => {
    let building = true;
    const { atlas } = open((_, input) => {
      const output = searchNodes(input);
      return building ? { ...output, index: { ...output.index, words: "building" } } : output;
    });
    const hook = kept({ atlas, searches: [search(words("berth"), [])] });
    await pass(1000);
    expect(hook.answer()).toMatchObject({ status: "partial", links: [], fresh: [] });
    building = false;
    await pass(MINUTE);
    expect(hook.answer().status).toBe("ready");
  });

  it("is whole without a drive that is not here yet, which is asked once it may be", async () => {
    const away = [NEURA.domain];
    const { atlas, take } = open(undefined, away);
    const hook = kept({ atlas, searches: [search(words("berth"), [])] });
    await pass(1000);
    expect(hook.answer()).toMatchObject({ status: "ready", silent: ["neuradrive"] });
    take();
    // The map found it again: no drive moved for that.
    away.length = 0;
    atlas.forget(NEURA);
    await pass(MINUTE);
    expect(take()).toContain("berth neuradrive");
    expect(hook.answer().silent).toEqual([]);
  });

  it("is one that only a drive not here yet could give, until it comes", async () => {
    const away = [NEURA.domain];
    const { atlas } = open(undefined, away);
    const only = search(words("berth", { drives: [driveKey(NEURA)] }), []);
    const hook = kept({ atlas, searches: [only] });
    await pass(1000);
    expect(hook.answer().status).toBe("partial");
    away.length = 0;
    await pass(MINUTE);
    expect(hook.answer().status).toBe("ready");
  });

  it("is everywhere's, in the place of a folder that is gone, until that comes back", async () => {
    let there = true;
    const { atlas, take } = open((operation, input) => {
      if (operation === "graph.view_node" || input.collection !== undefined) {
        if (there) return searchNodes({ ...input, text: "berth", collection: undefined });
        throw { code: "NOT_FOUND", reason: "node_not_found", message: "no", retryable: false };
      }
      return undefined;
    });
    const under = { id: "n-plans", title: "Harbor plans", drives: [driveKey(TG)] };
    const one = search(words("berth", { under }), []);
    const hook = kept({ atlas, searches: [one] });
    await pass(1000);
    const whole = hook.answer();
    expect(whole.status).toBe("ready");

    there = false;
    hook.tick("tgdrive", "r1");
    await pass(MINUTE);
    expect(hook.answer()).toEqual({ ...whole, status: "gone" });
    expect(keptReading(hook.answer())).toMatchObject({
      tone: "quiet",
      text: "Its folder is gone",
    });
    expect(lookedAt(one, hook.answer())).toBeNull();
    // Only its drive can bring it back: nothing is asked until that moves.
    take();
    await pass(30 * MINUTE);
    expect(take()).toEqual([]);
    there = true;
    hook.tick("tgdrive", "r2");
    await pass(50);
    expect(hook.answer()).toEqual(whole);
  });

  it("is a query with a mistake in it, which waiting does not mend", async () => {
    const { atlas, take } = open((operation, input) =>
      operation === "graph.cypher"
        ? {
            ok: true,
            domain: input.target.domain,
            revision: "1",
            columns: [],
            rows: [],
            truncated: false,
            elapsed_ms: 1,
            problem: { message: "Unknown relation", at: 0, length: 1 },
          }
        : undefined,
    );
    const hook = kept({ atlas, searches: [search(cypher("MATCH (n)-[:gone]->() RETURN n"))] });
    await pass(1000);
    expect(hook.answer().status).toBe("failed");
    take();
    await pass(30 * MINUTE);
    expect(take()).toEqual([]);
  });
});

describe("lookedAt", () => {
  const [a, b, c] = ["a", "b", "c"].map((id) => link("tgdrive", id));
  const neura = link("neuradrive", "n");
  const answer = (links: string[], more: Partial<KeptAnswer> = {}): KeptAnswer => ({
    status: "ready",
    count: links.length,
    more: false,
    links,
    fresh: [],
    ...more,
  });
  const one = (known: string[] | null) => search(words("harbor"), known);

  it("keeps what the answer holds, and nothing when that is known already", () => {
    expect(lookedAt(one(null), answer([a, b]))?.known).toEqual([a, b]);
    expect(lookedAt(one([b, c]), answer([a, b]))?.known).toEqual([a, b]);
    expect(lookedAt(one(null), answer([]))?.known).toEqual([]);
    expect(lookedAt(one([b, a]), answer([a, b]))).toBeNull();
    expect(lookedAt(one([]), answer([]))).toBeNull();
    expect(lookedAt(one([a]), UNREAD)).toBeNull();
  });

  it("still knows what is only out of sight: past the first hits, or in a drive off the map", () => {
    expect(lookedAt(one([c, neura]), answer([a], { more: true }))?.known).toEqual([a, c, neura]);
    expect(lookedAt(one([c, neura]), answer([a], { silent: ["neuradrive"] }))?.known).toEqual([
      a,
      neura,
    ]);
    const known = Array.from({ length: 400 }, (_, i) => link("tgdrive", `old${i}`));
    expect(lookedAt(one(known), answer([a], { more: true }))?.known).toHaveLength(400);
  });
});

describe("what stands on the search stone", () => {
  const { atlas } = open();
  const plain: SearchAnswer = {
    question: words("harbor"),
    gone: null,
    status: "ready",
    hits: [],
    about: [],
    count: 0,
    drives: [],
    table: null,
    index: null,
    beyond: false,
    cut: null,
    apart: [],
    notes: [],
    problem: null,
    error: null,
    partial: null,
    slow: [],
    away: [],
    nowhere: false,
    more: false,
    rest: false,
  };
  const known = [link("tgdrive", "a"), link("neuradrive", "n")];
  const left = (more: Partial<SearchAnswer>, hidden: string[] = []) => {
    const read = readOnStone(atlas, { ...plain, ...more }, hidden);
    return read === null ? null : lookedAt(search(words("harbor"), known), read)?.known;
  };

  it("makes known what it holds, less what could not be heard", () => {
    expect(left({})).toEqual([]);
    expect(left({ away: ["neuradrive"] })).toEqual([known[1]]);
    expect(left({}, [driveKey(TG)])).toEqual([known[0]]);
    // More than was counted, or a query whose search may have missed some: what is known stays.
    expect(left({ beyond: true })).toBeUndefined();
    expect(
      left({ notes: ["Some files are not read yet, so a row may be missing."] }),
    ).toBeUndefined();
    // Named, it is asked though it is off the map.
    expect(left({ question: words("harbor", { drives: [driveKey(TG)] }) }, [driveKey(TG)])).toEqual(
      [],
    );
  });

  it("moves nothing while it is not the whole answer to what was kept", () => {
    const building = { words: "building", meaning: "absent", indexed: 1, total: 9 } as const;
    expect(left({ index: building })).toBeNull();
    expect(left({ nowhere: true, away: ["tgdrive"] })).toBeNull();
    expect(left({ partial: "keeper could not read tgdrive here." })).toBeNull();
    expect(left({ slow: ["tgdrive"] })).toBeNull();
    expect(left({ gone: { id: "n-plans", title: "Harbor plans" } })).toBeUndefined();
  });
});

describe("a search to keep", () => {
  it("is named by its words, its sentence or its first line, on one short line", () => {
    expect(nameOf(words("  harbor   fees "))).toBe("harbor fees");
    expect(nameOf(cypher("MATCH (n)\nRETURN n"))).toBe("MATCH (n)");
    const sentence = "Files linked from Harbor plan";
    expect(nameOf({ ...cypher("MATCH (n) RETURN n"), sentence })).toBe(sentence);
    const long = nameOf(words("berth ".repeat(40)));
    expect([...long].length).toBeLessThanOrEqual(80);
    expect(long.endsWith("…")).toBe(true);
    expect(newSearch(words("harbor"), " Fees ").name).toBe("Fees");
    expect(newSearch(words("harbor"), " ").name).toBe("harbor");
  });

  it("is the same one however its question came back, and another when it asks something else", () => {
    const question = words("harbor", {
      drives: [driveKey(NEURA), driveKey(TG)],
      under: { id: "n-work", title: "Work" },
      tags: ["b", "a"],
    });
    const one = newSearch(question);
    // As Rust gives it back: its fields by name.
    const back = JSON.parse(
      JSON.stringify(Object.fromEntries(Object.entries(one.question).sort())),
    ) as SearchQuestion;
    const kept = [{ ...one, name: "Fees", question: back }];
    const same = {
      ...question,
      text: "harbor ",
      drives: [driveKey(TG), driveKey(NEURA)],
      under: { id: "n-work", title: "Work, renamed" },
      tags: ["a", "b"],
    };
    expect(keptOf(kept, same)).toBe(kept[0]);
    expect(newSearch(same).id).toBe(one.id);
    for (const other of [
      { ...question, how: "words" as const },
      { ...question, drives: null },
      { ...question, tags: [] },
      { ...question, text: "harbour" },
    ]) {
      expect(keptOf(kept, other)).toBeNull();
      expect(newSearch(other).id).not.toBe(one.id);
    }
    expect(one.id.length).toBeLessThan(40);
  });
});
