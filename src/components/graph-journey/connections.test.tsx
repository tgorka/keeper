import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { Profiler } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { BUSY } from "@/lib/ask-graph";
import { coreClient, resetCoreClientForTest } from "@/lib/core";
import type { Cypher } from "@/lib/core/gen/operations";
import { back, forward, rig, river, shellWith } from "@/test/river-map-rig";
import { runCypher } from "../../../dev/river-cypher-fixture";
import { RIVER_DOMAIN, RIVER_IDS, riverViewNode, TEAM_DOMAIN } from "../../../dev/river-fixture";
import { Atlas, type FinderHit } from "./atlas";
import { rowCounts } from "./connection-counts";
import { Connections, connectionsOf } from "./connections";
import RiverView from "./river-view";
import { FIND_PAGE, type Finder } from "./use-finder";
import { type WritingLayout, writingLayout } from "./writing-layout";
import { PREVIEW, useRowLinks } from "./writing-preview-later";

beforeEach(() => {
  vi.stubGlobal("localStorage", undefined);
  for (const [name, size] of [
    ["clientWidth", 1260],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
});
afterEach(() => {
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const row = (id: string) => document.querySelector<HTMLElement>(`[data-row="${id}"]`);
const count = (id: string) =>
  document.querySelector<HTMLButtonElement>(`[data-row="${id}"] ~ .writing-links`);
const stones = () =>
  Array.from(document.querySelectorAll<HTMLButtonElement>(".connections-stone button"));
const names = () => Array.from(document.querySelectorAll<HTMLButtonElement>(".connections-name"));
const drawn = () => names().filter((name) => name.hasAttribute("data-drawn"));
const lines = () => Array.from(document.querySelectorAll<SVGPathElement>(".connections-line"));
const button = async (name: RegExp) => screen.findByRole("button", { name });

async function open() {
  render(<RiverView shell={shellWith(undefined)} />);
  for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
    await waitFor(() => expect(row(id)).toBeInTheDocument());
    fireEvent.click(row(id) as HTMLElement);
  }
  await waitFor(() => expect(count(RIVER_IDS.harborWalk)).toBeInTheDocument());
}

it("lets the page paint before counting, even when the preview is cached", async () => {
  const queries: Cypher[] = [];
  rig({
    linkedFiles: true,
    answer(op, input) {
      if (op === "graph.cypher") queries.push(input as Cypher);
    },
  });
  const atlas = new Atlas(coreClient(), [RIVER_DOMAIN]);
  const { node } = riverViewNode({ target: RIVER_DOMAIN, node: RIVER_IDS.harborWalk });
  atlas.idOf(RIVER_DOMAIN, node.id);
  const hits = [{ node, incoming: 0, collection: null, path: [] }];
  const page: Finder["results"] = {
    status: "ready",
    hits,
    count: 1,
    next: null,
    error: null,
    partial: null,
    slow: [],
    key: "file",
    first: { hits, count: 1, next: null, failed: [] },
  };
  await PREVIEW.load();
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => frames.push(run));
  const { result } = renderHook(() => useRowLinks(atlas, page));
  expect(queries).toHaveLength(0);
  vi.unstubAllGlobals();
  for (const frame of frames) frame(performance.now());
  await waitFor(() => expect(result.current?.button(hits[0], vi.fn())).toBeTruthy());
  expect(queries).toHaveLength(1);
  expect(queries[0].query).not.toContain(node.id);
  expect(JSON.parse(queries[0].params ?? "")).toEqual({ ids: [node.id] });
});

it("counts physical files once per drive and page, preserving duplicate IDs on different drives", async () => {
  const reads: Cypher[] = [];
  rig({
    linkedFiles: true,
    answer(op, arg) {
      if (op === "graph.cypher") reads.push(arg as Cypher);
    },
  });
  const atlas = new Atlas(coreClient(), [RIVER_DOMAIN, TEAM_DOMAIN]);
  const file = (id: string, drive = RIVER_DOMAIN) =>
    ({ node: { id: atlas.idOf(drive, id), kind: "Resource" } }) as FinderHit;
  const hits = Array.from({ length: FIND_PAGE }, (_, i) => file(String(i)));
  hits[0] = file(RIVER_IDS.harborWalk);
  hits[1] = file(RIVER_IDS.harborWalk, TEAM_DOMAIN);
  const page = { hits, count: hits.length, next: null, failed: [] };
  const counts = await rowCounts(atlas, page, hits);
  expect(reads.map(({ target }) => target.domain)).toEqual([
    RIVER_DOMAIN.domain,
    TEAM_DOMAIN.domain,
  ]);
  expect(JSON.parse(reads[1].params ?? "")).toEqual({ ids: [RIVER_IDS.harborWalk] });
  expect(counts.button(hits[0], vi.fn())).not.toBeNull();
  expect(counts.button(hits[1], vi.fn())).toBeNull();
  await rowCounts(atlas, page, [...hits, file(RIVER_IDS.winterLight)]);
  expect(reads).toHaveLength(3);
  expect(JSON.parse(reads[2].params ?? "")).toEqual({ ids: [RIVER_IDS.winterLight] });
});

it("continues truncated answers by edge, including unknown names, and refuses a mixed revision", async () => {
  const offsets: number[] = [];
  let changed = false;
  rig({
    linkedFiles: true,
    answer(op, arg) {
      if (op !== "graph.cypher") return;
      const input = arg as Cypher;
      const offset = Number(/SKIP (\d+)/.exec(input.query)?.[1]);
      offsets.push(offset);
      const result = runCypher({ ...input, limit: 2 }, true);
      return changed && offset ? { ...result, revision: "new" } : result;
    },
  });
  const atlas = new Atlas(coreClient(), [RIVER_DOMAIN]);
  const read = () =>
    connectionsOf(
      atlas,
      atlas.idOf(RIVER_DOMAIN, RIVER_IDS.harborWalk),
      new AbortController().signal,
    );
  const groups = await read();
  expect(offsets).toEqual([0, 2, 4, 6, 8]);
  expect(groups.map((g) => g.title)).toContain("harbor:survey");
  expect(groups.flatMap((g) => g.members)).toHaveLength(9);
  changed = true;
  await expect(read()).rejects.toThrow("changed");
});

it("walks from the filtered list through links to a sibling, and back through the same group and filter", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  await open();
  fireEvent.click(river().querySelector("[data-filter-toggle]") as HTMLElement);
  const filter = await screen.findByRole("textbox", { name: "Filter 2026" });
  fireEvent.change(filter, { target: { value: "Harbor walk" } });
  await waitFor(() => expect(row(RIVER_IDS.winterLight)).toBeNull());
  await waitFor(() => expect(count(RIVER_IDS.harborWalk)).toHaveTextContent("9"));
  fireEvent.click(row(RIVER_IDS.harborWalk) as HTMLElement);
  fireEvent.click(count(RIVER_IDS.harborWalk) as HTMLElement);
  await button(/^Incoming Links to\. 3/);
  expect(stones()).toHaveLength(3);
  expect(lines()).toHaveLength(3);
  const heading = within(river()).getByRole("heading", { name: "Harbor walk" });
  expect(heading.parentElement).toHaveTextContent("File in the drive");
  const incoming = lines()[0].getAttribute("d");
  expect(lines()[0]).toHaveAttribute("marker-end");
  fireEvent.click(await button(/^Outgoing Sources\. 2/));
  expect(lines()).toHaveLength(2);
  expect(lines()[0].getAttribute("d")).not.toEqual(incoming);
  expect(names()).toHaveLength(2);
  fireEvent.click(stones()[0]);
  await waitFor(() => expect(row("f-2026-2")).toHaveAttribute("aria-current", "true"));
  fireEvent.click(back());
  await waitFor(() => expect(names()[0]).toHaveFocus());
  expect(await button(/^Outgoing Sources\. 2/)).toHaveAttribute("aria-expanded", "true");
  fireEvent.click(back());
  expect(await screen.findByRole("textbox", { name: "Filter 2026" })).toHaveValue("Harbor walk");
  await waitFor(() => expect(row(RIVER_IDS.harborWalk)).toHaveFocus());
  fireEvent.click(forward());
  await waitFor(() => expect(names()[0]).toHaveFocus());
  expect(await button(/^Outgoing Sources\. 2/)).toHaveAttribute("aria-expanded", "true");
});

it("scrolls a long group independently and moves the bank in threes by pointer or keyboard", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  await open();
  fireEvent.click(row(RIVER_IDS.winterLight) as HTMLElement);
  fireEvent.click(await screen.findByText("Links", { selector: "button.writing-links" }));
  const group = await button(/^Incoming Links to\. 60/);
  expect(names()).toHaveLength(60);
  expect(screen.queryByRole("button", { name: "Next connections" })).toBeNull();
  expect(drawn()).toEqual(names().slice(0, 3));
  expect(names()[0]).toHaveFocus();
  const first = stones();
  fireEvent.keyDown(names()[0], { key: "ArrowDown" });
  fireEvent.keyDown(names()[1], { key: "ArrowDown" });
  expect(names()[2]).toHaveFocus();
  expect(stones()).toEqual(first);
  fireEvent.keyDown(names()[2], { key: "ArrowDown" });
  expect(drawn()).toEqual(names().slice(3, 6));
  fireEvent.keyDown(names()[3], { key: "ArrowUp" });
  expect(drawn()).toEqual(names().slice(0, 3));
  fireEvent.pointerMove(names()[59]);
  expect(drawn()).toEqual(names().slice(57));
  expect(stones().map((s) => s.title)).toEqual(drawn().map((n) => n.title));
  expect(lines()).toHaveLength(3);
  fireEvent.click(await button(/^Incoming Replaced by\. 1/));
  expect(group).toHaveAttribute("aria-expanded", "false");
  expect(names()).toHaveLength(1);
  expect(stones()).toHaveLength(1);
  // The file press opened the Inspector (D-111). Escape closes that first, then Connections.
  expect(await screen.findByRole("complementary", { name: "Inspector" })).toBeInTheDocument();
  fireEvent.keyDown(group, { key: "Escape" });
  expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
  expect(group).toBeInTheDocument();
  fireEvent.keyDown(group, { key: "Escape" });
  await waitFor(() => expect(row(RIVER_IDS.winterLight)).toHaveFocus());
});

