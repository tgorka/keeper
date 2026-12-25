import { fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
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
import { writingLayout } from "./writing-layout";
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
  await button(/^Incoming Links to\. Drawn 3 of 3/);
  expect(stones()).toHaveLength(3);
  expect(lines()).toHaveLength(3);
  const incoming = lines()[0].getAttribute("d");
  expect(lines()[0]).toHaveAttribute("marker-end");
  fireEvent.click(await button(/^Outgoing Sources\. Drawn 0 of 2/));
  expect(lines()).toHaveLength(2);
  expect(lines()[0].getAttribute("d")).not.toEqual(incoming);
  fireEvent.click(await button(/Pilot station/));
  await waitFor(() => expect(row("f-2026-2")).toHaveAttribute("aria-current", "true"));
  fireEvent.click(back());
  await button(/^Outgoing Sources\. Drawn 2 of 2/);
  fireEvent.click(back());
  expect(await screen.findByRole("textbox", { name: "Filter 2026" })).toHaveValue("Harbor walk");
  await waitFor(() => expect(row(RIVER_IDS.harborWalk)).toHaveFocus());
  fireEvent.click(forward());
  await button(/^Outgoing Sources\. Drawn 2 of 2/);
});

it("opens the preview's links, visits every page and shows just the drawn members", async () => {
  rig({ linkedFiles: true, domains: [RIVER_DOMAIN] });
  await open();
  fireEvent.click(row(RIVER_IDS.winterLight) as HTMLElement);
  const preview = await screen.findByText("Links", { selector: "button.writing-links" });
  fireEvent.click(preview);
  await button(/^Incoming Links to\. Drawn 3 of 15/);
  const members = new Set<string>();
  const next = await button(/^Next connections$/);
  for (let page = 0; page < 5; page++) {
    expect(lines()).toHaveLength(stones().length);
    for (const stone of stones()) members.add(stone.title);
    if (page < 4) fireEvent.click(next);
  }
  expect(next).toBeDisabled();
  expect(members.size).toBe(15);
  fireEvent.keyDown(next, { key: "Escape" });
  await waitFor(() => expect(row(RIVER_IDS.winterLight)).toHaveFocus());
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
  await button(/^Incoming Links to\. Drawn 3 of 3/);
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
  render(
    <Connections
      file={file}
      atlas={atlas}
      layout={layout}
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
    </Connections>,
  );
  await button(/^Incoming Links to\. Drawn 0 of 15/);
  expect(stones()).toHaveLength(0);
  expect(lines()).toHaveLength(0);
  const names = document.querySelectorAll(".connections-name");
  expect(names).toHaveLength(15);
  fireEvent.click(names[14]);
  expect(visit).toHaveBeenCalledWith(
    expect.objectContaining({ collection: expect.objectContaining({ id: RIVER_IDS.y2026 }) }),
  );
});
