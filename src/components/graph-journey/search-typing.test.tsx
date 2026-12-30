/**
 * Typing in the map search bar stays local to `SearchBar`: zero `RiverView` renders and zero
 * `useGrowth` layout reflows per keystroke (even under `<StrictMode>` and native `input` events),
 * while Enter, Escape, blur, tab/chip switches, search-stone chips, `/` commands, agent `literal`
 * searches, and IME composition (including Polish diacritics) never lose or clobber the field.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphSearchInput } from "@/lib/core/gen/operations";
import { agentShowStore, resetAgentShowForTest } from "@/lib/links/agent-show";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { RIVER_DOMAIN, RIVER_DRIVES } from "../../../dev/river-fixture";
import { growSearch } from "../../../dev/river-search-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../dev/river-transport";
import { withRangeRects } from "../../test/layout";
import { bySearch } from "./atlas";
import { FACE_FILTER, SEARCH_ANSWER } from "./pressed";
import RiverView, { resetFollowedLinksForTest } from "./river-view";
import type { JourneyShell } from "./shell-port";
import { ASK_PAUSE_MS } from "./use-search";

let restore = () => {};

// The first unfolding loads the bar's chips; `tag-filter.test.tsx` has the bar without them.
beforeAll(() => Promise.all([FACE_FILTER.load(), bySearch()]));

beforeEach(() => {
  restore = withRangeRects();
  const held = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => held.get(key) ?? null,
    setItem: (key: string, value: string) => void held.set(key, value),
  });
  shellRegistryStore.getState().applyRegistry({
    views: [],
    categories: [],
    panelKinds: [],
    slots: [],
    commands: [
      {
        declaredBy: "app",
        module: "app",
        action: "nixi",
        aliases: ["/nixi"],
        argument: "text",
      },
    ],
  });
});

afterEach(() => {
  resetAgentShowForTest();
  resetFollowedLinksForTest();
  resetCoreClientForTest();
  shellRegistryStore.setState({ registry: null });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  restore();
});

async function opened(
  options: RiverTransportOptions & { strict?: boolean; shellExtra?: Partial<JourneyShell> } = {},
) {
  const { strict = false, shellExtra, ...transportOptions } = options;
  let riverRenders = 0;
  const shell: JourneyShell = {
    openWindow: vi.fn().mockResolvedValue("opened"),
    LeafViewer: () => null,
    // Rendered directly by `RiverView` on every commit, outside `SearchBar`.
    Corner: () => {
      riverRenders += 1;
      return null;
    },
    ...shellExtra,
  };
  const transport = riverTransport({ domains: [...RIVER_DRIVES], ...transportOptions });
  growSearch();
  resetCoreClientForTest(createCoreClient(transport));
  const view = <RiverView shell={shell} />;
  render(strict ? <StrictMode>{view}</StrictMode> : view);
  await waitFor(() => expect(document.querySelector(".journey-face [data-row]")).not.toBeNull());
  return {
    transport,
    renders: () => riverRenders,
    resetRenders: () => {
      riverRenders = 0;
    },
  };
}

const searchEl = () => document.querySelector<HTMLElement>(".journey-search") as HTMLElement;
const bar = () => screen.getByRole<HTMLInputElement>("searchbox", { name: "Search every drive" });
const stone = () => document.querySelector<HTMLElement>('[data-stone="journey-search"]');
const searches = (t: Awaited<ReturnType<typeof opened>>["transport"]) =>
  t.calls
    .filter((one) => one.operation === "graph.search")
    .map((one) => one.input as GraphSearchInput);

/** Type a character the way a real WebKitGTK window does: both React `change` and native `input`. */
function typeInto(el: HTMLInputElement, value: string) {
  fireEvent.change(el, { target: { value } });
  fireEvent.input(el, { target: { value } });
}