it("follows the focused name and restores the member, scroll and matching bank on Back", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  await open();
  fireEvent.click(count(RIVER_IDS.winterLight) as HTMLElement);
  await button(/^Incoming Links to\. 60/);
  const pane = document.querySelector(".connections-members") as HTMLElement;
  pane.scrollTop = 340;
  fireEvent.scroll(pane);
  for (let i = 0; i < 12; i++) fireEvent.keyDown(names()[i], { key: "ArrowDown" });
  expect(names()[12]).toHaveFocus();
  fireEvent.click(names()[12]);
  await waitFor(() => expect(row("f-2026-14")).toHaveAttribute("aria-current", "true"));
  fireEvent.click(back());
  await waitFor(() => expect(names()[12]).toHaveFocus());
  expect(document.querySelector(".connections-members")?.scrollTop).toBe(340);
  expect(drawn()).toEqual(names().slice(12, 15));
  fireEvent.click(back());
  await waitFor(() => expect(row(RIVER_IDS.winterLight)).toHaveFocus());
});

it("tracks a stationary pointer during wheel scrolling and reveals a distant file in another folder", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  await open();
  fireEvent.click(count(RIVER_IDS.winterLight) as HTMLElement);
  await button(/^Incoming Links to\. 60/);
  fireEvent.wheel(names()[0]);
  fireEvent.pointerEnter(names()[58]);
  expect(drawn()).toEqual(names().slice(57));
  fireEvent.click(stones()[1]);
  await waitFor(() => expect(row("f-2023-28")).toHaveFocus());
  fireEvent.click(back());
  await waitFor(() => expect(names()[58]).toHaveFocus());
  expect(drawn()).toEqual(names().slice(57));
});

