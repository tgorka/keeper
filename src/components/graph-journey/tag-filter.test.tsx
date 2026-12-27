/**
 * Tag autocomplete and tag negation (`#tag` ↔ `−#tag`) across River stones, `All drives`, and the
 * sky search bar (`filters.tsx`, `finder.tsx`, `tag-input.tsx`, `find-rules.ts`, `atlas.ts`, `search-bar.tsx`).
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  GraphFindInput,
  GraphSearchInput,
  GraphVocabularyOutput,
} from "@/lib/core/gen/operations";
import { isQuestion } from "@/lib/places/kept";
import { HOME_DOMAIN, RIVER_DOMAIN, RIVER_IDS, TEAM_DOMAIN } from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import { Atlas, driveKey } from "./atlas";
import {
  addTagFilter,
  MAX_FILTERS,
  parseTagInput,
  removeTagFilter,
  toggleTagFilter,
} from "./find-rules";
import { searchId } from "./places/kept-search";
import { asks } from "./places/visits";
import { FACE_FILTER } from "./pressed";
import { keepRecent, readRecent, withRecent } from "./recent-searches";
import RiverView from "./river-view";
import { namedFilters } from "./search-bar";
import { NO_QUESTION, type SearchQuestion } from "./search-question";
import { filterTagOptions } from "./tag-input";

beforeAll(() => FACE_FILTER.load());

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneButton = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};

const finds = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.find").map((c) => c.input as GraphFindInput);

const searches = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.search").map((c) => c.input as GraphSearchInput);

function vocabOf(
  domain: string,
  tags: { text: string; count: number }[],
  revision = "1",
): GraphVocabularyOutput {
  return {
    ok: true,
    domain,
    revision,
    kinds: [],
    relations: [],
    joins: [],
    properties: [],
    tags,
    functions: [],
  };
}

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

describe("tag input parsing and state transitions (find-rules)", () => {
  it("parses include and exclude prefixes (-, !, −, #)", () => {
    expect(parseTagInput("harbor")).toEqual({ tag: "harbor", exclude: false });
    expect(parseTagInput("#Harbor / Walk")).toEqual({ tag: "harbor/walk", exclude: false });
    expect(parseTagInput("-recording/silence")).toEqual({
      tag: "recording/silence",
      exclude: true,
    });
    expect(parseTagInput("!#Recording")).toEqual({ tag: "recording", exclude: true });
    expect(parseTagInput("−#work")).toEqual({ tag: "work", exclude: true });
    expect(parseTagInput("-")).toBeNull();
    expect(parseTagInput("!!")).toBeNull();
    expect(parseTagInput("#---")).toBeNull();
  });

  it("moves tags cleanly across include/exclude lists and enforces MAX_FILTERS", () => {
    let state = { tags: [] as string[], excludedTags: [] as string[] };
    let added = addTagFilter(state, "#recording");
    expect(added).toEqual({ tags: ["recording"], excludedTags: [], notice: null });
    state = { tags: added.tags, excludedTags: added.excludedTags };

    // Negating an already-included tag moves it to excludedTags.
    added = addTagFilter(state, "-recording");
    expect(added).toEqual({ tags: [], excludedTags: ["recording"], notice: null });
    state = { tags: added.tags, excludedTags: added.excludedTags };

    // Toggling switches polarity back and forth.
    let toggled = toggleTagFilter(state, "recording", true);
    expect(toggled).toEqual({ tags: ["recording"], excludedTags: [], notice: null });
    toggled = toggleTagFilter(toggled, "recording", false);
    expect(toggled).toEqual({ tags: [], excludedTags: ["recording"], notice: null });

    // Removing deletes from the targeted polarity list.
    expect(removeTagFilter(toggled, "recording", true)).toEqual({ tags: [], excludedTags: [] });

    // Enforces MAX_FILTERS on excludedTags too.
    const full = {
      tags: ["extra"],
      excludedTags: Array.from({ length: MAX_FILTERS }, (_, i) => `t${i}`),
    };
    const over = toggleTagFilter(full, "extra", false);
    expect(over.notice).toBe(`At most ${MAX_FILTERS} excluded tags.`);
    expect(over.tags).toEqual(["extra"]);
    expect(over.excludedTags).toHaveLength(MAX_FILTERS);

    // Picking a canonical punctuation-prefixed tag from dropdown preserves its leading symbol.
    expect(addTagFilter({ tags: [], excludedTags: [] }, "!urgent", false)).toEqual({
      tags: ["!urgent"],
      excludedTags: [],
      notice: null,
    });
    expect(addTagFilter({ tags: [], excludedTags: [] }, "-draft", true)).toEqual({
      tags: [],
      excludedTags: ["-draft"],
      notice: null,
    });
  });

  it("filters tag options with prefix matches before substring matches and tracks negation", () => {
    const all = [
      { text: "work", count: 10 },
      { text: "recording/silence", count: 8 },
      { text: "recording", count: 6 },
      { text: "my-recording", count: 9 },
    ];
    // Empty query hides already-used tags from both lists.
    expect(filterTagOptions(all, "", ["work"], ["recording/silence"])).toEqual({
      options: [
        { text: "recording", count: 6 },
        { text: "my-recording", count: 9 },
      ],
      negating: false,
      query: "",
    });
    // Bare `-` shows included tags so user can negate them consistently with `-r`.
    expect(filterTagOptions(all, "-", ["recording"], ["recording/silence"]).options).toEqual([
      { text: "work", count: 10 },
      { text: "recording", count: 6 },
      { text: "my-recording", count: 9 },
    ]);
    // Whitespace after `-` and `#` is trimmed cleanly (`- #rec` matches `rec`).
    expect(filterTagOptions(all, "# rec", [], []).options.map((t) => t.text)).toEqual([
      "recording/silence",
      "recording",
      "my-recording",
    ]);
    expect(filterTagOptions(all, "- #rec", [], [])).toEqual({
      options: [
        { text: "recording/silence", count: 8 },
        { text: "recording", count: 6 },
        { text: "my-recording", count: 9 },
      ],
      negating: true,
      query: "rec",
    });
    // Typing ignores leading `-` and `#`, ranks prefix before substring, preserves order within bucket.
    expect(filterTagOptions(all, "-#rec", ["recording"], [])).toEqual({
      options: [
        { text: "recording/silence", count: 8 },
        { text: "recording", count: 6 },
        { text: "my-recording", count: 9 },
      ],
      negating: true,
      query: "rec",
    });
  });

  it("keeps persistence and hash compatibility across kept-search, visits, kept, and recent-searches", () => {
    const legacy = { ...NO_QUESTION, text: "harbor", tags: ["work"] };
    delete (legacy as Partial<SearchQuestion>).excludedTags;
    const modern: SearchQuestion = { ...NO_QUESTION, text: "harbor", tags: ["work"] };
    const negated: SearchQuestion = {
      ...NO_QUESTION,
      text: "harbor",
      tags: ["work"],
      excludedTags: ["silence"],
    };

    expect(searchId(legacy)).toBe(searchId(modern));
    expect(searchId(negated)).not.toBe(searchId(modern));
    expect(asks(legacy)).toBe(asks(modern));
    expect(asks(negated)).not.toBe(asks(modern));
    expect(isQuestion(legacy)).toBe(true);
    expect(isQuestion(negated)).toBe(true);
    expect(isQuestion({ ...negated, excludedTags: [42] })).toBe(false);

    // Recent searches deduplicate legacy (undefined excludedTags) against modern ([]), and persist excludedTags.
    const held = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => held.get(k) ?? null,
      setItem: (k: string, v: string) => {
        held.set(k, v);
      },
      removeItem: (k: string) => {
        held.delete(k);
      },
      clear: () => held.clear(),
    });
    try {
      const deduped = withRecent(withRecent([], legacy, 2), modern, 5);
      expect(deduped).toHaveLength(1);
      expect(deduped[0].found).toBe(5);
      const saved = withRecent(deduped, negated, 1);
      expect(saved).toHaveLength(2);
      keepRecent(saved);
      expect(readRecent()[0].question.excludedTags).toEqual(["silence"]);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe("Atlas.tags across single drive and All drives", () => {
  it("merges tags across visible drives, sums counts, skips hidden/away drives, and caches per revision", async () => {
    let vocabCalls = 0;
    const transport = riverTransport({
      domains: [RIVER_DOMAIN, TEAM_DOMAIN, HOME_DOMAIN],
      answer: (operation, input) => {
        if (operation !== "graph.vocabulary") return undefined;
        vocabCalls += 1;
        const domain = (input as { target: { domain: string } }).target.domain;
        if (domain === RIVER_DOMAIN.domain) {
          return vocabOf(domain, [
            { text: "harbor", count: 3 },
            { text: "alpha", count: 2 },
          ]);
        }
        if (domain === TEAM_DOMAIN.domain) {
          return vocabOf(domain, [
            { text: "harbor", count: 4 },
            { text: "zeta", count: 2 },
          ]);
        }
        throw { code: "NOT_FOUND", reason: "graph_unavailable", message: "away", retryable: false };
      },
    });
    const atlas = new Atlas(createCoreClient(transport), [RIVER_DOMAIN, TEAM_DOMAIN, HOME_DOMAIN]);

    // Merged across all active drives (HOME_DOMAIN away skipped gracefully).
    expect(await atlas.tags([])).toEqual([
      { text: "harbor", count: 7 },
      { text: "alpha", count: 2 },
      { text: "zeta", count: 2 },
    ]);
    const afterFirst = vocabCalls;

    // Cached for unchanged revision on visible drives.
    expect(await atlas.tags([driveKey(HOME_DOMAIN)])).toEqual([
      { text: "harbor", count: 7 },
      { text: "alpha", count: 2 },
      { text: "zeta", count: 2 },
    ]);
    expect(vocabCalls).toBe(afterFirst);

    // Hiding TEAM_DOMAIN leaves RIVER_DOMAIN's tags only.
    expect(await atlas.tags([driveKey(TEAM_DOMAIN), driveKey(HOME_DOMAIN)])).toEqual([
      { text: "harbor", count: 3 },
      { text: "alpha", count: 2 },
    ]);

    // Narrowing by explicit drive keys (for SearchBar).
    expect(await atlas.tags([], [driveKey(TEAM_DOMAIN)])).toEqual([
      { text: "harbor", count: 4 },
      { text: "zeta", count: 2 },
    ]);

    // Invalidating one drive refreshes only that drive.
    atlas.forget(TEAM_DOMAIN);
    await atlas.tags([driveKey(HOME_DOMAIN)]);
    expect(vocabCalls).toBe(afterFirst + 1);
  });

  it("does not cache transient vocabulary failures and does not let stale in-flight calls rewind forget()", async () => {
    let calls = 0;
    let releaseFirst: ((v: GraphVocabularyOutput) => void) | null = null;
    const transport = riverTransport({
      domains: [RIVER_DOMAIN],
      answer: (operation) => {
        if (operation !== "graph.vocabulary") return undefined;
        calls += 1;
        if (calls === 1) throw new Error("temporary failure");
        if (calls === 2) {
          return new Promise<GraphVocabularyOutput>((resolve) => {
            releaseFirst = resolve;
          });
        }
        return vocabOf(RIVER_DOMAIN.domain, [{ text: "fresh", count: 9 }], "2");
      },
    });
    const atlas = new Atlas(createCoreClient(transport), [RIVER_DOMAIN]);

    // First call fails transiently -> returns empty and is NOT cached.
    expect(await atlas.tags([])).toEqual([]);

    // Second call hangs in flight at revision 1 while forget() invalidates and a third call loads rev 2.
    const stalePromise = atlas.tags([]);
    atlas.forget(RIVER_DOMAIN);
    expect(await atlas.tags([])).toEqual([{ text: "fresh", count: 9 }]);

    // Resolving the stale rev-1 call must not evict or rewind the cached rev-2 tags.
    (releaseFirst as ((v: GraphVocabularyOutput) => void) | null)?.(
      vocabOf(RIVER_DOMAIN.domain, [{ text: "stale", count: 1 }], "1"),
    );
    await stalePromise;
    expect(await atlas.tags([])).toEqual([{ text: "fresh", count: 9 }]);
    expect(calls).toBe(3);

    // When `queries` is false (phone/tablet D-116), `atlas.tags()` returns [] without calling graph.vocabulary.
    const quiet = new Atlas(createCoreClient(transport), [RIVER_DOMAIN], false);
    expect(await quiet.tags([])).toEqual([]);
    expect(calls).toBe(3);
  });
});

describe("stone tag filter autocomplete and negation UI", () => {
  async function openStoneFilter(options: RiverTransportOptions = {}) {
    const t = rig(options);
    render(<RiverView />);
    await waitFor(() => expect(stoneButton(RIVER_IDS.root)).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Filter in tgdrive" }));
    const chips = await within(screen.getByTestId("journey-map-filter")).findByRole("group", {
      name: "Filters",
    });
    const input = within(chips).getByRole("combobox", { name: "Filter by tag" });
    return { t, chips, input };
  }

  it("shows all available tags on focus, filters live, supports keyboard selection without stealing focus, and Escape closes only the popover", async () => {
    const { t, input } = await openStoneFilter({
      answer: (op, inp) => {
        if (op !== "graph.vocabulary") return undefined;
        const domain = (inp as { target: { domain: string } }).target.domain;
        return vocabOf(domain, [
          { text: "harbor", count: 5 },
          { text: "recording/silence", count: 4 },
          { text: "recording", count: 2 },
          { text: "work", count: 1 },
        ]);
      },
    });

    input.focus();
    fireEvent.focus(input);
    const listbox = await screen.findByRole("listbox", { name: "Available tags" });
    expect(
      within(listbox)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["#harbor5", "#recording/silence4", "#recording2", "#work1"]);

    // Escape closes the popover without closing the filter bar.
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByRole("listbox", { name: "Available tags" })).toBeNull();
    expect(screen.getByTestId("journey-map-filter")).toBeInTheDocument();

    // Typing filters live (ignoring leading `#`) and keyboard ArrowDown + Enter picks the highlighted tag.
    fireEvent.change(input, { target: { value: "#rec" } });
    const filtered = await screen.findByRole("listbox", { name: "Available tags" });
    expect(
      within(filtered)
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual(["#recording/silence4", "#recording2"]);
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(input).toHaveFocus();
    expect(input).toHaveValue("");
    await waitFor(() => expect(finds(t)[finds(t).length - 1]?.tags).toEqual(["recording"]));
    expect(
      screen.getByRole("button", { name: "Include #recording — click to exclude" }),
    ).toBeInTheDocument();
  });

  it("supports clicking an option, -tag / !tag negation, clicking a chip to toggle include ↔ exclude, and × to remove", async () => {
    const { t, input } = await openStoneFilter({
      answer: (op, inp) => {
        if (op !== "graph.vocabulary") return undefined;
        const domain = (inp as { target: { domain: string } }).target.domain;
        return vocabOf(domain, [
          { text: "harbor", count: 5 },
          { text: "recording/silence", count: 4 },
          { text: "work", count: 2 },
        ]);
      },
    });

    // Click option from dropdown to include `#harbor`.
    input.focus();
    fireEvent.focus(input);
    const optHarbor = await screen.findByRole("option", { name: /#harbor/ });
    fireEvent.mouseDown(optHarbor);
    fireEvent.click(optHarbor);
    expect(input).toHaveFocus();
    await waitFor(() => expect(finds(t)[finds(t).length - 1]?.tags).toEqual(["harbor"]));

    // Click `#harbor` chip toggle -> switches to excluded `−#harbor`!
    const includeBtn = screen.getByRole("button", { name: "Include #harbor — click to exclude" });
    fireEvent.click(includeBtn);
    await waitFor(() => {
      const last = finds(t)[finds(t).length - 1];
      expect(last?.tags).toBeUndefined();
      expect(last?.excluded_tags).toEqual(["harbor"]);
    });
    const excludeBtn = screen.getByRole("button", { name: "Exclude #harbor — click to include" });
    expect(excludeBtn).toHaveTextContent("−#harbor");

    // Click `−#harbor` again -> toggles back to `#harbor`!
    fireEvent.click(excludeBtn);
    await waitFor(() => {
      const last = finds(t)[finds(t).length - 1];
      expect(last?.tags).toEqual(["harbor"]);
      expect(last?.excluded_tags).toBeUndefined();
    });

    // Type `-rec` and click option -> adds `−#recording/silence` as excluded!
    fireEvent.change(input, { target: { value: "-rec" } });
    const optNeg = await screen.findByRole("option", { name: "Exclude #recording/silence, 4" });
    fireEvent.mouseDown(optNeg);
    fireEvent.click(optNeg);
    await waitFor(() => {
      const last = finds(t)[finds(t).length - 1];
      expect(last?.tags).toEqual(["harbor"]);
      expect(last?.excluded_tags).toEqual(["recording/silence"]);
    });

    // Type `!work` + Enter directly -> adds `−#work` as excluded!
    fireEvent.change(input, { target: { value: "!work" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() =>
      expect(finds(t)[finds(t).length - 1]?.excluded_tags).toEqual(["recording/silence", "work"]),
    );

    // Clicking the separate `×` button removes only that tag.
    fireEvent.click(screen.getByRole("button", { name: "Remove excluded #work" }));
    await waitFor(() =>
      expect(finds(t)[finds(t).length - 1]?.excluded_tags).toEqual(["recording/silence"]),
    );
    fireEvent.click(screen.getByRole("button", { name: "Remove #harbor" }));
    await waitFor(() => {
      const last = finds(t)[finds(t).length - 1];
      expect(last?.tags).toBeUndefined();
      expect(last?.excluded_tags).toEqual(["recording/silence"]);
    });

    // Keyboard toggle keeps focus on the toggled chip instead of dropping to document.body.
    const exclChip = screen.getByRole("button", {
      name: "Exclude #recording/silence — click to include",
    });
    exclChip.focus();
    fireEvent.click(exclChip);
    expect(
      screen.getByRole("button", { name: "Include #recording/silence — click to exclude" }),
    ).toHaveFocus();
  });

  it("supports ArrowUp wrapping, accessible option labels, and does not swallow Escape on a tagless drive", async () => {
    const { input } = await openStoneFilter({
      answer: (op, inp) => {
        if (op !== "graph.vocabulary") return undefined;
        const domain = (inp as { target: { domain: string } }).target.domain;
        return vocabOf(domain, []);
      },
    });

    // Tagless drive: focusing does not render a popover, and Escape bubbles normally.
    input.focus();
    fireEvent.focus(input);
    await waitFor(() =>
      expect(screen.queryByRole("listbox", { name: "Available tags" })).toBeNull(),
    );
    const escaped = vi.fn();
    input.parentElement?.addEventListener("keydown", escaped);
    fireEvent.keyDown(input, { key: "Escape" });
    expect(escaped).toHaveBeenCalledTimes(1);
    input.parentElement?.removeEventListener("keydown", escaped);
  });

  it("supports ArrowUp wrap and accessible option labels", async () => {
    const { t, input } = await openStoneFilter({
      answer: (op, inp) => {
        if (op !== "graph.vocabulary") return undefined;
        const domain = (inp as { target: { domain: string } }).target.domain;
        return vocabOf(domain, [
          { text: "harbor", count: 5 },
          { text: "work", count: 2 },
        ]);
      },
    });
    input.focus();
    fireEvent.focus(input);
    const first = await screen.findByRole("option", { name: "#harbor, 5" });
    expect(first).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "#work, 2" })).toBeInTheDocument();

    fireEvent.keyDown(input, { key: "ArrowUp" });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(finds(t)[finds(t).length - 1]?.tags).toEqual(["work"]));
  });

  it("supports autocomplete, drive-switch refresh, and tag negation in the sky search bar without folding it", async () => {
    const t = rig({
      domains: [RIVER_DOMAIN, TEAM_DOMAIN],
      answer: (op, inp) => {
        if (op !== "graph.vocabulary") return undefined;
        const domain = (inp as { target: { domain: string } }).target.domain;
        return domain === RIVER_DOMAIN.domain
          ? vocabOf(domain, [{ text: "harbor", count: 5 }])
          : vocabOf(domain, [{ text: "work", count: 2 }]);
      },
    });
    render(<RiverView />);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "All drives" })).toBeInTheDocument(),
    );

    const bar = screen.getByRole("searchbox");
    fireEvent.click(bar);
    fireEvent.change(bar, { target: { value: "harbor" } });
    fireEvent.keyDown(bar, { key: "Enter" });

    const tag = screen.getByRole("combobox", { name: "Only with a tag" });
    tag.focus();
    fireEvent.focus(tag);
    await screen.findByRole("option", { name: "#harbor, 5" });
    await screen.findByRole("option", { name: "#work, 2" });

    // Deselecting tgdrive while TagInput remains open refreshes the popover to team drive's tags alone.
    fireEvent.click(
      within(screen.getByRole("group", { name: "Where to search" })).getByRole("button", {
        name: "tgdrive",
      }),
    );
    await waitFor(() => expect(screen.queryByRole("option", { name: "#harbor, 5" })).toBeNull());
    const optWork = await screen.findByRole("option", { name: "#work, 2" });
    fireEvent.mouseDown(optWork);
    fireEvent.click(optWork);

    // Search bar stays open and sends `tags: ["work"]`.
    expect(document.querySelector("search.journey-search")).toHaveAttribute("data-state", "open");
    await waitFor(() => expect(searches(t)[searches(t).length - 1]?.tags).toEqual(["work"]));

    // Toggle `#work` -> `−#work` in the search bar.
    fireEvent.click(screen.getByRole("button", { name: "Include #work — click to exclude" }));
    await waitFor(() => {
      const last = searches(t)[searches(t).length - 1];
      expect(last?.tags).toBeUndefined();
      expect(last?.excluded_tags).toEqual(["work"]);
    });

    // `namedFilters` reports excluded tags cleanly for the Search stone & Recent list.
    expect(
      namedFilters({ ...NO_QUESTION, text: "harbor", excludedTags: ["work"] }, []),
    ).toMatchObject([{ key: "-#work", label: "−#work", excluded: true }]);
  });

  it("preserves typed text and focus across the cold-load fallback -> TagInput upgrade, and stays usable if FACE_FILTER fails", async () => {
    const t = rig({
      domains: [RIVER_DOMAIN],
      answer: (op, inp) => {
        if (op !== "graph.vocabulary") return undefined;
        const domain = (inp as { target: { domain: string } }).target.domain;
        return vocabOf(domain, [
          { text: "recording/silence", count: 4 },
          { text: "work", count: 2 },
        ]);
      },
    });
    const real = FACE_FILTER.get();
    expect(real).not.toBeNull();
    let ready = false;
    const listeners = new Set<() => void>();
    let resolveLoad: (() => void) | null = null;
    vi.spyOn(FACE_FILTER, "get").mockImplementation(() => (ready ? real : null));
    vi.spyOn(FACE_FILTER, "subscribe").mockImplementation((cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    });
    vi.spyOn(FACE_FILTER, "load").mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveLoad = resolve;
        }),
    );

    const { unmount } = render(<RiverView />);
    await waitFor(() => expect(stoneButton(RIVER_IDS.root)).toBeInTheDocument());

    // Unfold search bar while FACE_FILTER is still loading -> fallback AddChip renders.
    const bar = screen.getByRole("searchbox");
    fireEvent.click(bar);
    const fallback = screen.getByRole("textbox", { name: "Only with a tag" }) as HTMLInputElement;
    fallback.focus();
    fireEvent.focus(fallback);
    fireEvent.change(fallback, { target: { value: "-rec" } });
    fallback.setSelectionRange(4, 4);
    expect(fallback).toHaveFocus();

    // Finish loading FACE_FILTER: TagInput replaces AddChip keeping typed `-rec`, focus, and opens the popover!
    await act(async () => {
      ready = true;
      resolveLoad?.();
      for (const cb of listeners) cb();
    });
    const upgraded = screen.getByRole("combobox", { name: "Only with a tag" }) as HTMLInputElement;
    expect(upgraded).toHaveFocus();
    expect(upgraded).toHaveValue("-rec");
    expect(upgraded.selectionStart).toBe(4);
    expect(
      await screen.findByRole("option", { name: "Exclude #recording/silence, 4" }),
    ).toBeInTheDocument();
    expect(document.querySelector("search.journey-search")).toHaveAttribute("data-state", "open");
    unmount();

    // If FACE_FILTER.load() rejects, manual tag entry via AddChip fallback still works cleanly.
    ready = false;
    vi.spyOn(FACE_FILTER, "load").mockRejectedValue(new Error("offline"));
    render(<RiverView />);
    await waitFor(() => expect(stoneButton(RIVER_IDS.root)).toBeInTheDocument());
    const degradedBar = screen.getByRole("searchbox");
    fireEvent.click(degradedBar);
    const degraded = screen.getByRole("textbox", { name: "Only with a tag" });
    fireEvent.change(degraded, { target: { value: "-work" } });
    fireEvent.keyDown(degraded, { key: "Enter" });
    expect(
      screen.getByRole("button", { name: "Exclude #work — click to include" }),
    ).toBeInTheDocument();
    fireEvent.change(degradedBar, { target: { value: "harbor" } });
    fireEvent.keyDown(degradedBar, { key: "Enter" });
    await waitFor(() =>
      expect(searches(t)[searches(t).length - 1]?.excluded_tags).toEqual(["work"]),
    );
  });
});