describe("map search bar typing isolation", () => {
  it("causes zero RiverView renders and zero useGrowth reflows per keystroke (StrictMode + native input)", async () => {
    const { transport, renders, resetRenders } = await opened({ strict: true });
    fireEvent.click(bar());
    await act(async () => {});

    const rectSpy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect");
    vi.useFakeTimers();
    try {
      resetRenders();
      rectSpy.mockClear();

      let typed = "";
      for (const ch of "human interest") {
        typed += ch;
        typeInto(bar(), typed);
        act(() => void vi.advanceTimersByTime(40));
      }

      // Neither typing nor `useAmbience`'s native `input` listener may re-render `RiverView`.
      expect(bar().value).toBe("human interest");
      expect(renders()).toBe(0);
      expect(rectSpy).not.toHaveBeenCalled();
      expect(searches(transport)).toHaveLength(0);

      // Non-vacuous check: after ASK_PAUSE_MS the single final query commits and searches once.
      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS));
      await act(async () => {});
      expect(renders()).toBeGreaterThan(0);
      expect(searches(transport).map((one) => one.text)).toEqual([
        "human interest",
        "human interest",
        "human interest",
      ]);

      // Continuing to type right after a transition commit must never wipe the newly typed letter.
      resetRenders();
      typeInto(bar(), "human interests");
      act(() => void vi.advanceTimersByTime(40));
      expect(bar().value).toBe("human interests");
      expect(renders()).toBe(0);

      // After the second debounce elapses, the newly typed suffix commits cleanly.
      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS));
      await act(async () => {});
      expect(bar().value).toBe("human interests");
    } finally {
      vi.useRealTimers();
    }
  });

  it("Enter immediately after typing searches what is visible in the field, not an older query", async () => {
    const { transport } = await opened();
    fireEvent.click(bar());
    vi.useFakeTimers();
    try {
      fireEvent.change(bar(), { target: { value: "hum" } });
      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS + 10));
      await act(async () => {});
      expect(searches(transport).map((one) => one.text)).toEqual(["hum", "hum", "hum"]);

      // Keep typing rapidly (within debounce) and hit Enter right after the last letter.
      fireEvent.change(bar(), { target: { value: "huma" } });
      act(() => void vi.advanceTimersByTime(40));
      fireEvent.change(bar(), { target: { value: "human interest" } });
      fireEvent.keyDown(bar(), { key: "Enter" });
      await act(async () => {});

      expect(bar().value).toBe("human interest");
      expect(
        searches(transport)
          .slice(3)
          .map((one) => one.text),
      ).toEqual(["human interest", "human interest", "human interest"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("Escape preserves uncommitted text without firing an immediate search; tabs and chips commit live text", async () => {
    const { transport } = await opened();
    fireEvent.click(bar());
    vi.useFakeTimers();
    try {
      // Escape at 40 ms preserves the text in the folded bar AND must not double-flush into an
      // immediate `graph.search` before `ASK_PAUSE_MS`.
      fireEvent.change(bar(), { target: { value: "harbor" } });
      act(() => void vi.advanceTimersByTime(40));
      fireEvent.keyDown(bar(), { key: "Escape" });
      expect(searchEl()).toHaveAttribute("data-state", "folded");
      expect(bar().value).toBe("harbor");
      expect(searches(transport)).toHaveLength(0);

      // Reopen, edit quickly, and switch to Exact words before debounce elapses.
      fireEvent.click(bar());
      fireEvent.change(bar(), { target: { value: "harbor berth" } });
      act(() => void vi.advanceTimersByTime(40));
      fireEvent.click(screen.getByRole("tab", { name: "Exact words" }));
      await act(async () => {});
      expect(bar().value).toBe("harbor berth");
      expect(searches(transport).slice(-1)[0]).toMatchObject({
        text: "harbor berth",
        mode: "words",
      });

      // Edit again and toggle a drive chip before debounce elapses.
      const beforeChip = searches(transport).length;
      fireEvent.change(bar(), { target: { value: "harbor lantern" } });
      act(() => void vi.advanceTimersByTime(40));
      const where = screen.getByRole("group", { name: "Where to search" });
      const driveBtn = within(where).getByRole("button", { name: RIVER_DOMAIN.domain });
      fireEvent.click(driveBtn);
      await act(async () => {});
      expect(bar().value).toBe("harbor lantern");
      expect(driveBtn).toHaveAttribute("aria-pressed", "false");
      const afterChip = searches(transport).slice(beforeChip);
      expect(afterChip.length).toBeGreaterThan(0);
      expect(afterChip.every((one) => one.text === "harbor lantern")).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("preserves Polish diacritics and IME composition (both event orders and mid-composition tab switch)", async () => {
    const { transport, renders, resetRenders } = await opened({ strict: true });
    fireEvent.click(bar());
    await act(async () => {});

    vi.useFakeTimers();
    try {
      // Establish an earlier committed query so parent text is non-empty.
      fireEvent.change(bar(), { target: { value: "za" } });
      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS + 10));
      await act(async () => {});
      const afterFirst = searches(transport).length;
      expect(afterFirst).toBe(3);

      // Order 1: `input` before `compositionend`.
      resetRenders();
      fireEvent.compositionStart(bar());
      fireEvent.change(bar(), { target: { value: "zaż" } });
      act(() => void vi.advanceTimersByTime(ASK_PAUSE_MS + 100));
      expect(searches(transport)).toHaveLength(afterFirst);
      expect(renders()).toBe(0);

      fireEvent.change(bar(), { target: { value: "zażółć gęślą jaźń" } });
      fireEvent.compositionEnd(bar(), { target: { value: "zażółć gęślą jaźń" } });
      expect(bar().value).toBe("zażółć gęślą jaźń");
      expect(renders()).toBe(0);

      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS + 10));
      await act(async () => {});
      expect(bar().value).toBe("zażółć gęślą jaźń");
      expect(
        searches(transport)
          .slice(afterFirst)
          .map((one) => one.text),
      ).toEqual(["zażółć gęślą jaźń", "zażółć gęślą jaźń", "zażółć gęślą jaźń"]);

      // Order 2 (WebKitGTK): `compositionend` before trailing `input`.
      const afterOrder1 = searches(transport).length;
      resetRenders();
      fireEvent.compositionStart(bar());
      fireEvent.compositionEnd(bar(), { target: { value: "łódź" } });
      fireEvent.change(bar(), { target: { value: "łódź" } });
      expect(bar().value).toBe("łódź");
      expect(renders()).toBe(0);

      // Switching to Cypher mid-composition and back must NOT leave composition stuck.
      fireEvent.compositionStart(bar());
      fireEvent.change(bar(), { target: { value: "łódź ź" } });
      fireEvent.click(screen.getByRole("tab", { name: "Cypher" }));
      fireEvent.click(screen.getByRole("tab", { name: "Best match" }));
      const afterSwitch = searches(transport).length;
      fireEvent.change(bar(), { target: { value: "ścieżka" } });
      fireEvent.keyDown(bar(), { key: "Enter" });
      await act(async () => {});
      expect(bar().value).toBe("ścieżka");
      expect(
        searches(transport)
          .slice(Math.max(afterOrder1, afterSwitch))
          .some((one) => one.text === "ścieżka"),
      ).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("handles slash commands, Clear, Backspace-to-empty, and search-stone chips cleanly", async () => {
    const openCompanion = vi.fn().mockResolvedValue(true);
    const { transport, renders, resetRenders } = await opened({
      shellExtra: { commands: { openCompanion } },
    });
    fireEvent.click(bar());
    await act(async () => {});

    vi.useFakeTimers();
    try {
      // Typing uncommitted letters then Backspacing to empty does 0 RiverView renders & 0 searches.
      resetRenders();
      typeInto(bar(), "ab");
      act(() => void vi.advanceTimersByTime(40));
      typeInto(bar(), "");
      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS + 50));
      expect(renders()).toBe(0);
      expect(searches(transport)).toHaveLength(0);

      // Slash commands react immediately with 0 RiverView renders and never hit graph.search.
      for (const text of ["/", "/n", "/nixi", "/nixi hello"]) {
        typeInto(bar(), text);
        act(() => void vi.advanceTimersByTime(40));
      }
      expect(bar().value).toBe("/nixi hello");
      expect(renders()).toBe(0);

      await act(async () => void vi.advanceTimersByTime(ASK_PAUSE_MS + 50));
      expect(renders()).toBe(0);
      expect(searches(transport)).toHaveLength(0);

      // Clear button empties uncommitted text immediately.
      fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
      expect(bar().value).toBe("");

      // Committed search followed by search-stone external filter replacement resets uncommitted draft.
      await SEARCH_ANSWER.load();
      fireEvent.change(bar(), { target: { value: "harbor" } });
      const where = screen.getByRole("group", { name: "Where to search" });
      fireEvent.click(within(where).getByRole("button", { name: RIVER_DOMAIN.domain }));
      await act(async () => {});
      await act(async () => {});
      expect(stone()).not.toBeNull();

      // Type an uncommitted edit, then click the search-stone filter chip (`askAgain`).
      fireEvent.change(bar(), { target: { value: "unsent edit" } });
      const removeChip = within(stone() as HTMLElement).getByTitle(/^Search without/);
      fireEvent.click(removeChip);
      await act(async () => {});
      expect(bar().value).toBe("harbor");
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears agent literal guard on first local edit so slash commands run immediately on Enter", async () => {
    const openCompanion = vi.fn().mockResolvedValue(true);
    await opened({ shellExtra: { commands: { openCompanion } } });

    act(() => {
      agentShowStore.getState().receive({
        seq: 1,
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        by: "mcp",
        bringForward: true,
        kind: "search",
        query: "/help",
      });
    });
    await waitFor(() => expect(bar().value).toBe("/help"));

    fireEvent.click(bar());
    await act(async () => {});
    // Edit the literal agent query into a slash command and hit Enter immediately (<200 ms).
    fireEvent.change(bar(), { target: { value: "/nixi check build" } });
    fireEvent.keyDown(bar(), { key: "Enter" });

    await waitFor(() => expect(openCompanion).toHaveBeenCalled());
    await waitFor(() => expect(bar().value).toBe(""));
  });

  it("synchronous onBlur after a saved command does not clobber search.end() with stale draft", async () => {
    const { SearchBar } = await import("./search-bar");
    const { useSearch } = await import("./use-search");
    let latestSearch!: ReturnType<typeof useSearch>;
    let goCalled = 0;

    function SavedCommandHarness() {
      const search = useSearch(null, [], { seq: 0, event: null, recent: [] });
      latestSearch = search;
      return (
        <div>
          <button type="button" data-testid="other">
            Other
          </button>
          <SearchBar
            search={search}
            drives={[]}
            current={null}
            within="everything"
            motion={false}
            saved={{
              places: {
                doc: {
                  pins: [{ kind: "place", id: "inbox" }],
                  searches: [],
                  commands: { "place:inbox": "inbox" },
                  seen: {},
                },
                byId: new Map(),
                links: new Map(),
              },
              go: () => {
                goCalled += 1;
                search.end();
                search.fold();
                // Moving focus synchronously triggers SearchBar.onBlur before React re-renders.
                screen.getByTestId("other").focus();
                return true;
              },
            }}
            onLeave={vi.fn()}
          />
        </div>
      );
    }

    render(<SavedCommandHarness />);
    const input = screen.getByRole<HTMLInputElement>("searchbox");
    fireEvent.click(input);
    await act(async () => {});
    fireEvent.change(input, { target: { value: "/inbox" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(goCalled).toBe(1));
    await act(async () => {});
    expect(input.value).toBe("");
    expect(latestSearch.question.text).toBe("");
  });

  it("forgets cached useGrowth geometry on window resize so the next state change does not animate from stale boxes", async () => {
    const { SearchBar } = await import("./search-bar");
    const { useSearch } = await import("./use-search");
    const animate = vi.fn();
    const originalAnimate = HTMLElement.prototype.animate;
    HTMLElement.prototype.animate = animate as unknown as typeof HTMLElement.prototype.animate;
    const rectSpy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      x: 10,
      y: 10,
      top: 10,
      left: 10,
      right: 210,
      bottom: 50,
      width: 200,
      height: 40,
      toJSON: () => ({}),
    });

    function MotionHarness() {
      const search = useSearch(null, [], { seq: 0, event: null, recent: [] });
      return (
        <SearchBar
          search={search}
          drives={[]}
          current={null}
          within="everything"
          motion={true}
          onLeave={() => search.fold()}
        />
      );
    }

    try {
      render(<MotionHarness />);
      const input = screen.getByRole<HTMLInputElement>("searchbox");
      fireEvent.click(input);
      await act(async () => {});
      expect(animate).toHaveBeenCalled();

      animate.mockClear();
      fireEvent(window, new Event("resize"));
      fireEvent.keyDown(input, { key: "Escape" });
      await act(async () => {});
      expect(animate).not.toHaveBeenCalled();

      // Subsequent unfold after fresh measurement animates normally again.
      fireEvent.click(input);
      await act(async () => {});
      expect(animate).toHaveBeenCalled();
    } finally {
      rectSpy.mockRestore();
      HTMLElement.prototype.animate = originalAnimate;
    }
  });
});