it("distinguishes unreadable counts and failed details from no connections, and retries", async () => {
  let refuse = true;
  rig({
    linkedFiles: true,
    domains: [RIVER_DOMAIN],
    answer(op, arg) {
      if (op === "graph.cypher" && refuse)
        return { ...runCypher(arg as Cypher, true), ok: false, rows: [] };
    },
  });
  await open();
  expect(count(RIVER_IDS.harborWalk)).toHaveAccessibleName(/unavailable/);
  fireEvent.click(count(RIVER_IDS.harborWalk) as HTMLElement);
  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent("Could not read");
  refuse = false;
  fireEvent.click(within(alert).getByText("Retry"));
  await button(/^Incoming Links to\. 3/);
});

it("counts by itself once the graph has a moment for it", async () => {
  let turned = 0;
  rig({
    linkedFiles: true,
    domains: [RIVER_DOMAIN],
    answer(op, arg) {
      if (op !== "graph.cypher" || turned > 0) return undefined;
      turned += 1;
      const answer = runCypher(arg as Cypher, true);
      return {
        ...answer,
        rows: [],
        problem: { message: BUSY, start: 0, end: 0, unfinished: false },
      };
    },
  });
  await open();
  expect(turned).toBe(1);
  expect(count(RIVER_IDS.harborWalk)).toHaveAccessibleName(/^\d+ links? for/);
});

