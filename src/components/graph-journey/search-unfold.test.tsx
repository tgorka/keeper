/**
 * Unfolding and folding the map search bar (`Alt+K` / `Escape`) stays isolated from `RiverView`:
 * - zero `RiverView` / map-stone re-renders and zero backend IPC calls on 2nd+ open/fold cycles;
 * - synchronous frame-1 input focus and text selection, with focus restored on `Escape`;
 * - zero double React commit from veil sizing (`--bar-w`/`--bar-h` written directly via ref) and
 *   all geometry reads batched before any DOM/WAAPI writes;
 * - imperative DOM sync for `data-search`, `data-sunk`, and `data-ambient="held"`, plus ARIA
 *   hiding of the pre-mounted drawer when folded and fallback `RiverView` sync on rare states.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { Profiler, StrictMode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { platformStore } from "@/lib/stores/platform";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { RIVER_DRIVES } from "../../../dev/river-fixture";
import { growSearch } from "../../../dev/river-search-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../dev/river-transport";
import { withRangeRects } from "../../test/layout";
import { bySearch } from "./atlas";
import { FACE_FILTER, WAYS_BACK } from "./pressed";
import RiverView, { resetFollowedLinksForTest } from "./river-view";
import { SearchBar } from "./search-bar";
import type { JourneyShell } from "./shell-port";
import { useSearch } from "./use-search";

let restore = () => {};
const savedDesktop = platformStore.getState().desktop;

beforeAll(() =>
  Promise.all([FACE_FILTER.load(), WAYS_BACK.load(), bySearch(), import("./commands/runtime")]),
);

beforeEach(() => {
  restore = withRangeRects();
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  const held = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => held.get(key) ?? null,
    setItem: (key: string, value: string) => void held.set(key, value),
  });
  platformStore.setState({
    desktop: { ...savedDesktop, chord: "linux" } as typeof savedDesktop,
  });
  shellRegistryStore.getState().applyRegistry({
    views: [],
    categories: [],
    panelKinds: [],
    slots: [],
    commands: [],
  });
});

afterEach(() => {
  resetFollowedLinksForTest();
  resetCoreClientForTest();
  platformStore.setState({ desktop: savedDesktop });
  shellRegistryStore.setState({ registry: null });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  restore();
});

async function mountRiver(options: RiverTransportOptions & { strict?: boolean } = {}) {
  const { strict = false, ...transportOptions } = options;
  let riverRenders = 0;
  const shell: JourneyShell = {
    openWindow: vi.fn().mockResolvedValue("opened"),
    LeafViewer: () => null,
    // Rendered directly by `RiverView` on every commit, outside `SearchBar`.
    Corner: () => {
      riverRenders += 1;
      return null;
    },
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
const toplineEl = () => document.querySelector<HTMLElement>(".journey-topline") as HTMLElement;
const planeEl = () => document.querySelector<HTMLElement>(".journey-plane") as HTMLElement;
const viewEl = () => document.querySelector<HTMLElement>(".journey-view") as HTMLElement;
const inputEl = () =>
  screen.getByRole<HTMLInputElement>("searchbox", { name: "Search every drive" });

describe("map search bar Alt+K unfold isolation and frame-1 responsiveness", () => {
  it("causes zero RiverView renders and zero IPC calls on 2nd+ Alt+K open/fold cycles (StrictMode)", async () => {
    const { transport, renders, resetRenders } = await mountRiver({ strict: true });

    // Warm the 1st open so Cypher help and chips settle; then fold back to idle.
    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    await waitFor(() =>
      expect(screen.queryByRole("heading", { name: "Ask the graph" })).not.toBeNull(),
    );
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /Folders holding/ })).not.toBeNull(),
    );
    fireEvent.keyDown(inputEl(), { key: "Escape" });
    await act(async () => {});

    expect(searchEl()).toHaveAttribute("data-state", "folded");
    // Pre-mounted sheet stays in DOM (hidden via display: none) and invisible to ARIA.
    const sheetNode = document.querySelector<HTMLElement>(".journey-search-sheet");
    expect(sheetNode).not.toBeNull();
    expect(sheetNode?.style.display).toBe("none");
    expect(screen.queryByRole("tablist")).toBeNull();

    const firstRow = document.querySelector<HTMLElement>(".journey-face [data-row]");
    expect(firstRow).not.toBeNull();
    firstRow?.focus();

    for (let cycle = 0; cycle < 3; cycle += 1) {
      const ipcBefore = transport.calls.length;
      resetRenders();

      // Open via Alt+K: synchronous focus, zero RiverView renders, zero IPC, DOM attrs synced.
      fireEvent.keyDown(firstRow as HTMLElement, { key: "k", altKey: true });
      expect(document.activeElement).toBe(inputEl());
      expect(searchEl()).toHaveAttribute("data-state", "open");
      expect(toplineEl()).toHaveAttribute("data-search", "open");
      expect(planeEl()).toHaveAttribute("data-sunk", "");
      expect(viewEl()).toHaveAttribute("data-ambient", "held");
      expect(screen.getByRole("tablist", { name: "How to search" })).toBeVisible();
      // Sheet node was reused, never remounted.
      expect(document.querySelector(".journey-search-sheet")).toBe(sheetNode);
      expect(renders()).toBe(0);
      expect(transport.calls.length).toBe(ipcBefore);

      // Fold via Escape: focus returns to previous row, zero RiverView renders, zero IPC.
      fireEvent.keyDown(inputEl(), { key: "Escape" });
      await act(async () => {});
      expect(searchEl()).toHaveAttribute("data-state", "folded");
      expect(toplineEl()).not.toHaveAttribute("data-search");
      expect(planeEl()).not.toHaveAttribute("data-sunk");
      expect(viewEl()).toHaveAttribute("data-ambient", "running");
      expect(screen.queryByRole("tablist")).toBeNull();
      expect(document.activeElement).toBe(firstRow);
      expect(renders()).toBe(0);
      expect(transport.calls.length).toBe(ipcBefore);
    }

    // With text already in the field, Alt+K selects the full query synchronously on frame 1.
    fireEvent.keyDown(firstRow as HTMLElement, { key: "k", altKey: true });
    fireEvent.change(inputEl(), { target: { value: "harbor" } });
    fireEvent.keyDown(inputEl(), { key: "Escape" });
    await act(async () => {});
    inputEl().setSelectionRange(2, 2);
    firstRow?.focus();
    fireEvent.keyDown(firstRow as HTMLElement, { key: "k", altKey: true });
    expect(document.activeElement).toBe(inputEl());
    expect(inputEl().selectionStart).toBe(0);
    expect(inputEl().selectionEnd).toBe("harbor".length);
  });

  it("folds when pressing the sunk .journey-plane scenery without re-rendering RiverView", async () => {
    const { renders, resetRenders } = await mountRiver();

    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /Folders holding/ })).not.toBeNull(),
    );
    fireEvent.keyDown(inputEl(), { key: "Escape" });
    await act(async () => {});

    resetRenders();
    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    expect(searchEl()).toHaveAttribute("data-state", "open");
    expect(planeEl()).toHaveAttribute("data-sunk", "");

    // Clicking the plane overlay itself (what `.journey-plane[data-sunk]::after` routes hits to)
    // counts as scenery and folds the bar cleanly.
    fireEvent.mouseDown(planeEl(), { button: 0 });
    fireEvent.click(planeEl());
    await act(async () => {});

    expect(searchEl()).toHaveAttribute("data-state", "folded");
    expect(planeEl()).not.toHaveAttribute("data-sunk");
    expect(renders()).toBe(0);
  });

  it("keeps data-search synced between answer and open without sinking the search stone", async () => {
    const { renders, resetRenders } = await mountRiver();

    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /Folders holding/ })).not.toBeNull(),
    );
    fireEvent.change(inputEl(), { target: { value: "harbor" } });
    fireEvent.keyDown(inputEl(), { key: "Enter" });
    await waitFor(() =>
      expect(document.querySelector('[data-stone="journey-search"]')).not.toBeNull(),
    );

    // Fold over an answer: topline stays data-search="answer", plane is not sunk.
    fireEvent.keyDown(inputEl(), { key: "Escape" });
    await act(async () => {});
    expect(searchEl()).toHaveAttribute("data-state", "answer");
    expect(toplineEl()).toHaveAttribute("data-search", "answer");
    expect(planeEl()).not.toHaveAttribute("data-sunk");

    // Re-open via Alt+K over a word answer: zero RiverView renders, data-search="open", unsunk.
    resetRenders();
    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    expect(document.activeElement).toBe(inputEl());
    expect(searchEl()).toHaveAttribute("data-state", "open");
    expect(toplineEl()).toHaveAttribute("data-search", "open");
    expect(planeEl()).not.toHaveAttribute("data-sunk");
    expect(renders()).toBe(0);

    fireEvent.keyDown(inputEl(), { key: "Escape" });
    await act(async () => {});
    expect(searchEl()).toHaveAttribute("data-state", "answer");
    expect(toplineEl()).toHaveAttribute("data-search", "answer");
    expect(renders()).toBe(0);
  });

  it("closes portaled TagInput popover, clears transient chip drafts, and guards IME Escape on fold", async () => {
    await mountRiver();

    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    await waitFor(() =>
      expect(screen.queryByRole("combobox", { name: "Only with a tag" })).not.toBeNull(),
    );

    // Escape with keyCode 229 (IME candidate dismissal) must not fold the bar.
    fireEvent.keyDown(inputEl(), { key: "Escape", keyCode: 229 });
    expect(searchEl()).toHaveAttribute("data-state", "open");

    // Open the portaled TagInput popover and enter uncommitted text in both chip inputs.
    const tagBox = screen.getByRole<HTMLInputElement>("combobox", { name: "Only with a tag" });
    const propBox = screen.getByRole<HTMLInputElement>("textbox", {
      name: "Only with a property",
    });
    fireEvent.focus(tagBox);
    fireEvent.change(tagBox, { target: { value: "unsaved-tag" } });
    fireEvent.change(propBox, { target: { value: "badprop" } });
    await waitFor(() => expect(document.querySelector("[data-tag-popover]")).not.toBeNull());

    // Folding via sunk scenery click (mouseDown calls preventDefault, bypassing normal blur)
    // must unmount the portaled popover immediately and reset transient drafts.
    fireEvent.mouseDown(planeEl(), { button: 0 });
    fireEvent.click(planeEl());
    await act(async () => {});

    expect(searchEl()).toHaveAttribute("data-state", "folded");
    expect(document.querySelector("[data-tag-popover]")).toBeNull();

    // Re-opening shows clean empty chip inputs and no lingering popover.
    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    expect(tagBox.value).toBe("");
    expect(propBox.value).toBe("");
    expect(document.querySelector("[data-tag-popover]")).toBeNull();
  });

  it("rescues focus off hidden pre-mounted controls when folding outside SearchBar.back()", async () => {
    await mountRiver();

    fireEvent.keyDown(viewEl(), { key: "k", altKey: true });
    await waitFor(() => expect(screen.queryByRole("tab", { name: "Exact words" })).not.toBeNull());

    const tab = screen.getByRole("tab", { name: "Exact words" });
    fireEvent.focus(tab);
    tab.focus();
    expect(document.activeElement).toBe(tab);

    // Folding via SearchBar.onBlur (bypassing SearchBar.back()) hides `.journey-search-how` via
    // display: none while `tab` stays connected in the DOM; post-commit `onFolded` -> `lost()` ->
    // `hiddenSheet()` must rescue focus off the hidden tab (and never leave it on `document.body`).
    fireEvent.blur(tab, { relatedTarget: document.body });
    await act(async () => {});
    expect(searchEl()).toHaveAttribute("data-state", "folded");
    expect(document.activeElement).not.toBe(tab);
    expect(document.activeElement).not.toBe(document.body);
    expect(viewEl().contains(document.activeElement)).toBe(true);
  });

  it("commits SearchBar only once per unfold and batches layout reads before veil/WAAPI writes", async () => {
    const commits: string[] = [];
    const ops: string[] = [];
    let latestSearch!: ReturnType<typeof useSearch>;
    let barW = 520;
    let barH = 240;

    function Harness() {
      const search = useSearch(null, [], { seq: 0, event: null, recent: [] });
      latestSearch = search;
      return (
        <Profiler
          id="search-bar"
          onRender={(_id, phase) => {
            commits.push(phase);
          }}
        >
          <SearchBar
            search={search}
            drives={[]}
            current={null}
            within="every drive"
            motion
            onLeave={() => search.fold()}
          />
        </Profiler>
      );
    }

    render(<Harness />);
    const bar = searchEl();
    const veil = bar.querySelector<HTMLDivElement>(".journey-search-veil") as HTMLDivElement;

    Object.defineProperty(bar, "offsetWidth", {
      configurable: true,
      get: () => {
        ops.push("read:offsetWidth");
        return barW;
      },
    });
    Object.defineProperty(bar, "offsetHeight", {
      configurable: true,
      get: () => {
        ops.push("read:offsetHeight");
        return barH;
      },
    });
    const origSetProp = veil.style.setProperty.bind(veil.style);
    vi.spyOn(veil.style, "setProperty").mockImplementation((name, value) => {
      ops.push(`write:${name}`);
      origSetProp(name, value);
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => {
      ops.push("read:rect");
      return {
        left: 100,
        top: 12,
        right: 100 + barW,
        bottom: 58,
        width: barW,
        height: 46,
        x: 100,
        y: 12,
        toJSON: () => ({}),
      };
    });
    const animateSpy = vi.fn();
    for (const part of bar.querySelectorAll<HTMLElement>("[data-grow]")) {
      part.animate = animateSpy.mockImplementation(() => {
        ops.push("write:animate");
        return {} as Animation;
      });
    }

    // Warm 1st cycle so `useBarLayout` has baseline boxes, command runtime loads, and `everOpenedRef` is primed.
    await act(async () => {
      latestSearch.unfold();
    });
    await act(async () => {
      latestSearch.fold();
    });

    // Resize before the 2nd unfold so both veil CSS-var writes and WAAPI animations actually run.
    barW = 540;
    barH = 260;
    commits.length = 0;
    ops.length = 0;

    // 2nd unfold: single React commit (no sync `setSize` in useLayoutEffect), all reads before writes.
    act(() => latestSearch.unfold());
    expect(commits).toHaveLength(1);
    expect(veil.style.getPropertyValue("--bar-w")).toBe("540");
    expect(veil.style.getPropertyValue("--bar-h")).toBe("260");
    expect(ops).toContain("read:offsetWidth");
    expect(ops).toContain("read:offsetHeight");
    expect(ops).toContain("read:rect");
    expect(ops).toContain("write:--bar-w");
    expect(ops).toContain("write:--bar-h");
    expect(ops).toContain("write:animate");
    const lastRead = Math.max(...ops.map((op, i) => (op.startsWith("read:") ? i : -1)));
    const firstWrite = ops.findIndex((op) => op.startsWith("write:"));
    expect(lastRead).toBeGreaterThanOrEqual(0);
    expect(firstWrite).toBeGreaterThan(lastRead);
  });
});