it("keeps the original list offset on return, with the pressed row in view", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  await open();
  const list = screen.getByTestId("journey-map-leaf-list");
  list.scrollTop = 108;
  fireEvent.scroll(list);
  const id = "f-2026-10";
  await waitFor(() => expect(count(id)).toBeInTheDocument());
  fireEvent.click(count(id) as HTMLElement);
  await waitFor(() => expect(stones().length).toBeGreaterThan(0));
  fireEvent.click(back());
  await waitFor(() => expect(row(id)).toHaveFocus());
  expect(screen.getByTestId("journey-map-leaf-list").scrollTop).toBe(108);
});

it("keeps the conversation beside the file and makes every member a name on the face", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  const atlas = new Atlas(coreClient(), [RIVER_DOMAIN]);
  const file = riverViewNode({ target: RIVER_DOMAIN, node: RIVER_IDS.winterLight }).node;
  atlas.idOf(RIVER_DOMAIN, file.id);
  const layout = writingLayout({ width: 1260, height: 910 }, "falls", 0, []);
  if (!layout) throw new Error("missing layout");
  const visit = vi.fn();
  const draw = (box: WritingLayout) => (
    <Connections
      file={file}
      atlas={atlas}
      layout={box}
      revision="one"
      cutout="outcrop-water"
      talking
      position={{ offset: 0 }}
      onBack={vi.fn()}
      onVisit={visit}
      onMenu={vi.fn()}
      onPosition={vi.fn()}
    >
      {({ face, side, edges }) => (
        <>
          <ul>
            {face}
            {side}
          </ul>
          {edges}
        </>
      )}
    </Connections>
  );
  const { rerender } = render(draw(layout));
  await button(/^Incoming Links to\. 60/);
  expect(stones()).toHaveLength(0);
  expect(lines()).toHaveLength(0);
  expect(names()).toHaveLength(60);
  expect(drawn()).toHaveLength(0);
  const focused = names()[0];
  expect(focused).toHaveFocus();
  focused.scrollIntoView = vi.fn();
  rerender(draw({ ...layout, river: { ...layout.river, height: layout.river.height - 200 } }));
  expect(focused.scrollIntoView).toHaveBeenCalledWith({ block: "nearest" });
  fireEvent.click(names()[14]);
  expect(visit).toHaveBeenCalledWith(
    expect.objectContaining({ collection: expect.objectContaining({ id: RIVER_IDS.y2026 }) }),
  );
});

it("preserves scroll history immediately on Back/Forward without re-rendering RiverView while scrolling", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  const commits = vi.fn();
  render(
    <Profiler id="river" onRender={commits}>
      <RiverView shell={shellWith(undefined)} />
    </Profiler>,
  );
  for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
    await waitFor(() => expect(row(id)).toBeInTheDocument());
    fireEvent.click(row(id) as HTMLElement);
  }
  await waitFor(() => expect(count(RIVER_IDS.winterLight)).toBeInTheDocument());

  fireEvent.click(count(RIVER_IDS.winterLight) as HTMLElement);
  await button(/^Incoming Links to\. 60/);
  await waitFor(() => expect(names()[0]).toHaveFocus());

  const pane = document.querySelector(".connections-members") as HTMLElement;
  const groupsList = document.querySelector(".connections-list") as HTMLElement;
  commits.mockClear();

  // Rapid scrolling updates RiverView's live ref synchronously with zero RiverView re-renders.
  for (const top of [40, 80, 120, 160, 240]) {
    pane.scrollTop = top;
    fireEvent.scroll(pane);
  }
  groupsList.scrollTop = 60;
  fireEvent.scroll(groupsList);
  expect(commits).not.toHaveBeenCalled();

  // Pressing Back immediately (no timer, no scrollend) and Forward restores both scroll offsets.
  fireEvent.click(back());
  await waitFor(() => expect(row(RIVER_IDS.winterLight)).toHaveFocus());
  fireEvent.click(forward());
  await button(/^Incoming Links to\. 60/);
  expect(document.querySelector(".connections-members")?.scrollTop).toBe(240);
  expect(document.querySelector(".connections-list")?.scrollTop).toBe(60);

  // Scrolling back to 0 and immediately clicking the Connections "Files" button also saves 0.
  const restoredPane = document.querySelector(".connections-members") as HTMLElement;
  restoredPane.scrollTop = 0;
  fireEvent.scroll(restoredPane);
  fireEvent.click(screen.getByRole("button", { name: "Files" }));
  await waitFor(() => expect(document.querySelector(".connections-members")).toBeNull());
  fireEvent.click(forward());
  await button(/^Incoming Links to\. 60/);
  expect(document.querySelector(".connections-members")?.scrollTop).toBe(0);
  expect(document.querySelector(".connections-list")?.scrollTop).toBe(60);
});

it("keeps Connections scroll offsets across viewport remounts and batched group-switch + scroll + Back", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  const observers: ResizeObserverCallback[] = [];
  const OriginalResizeObserver = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class {
    constructor(cb: ResizeObserverCallback) {
      observers.push(cb);
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  let planeWidth = 1260;
  vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? planeWidth : 0;
  });

  try {
    await open();
    fireEvent.click(count(RIVER_IDS.winterLight) as HTMLElement);
    await button(/^Incoming Links to\. 60/);
    await waitFor(() => expect(names()[0]).toHaveFocus());

    const pane = document.querySelector(".connections-members") as HTMLElement;
    const groupsList = document.querySelector(".connections-list") as HTMLElement;
    pane.scrollTop = 240;
    fireEvent.scroll(pane);
    groupsList.scrollTop = 55;
    fireEvent.scroll(groupsList);

    // Shrink the map below 940px (unmounting Connections inside JourneyMap), then enlarge it again.
    planeWidth = 800;
    act(() => {
      for (const cb of observers) cb([], {} as ResizeObserver);
    });
    expect(document.querySelector(".connections-members")).toBeNull();

    planeWidth = 1260;
    act(() => {
      for (const cb of observers) cb([], {} as ResizeObserver);
    });
    await button(/^Incoming Links to\. 60/);
    expect(document.querySelector(".connections-members")?.scrollTop).toBe(240);
    expect(document.querySelector(".connections-list")?.scrollTop).toBe(55);

    // Switch away from the long group and back via its header, then dispatch the first scroll and
    // Back in a single React batch — Forward must still restore the scrolled offset.
    fireEvent.click(await button(/^Incoming Replaced by\. 1/));
    fireEvent.click(await button(/^Incoming Links to\. 60/));
    const backBtn = back();
    const membersAfterSwitch = document.querySelector(".connections-members") as HTMLElement;
    act(() => {
      membersAfterSwitch.scrollTop = 210;
      membersAfterSwitch.dispatchEvent(new Event("scroll", { bubbles: false }));
      backBtn.click();
    });
    await waitFor(() => expect(document.querySelector(".connections-members")).toBeNull());
    fireEvent.click(forward());
    await button(/^Incoming Links to\. 60/);
    expect(document.querySelector(".connections-members")?.scrollTop).toBe(210);
  } finally {
    globalThis.ResizeObserver = OriginalResizeObserver;
  }
});
