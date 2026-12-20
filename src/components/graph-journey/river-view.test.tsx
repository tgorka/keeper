/**
 * The River view against a fake `CoreClient` (journey E02 S2): the plan's I/O matrix — open, travel,
 * page size, rows, pager, edges, Chart, keyboard, marks, error, stale frame — and axe on both
 * layouts (E02-REQ-44). The fake answers `app.domains`, `graph.river` (the fixture drive of
 * `dev/river-fixture.ts`), `graph.view_node` and `graph.watch`; nothing else reaches the view
 * (INV-18). Journey E02 S4: New window (`Ctrl Enter`, the button), the leaf viewer and the map kept
 * after it closes, a detached window's start focus, and a journey link opened in keeper's window —
 * the shell's commands stubbed at the IPC client.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { desktopJourneyShell } from "@/lib/contributions/journey-shell";
import {
  type CoreClient,
  type CoreError,
  type CoreWatchHandlers,
  resetCoreClientForTest,
} from "@/lib/core";
import type {
  DomainVm,
  GraphRiverInput,
  GraphRiverOutput,
  GraphWatchOutput,
  ViewNode,
} from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText, journeyOpenWindow } from "@/lib/ipc/client";
import { openedLinkStore } from "@/lib/links/open-link";
import {
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  riverLeafText,
  riverViewNode,
} from "../../../dev/river-fixture";
import RiverView, { resetFollowedLinksForTest } from "./river-view";
import type { JourneyShell } from "./shell-port";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  journeyOpenWindow: vi.fn(),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
}));

interface Fake {
  rivers: GraphRiverInput[];
  watches: CoreWatchHandlers<GraphWatchOutput>[];
  fail: CoreError | null;
  frame: (input: GraphRiverInput) => GraphRiverOutput;
  /** How many times `app.domains` was asked. */
  domainAsks: number;
  /** While set, `app.domains` fails with it. */
  domainsFail: CoreError | null;
  /** While set, `app.domains` waits for it. */
  domainsGate: Promise<void> | null;
  /** While set, `graph.river` waits for it after recording its input. */
  riverGate: Promise<void> | null;
  /** While set, a watch's start is refused (the graph not here). */
  watchRefused: boolean;
}

function fakeClient(domains: DomainVm[] = [RIVER_DOMAIN]): Fake {
  const fake: Fake = {
    rivers: [],
    watches: [],
    fail: null,
    frame: riverFrame,
    domainAsks: 0,
    domainsFail: null,
    domainsGate: null,
    riverGate: null,
    watchRefused: false,
  };
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "app.domains") {
        fake.domainAsks += 1;
        if (fake.domainsGate !== null) await fake.domainsGate;
        if (fake.domainsFail !== null) throw fake.domainsFail;
        return { domains };
      }
      if (operation === "graph.view_node") {
        return riverViewNode(input as ViewNode);
      }
      if (operation === "graph.river") {
        fake.rivers.push(input as GraphRiverInput);
        if (fake.riverGate !== null) await fake.riverGate;
        if (fake.fail !== null) throw fake.fail;
        return fake.frame(input as GraphRiverInput);
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch(_operation: string, _input: unknown, handlers: CoreWatchHandlers<GraphWatchOutput>) {
      fake.watches.push(handlers);
      const started = fake.watchRefused
        ? Promise.reject({
            code: "NOT_FOUND",
            reason: "unknown_domain",
            message: "no",
            retryable: false,
          })
        : Promise.resolve();
      return { started, stop() {} };
    },
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
  return fake;
}

const last = <T,>(list: readonly T[]): T | undefined => list[list.length - 1];
const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};
const places = (place: string) => [
  ...document.querySelectorAll<HTMLElement>(`[data-place="${place}"]`),
];
const landscape = () =>
  document.querySelector<HTMLElement>(".journey-stage")?.dataset.landscape ?? null;
const breadcrumb = () => screen.getByRole("navigation", { name: "Breadcrumb" });
const crumbs = () =>
  within(breadcrumb())
    .getAllByRole("listitem")
    .map((li) => li.textContent);

/** A promise and the function that settles it. */
function gate(): { promise: Promise<void>; open(): void } {
  let open = () => {};
  const promise = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { promise, open };
}

const STORAGE_FAILED: CoreError = {
  code: "UNAVAILABLE",
  reason: "storage_unavailable",
  message: "The drive's replica could not be read.",
  retryable: true,
};

async function opened(fake: Fake, shell: JourneyShell | null = desktopJourneyShell) {
  render(<RiverView shell={shell ?? undefined} />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  return fake;
}

async function travel(id: string) {
  fireEvent.click(button(id));
  await waitFor(() => expect(stoneOf(id)?.dataset.place).toBe("river"));
}

/** Moderate, serious and critical axe violations in `root`. */
async function axeSerious(root: Element) {
  const result = await axe.run(root, { resultTypes: ["violations"] });
  return result.violations
    .filter((v) => v.impact === "moderate" || v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

beforeEach(() => {
  // A test build records the step marks (E02-REQ-21).
  window.__KEEPER_JOURNEY_MARKS__ = true;
  performance.clearMarks();
});

afterEach(() => {
  window.__KEEPER_JOURNEY_MARKS__ = undefined;
  resetCoreClientForTest();
  vi.restoreAllMocks();
  openedLinkStore.setState({ latest: null, count: 0, held: null });
  resetFollowedLinksForTest();
});

describe("open (E02-REQ-09, E02-REQ-16)", () => {
  it("puts the drive root in the river with its flag, no parent, four children on the right", async () => {
    const fake = await opened(fakeClient());
    const root = stoneOf(RIVER_IDS.root);
    expect(root?.dataset.place).toBe("river");
    expect(within(root as HTMLElement).getByText("Drive root")).toBeInTheDocument();
    expect(root?.querySelector(".journey-flag")).not.toBeNull();
    expect(places("parent")).toHaveLength(0);
    expect(places("right").map((el) => el.textContent)).toEqual([
      expect.stringContaining("Notes"),
      expect.stringContaining("Session records"),
      expect.stringContaining("Inbox"),
      expect.stringContaining("Agents"),
    ]);
    expect(landscape()).toBe("bend");
    expect(screen.getByTestId("journey-level").textContent).toBe("Drive root · Level 1 · tgdrive");
    expect(within(breadcrumb()).getByText("tgdrive")).toHaveAttribute("aria-current", "page");
    expect(fake.rivers[0]).toMatchObject({
      target: { server: RIVER_DOMAIN.server, domain: "tgdrive" },
      focus: null,
      layout: "journey",
      page_size: 4,
    });
  });

  it("says no drive is on this device, with Settings › Drives and a breadcrumb", async () => {
    fakeClient([]);
    render(<RiverView />);
    expect(await screen.findByText("No drive is on this device.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Settings › Drives" })).toBeInTheDocument();
    expect(within(breadcrumb()).getByText("No drive")).toBeInTheDocument();
  });

  it("shows a loading crumb while the drives are read, never 'No drive'", async () => {
    const fake = fakeClient();
    const domains = gate();
    fake.domainsGate = domains.promise;
    render(<RiverView />);
    expect(within(breadcrumb()).getByText("Reading drives…")).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(within(breadcrumb()).queryByText("No drive")).toBeNull();
    fake.domainsGate = null;
    await act(async () => domains.open());
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  });

  it("offers Retry when app.domains fails, and Retry asks it again", async () => {
    const fake = fakeClient();
    fake.domainsFail = { ...STORAGE_FAILED, message: "keeper could not list the drives." };
    render(<RiverView />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("keeper could not list the drives.");
    // Not known to hold no drive: the crumb never says "No drive" here.
    expect(within(breadcrumb()).getByText("Reading drives…")).toBeInTheDocument();
    expect(within(breadcrumb()).queryByText("No drive")).toBeNull();
    fake.domainsFail = null;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(fake.domainAsks).toBe(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("walks the first drive and picks another with the Drive select", async () => {
    const other = { domain: "neuradrive", server: RIVER_DOMAIN.server };
    const fake = fakeClient([RIVER_DOMAIN, other]);
    render(<RiverView />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    const select = screen.getByRole("combobox", { name: "Drive" });
    expect(select).toHaveDisplayValue("tgdrive");
    expect(fake.rivers[0].target).toEqual({ server: RIVER_DOMAIN.server, domain: "tgdrive" });
    await travel(RIVER_IDS.notes);
    fireEvent.change(select, { target: { value: `${other.server} neuradrive` } });
    await waitFor(() =>
      expect(last(fake.rivers)).toMatchObject({
        target: { server: other.server, domain: "neuradrive" },
        focus: null,
        page_size: 4,
      }),
    );
    await waitFor(() => expect(fake.watches).toHaveLength(2));
  });

  it("has no Drive select with one drive", async () => {
    await opened(fakeClient());
    expect(screen.queryByRole("combobox", { name: "Drive" })).toBeNull();
  });

  it("says the drive is not on this device when the graph is not here yet", async () => {
    const fake = fakeClient();
    fake.fail = {
      code: "UNAVAILABLE",
      reason: "graph_unavailable",
      message: "This domain's graph is not on this device yet.",
      retryable: true,
    };
    render(<RiverView />);
    expect(await screen.findByText("tgdrive is not on this device.")).toBeInTheDocument();
    expect(within(breadcrumb()).getByText("tgdrive")).toBeInTheDocument();
    // Once the graph arrives, Retry re-asks the root frame.
    fake.fail = null;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(last(fake.rivers)).toMatchObject({ focus: null, page_size: 4 });
    expect(screen.queryByText("tgdrive is not on this device.")).toBeNull();
  });

  it("reopens a refused watch on Retry, so the map follows changes once the graph is here", async () => {
    const fake = fakeClient();
    fake.watchRefused = true;
    fake.fail = {
      code: "UNAVAILABLE",
      reason: "graph_unavailable",
      message: "This domain's graph is not on this device yet.",
      retryable: true,
    };
    render(<RiverView />);
    await screen.findByText("tgdrive is not on this device.");
    expect(fake.watches).toHaveLength(1);
    fake.fail = null;
    fake.watchRefused = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await waitFor(() => expect(fake.watches).toHaveLength(2));
    const count = fake.rivers.length;
    act(() => {
      fake.watches[1].onEvent({ domain: "tgdrive", revision: "next", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
  });
});

describe("travel (E02-REQ-11, E02-REQ-16, E02-REQ-47)", () => {
  it("walks Notes, Journal and 2026: one read per step, the bend, the bridge, the falls", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    expect(fake.rivers).toHaveLength(2);
    expect(fake.rivers[1]).toMatchObject({ focus: RIVER_IDS.notes, page_size: 4 });
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("parent");
    expect(within(stoneOf(RIVER_IDS.root) as HTMLElement).getByText("Parent")).toBeInTheDocument();
    expect(landscape()).toBe("bend");
    expect(places("right")).toHaveLength(4);

    await travel(RIVER_IDS.journal);
    expect(fake.rivers).toHaveLength(3);
    expect(fake.rivers[2]).toMatchObject({ focus: RIVER_IDS.journal, page_size: 5 });
    expect(landscape()).toBe("bridge");
    expect(places("right")).toHaveLength(5);
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("parent");

    await travel(RIVER_IDS.y2026);
    expect(fake.rivers).toHaveLength(4);
    expect(fake.rivers[3]).toMatchObject({ focus: RIVER_IDS.y2026, page_size: 4 });
    expect(landscape()).toBe("falls");
    expect(screen.getByTestId("journey-level").textContent).toBe("Headwaters · Level 4 · 2026");
    expect(
      within(breadcrumb())
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
  });

  it("jumps back along the breadcrumb", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    fireEvent.click(within(breadcrumb()).getByRole("button", { name: "tgdrive" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river"));
    expect(last(fake.rivers)).toMatchObject({ focus: RIVER_IDS.root, page_size: 4 });
  });

  it("asks once more when a frame's depth holds another page size than the one asked", async () => {
    const fake = await opened(fakeClient());
    // Notes answered three levels deep (as a node reached from elsewhere would be): the bridge.
    fake.frame = (input) => {
      const frame = riverFrame(input);
      if (input.focus !== RIVER_IDS.notes) return frame;
      const [root, ...rest] = frame.path;
      return { ...frame, path: [root, { ...root, id: "n-between", title: "Between" }, ...rest] };
    };
    fake.rivers.length = 0;
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(landscape()).toBe("bridge"));
    expect(fake.rivers.map((input) => input.page_size)).toEqual([4, 5]);
  });
});

describe("rows and display modes (E02-REQ-12, E02-REQ-13)", () => {
  it("lists 2026's four records and 'All 32 entries →', never a leaf stone", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    // Names: Work's children by name.
    expect(
      within(stoneOf(RIVER_IDS.work) as HTMLElement).getByText("Pier schedule · Survey brief"),
    ).toBeInTheDocument();
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const year = stoneOf(RIVER_IDS.y2026) as HTMLElement;
    const rows = within(year).getAllByRole("link");
    expect(rows.map((row) => row.textContent)).toEqual([
      "Harbor walk, 18 Dec",
      "Winter light, 16 Dec",
      "Pilot station, 13 Dec",
      "Jetty repairs, 11 Dec",
    ]);
    expect(within(year).getByText("All 32 entries →")).toBeInTheDocument();
    for (const row of rows) {
      expect(stoneOf(row.dataset.row ?? "")).toBeNull();
    }
    // Selecting a row keeps it a row, and the breadcrumb ends with it (Flow A step 6).
    fireEvent.click(rows[0]);
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    expect(stoneOf(rows[0].dataset.row ?? "")).toBeNull();
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    expect(within(breadcrumb()).getByText("Harbor walk")).toHaveAttribute("aria-current", "page");
    // The focus's crumb deselects the row without a read.
    const asked = document.querySelectorAll("[data-row]").length;
    fireEvent.click(within(breadcrumb()).getByRole("button", { name: "2026" }));
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
    expect(document.querySelectorAll("[data-row]")).toHaveLength(asked);
  });

  it("writes the counts line on the current stone", async () => {
    await opened(fakeClient());
    expect(
      within(stoneOf(RIVER_IDS.root) as HTMLElement).getByText("12 collections · 3 files"),
    ).toBeInTheDocument();
  });
});

describe("the pager (E02-REQ-14)", () => {
  it("pages Notes' eleven collections, disables its ends and reveals low priority", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const pager = screen.getByTestId("journey-pager");
    expect(within(pager).getByText("1–4 of 11 collections")).toBeInTheDocument();
    expect(within(pager).getByText("7 hidden by priority")).toBeInTheDocument();
    expect(within(pager).getByRole("button", { name: "Previous collections" })).toBeDisabled();
    fireEvent.click(within(pager).getByRole("button", { name: "Next collections" }));
    await waitFor(() =>
      expect(within(pager).getByText("5–7 of 11 collections")).toBeInTheDocument(),
    );
    expect(last(fake.rivers)).toMatchObject({ focus: RIVER_IDS.notes, page: 1, page_size: 4 });
    expect(within(pager).getByRole("button", { name: "Next collections" })).toBeDisabled();
    fireEvent.click(within(pager).getByRole("button", { name: "Reveal" }));
    await waitFor(() => expect(last(fake.rivers)?.min_priority).toBe("low"));
    await waitFor(() =>
      expect(within(pager).getByRole("button", { name: "Next collections" })).toBeEnabled(),
    );
    expect(within(pager).queryByRole("button", { name: "Reveal" })).toBeNull();
  });

  it("shows no pager on a focus without child collections", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    expect(screen.queryByTestId("journey-pager")).toBeNull();
    expect(screen.queryByText(/All 0 collections|0 of 0/)).toBeNull();
  });
});

describe("edges (E02-REQ-15)", () => {
  it("draws Contains solid and Links to dashed with an arrowhead, skipping undrawn ends", async () => {
    const fake = fakeClient();
    fake.frame = (input) => {
      const frame = riverFrame(input);
      const [a, b] = frame.banks[0]?.stones ?? [];
      return {
        ...frame,
        edges: [
          ...frame.edges,
          { id: "l1", relation: "okf:links_to", from: a, to: b, from_stone: a, to_stone: b },
          { id: "l2", relation: "okf:links_to", from: a, to: "x", from_stone: a, to_stone: "x" },
        ],
      };
    };
    await opened(fake);
    const paths = [...document.querySelectorAll<SVGPathElement>("path[data-edge]")];
    expect(paths.map((p) => p.dataset.edge)).not.toContain("l2");
    const links = paths.filter((p) => p.dataset.edge === "l1");
    expect(links).toHaveLength(1);
    expect(links[0].getAttribute("class")).toBe("journey-edge-links");
    expect(links[0].getAttribute("marker-end")).toBe("url(#journey-arrow-links)");
    expect(links[0].getAttribute("d")).toMatch(/^M [\d.]+ [\d.]+ C /);
    const contains = paths.filter((p) => p.getAttribute("class") === "journey-edge-contains");
    expect(contains).toHaveLength(4);
    const pills = [...document.querySelectorAll(".journey-pill")].map((p) => p.textContent);
    expect(pills.filter((p) => p === "Contains")).toHaveLength(4);
    expect(pills.filter((p) => p === "Links to")).toHaveLength(1);
  });
});

describe("Chart (E02-REQ-17, E02-REQ-18, E02-REQ-19)", () => {
  const position = (id: string) => {
    const style = stoneOf(id)?.style;
    return [style?.getPropertyValue("--x"), style?.getPropertyValue("--y")];
  };

  it("draws up to 16 stones, unfolds banks in place and zooms every stone's mode", async () => {
    const fake = await opened(fakeClient());
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(5));
    expect(last(fake.rivers)).toMatchObject({
      layout: "chart",
      budget: 16,
      mode: "names",
      rows_per_stone: 2,
    });
    expect(places("chart").length).toBeLessThanOrEqual(16);
    const before = new Map(
      places("chart").map((el) => [el.dataset.stone ?? "", position(el.dataset.stone ?? "")]),
    );

    fireEvent.click(screen.getByRole("button", { name: "Unfold Notes" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Unfold Agents" }));
    await waitFor(() =>
      expect(last(fake.rivers)?.unfold).toEqual([RIVER_IDS.notes, RIVER_IDS.agents]),
    );
    await waitFor(() => expect(stoneOf("n-workflows")).not.toBeNull());
    expect(places("chart").length).toBeLessThanOrEqual(16);
    for (const el of places("chart")) {
      const id = el.dataset.stone ?? "";
      if (before.has(id)) expect(position(id), id).toEqual(before.get(id));
    }
    expect(screen.getByRole("button", { name: "Fold Notes" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // Hidden by priority counts the collections below the shown priority, not the budget's.
    const frame = riverFrame(last(fake.rivers) as GraphRiverInput);
    expect(frame.hidden_nodes).toBeGreaterThan(frame.below_priority);
    expect(screen.getByTestId("journey-hidden").textContent).toBe(
      `Hidden by priority: ${frame.below_priority} collections`,
    );

    // The zoom stops are frame inputs: Rust reads the rows each stop shows (E02-REQ-19).
    fireEvent.click(screen.getByRole("button", { name: "Detail" }));
    await waitFor(() =>
      expect(last(fake.rivers)).toMatchObject({ mode: "records", rows_per_stone: 4 }),
    );
    await waitFor(() =>
      expect(places("chart").every((el) => el.dataset.mode === "records")).toBe(true),
    );
    const work = stoneOf(RIVER_IDS.work) as HTMLElement;
    expect(
      within(work)
        .getAllByRole("link")
        .map((row) => row.textContent),
    ).toEqual(["Pier schedule, 4 Dec", "Survey brief, 28 Nov"]);
    // The centre draws the stop too: the drive's own files as rows.
    const centre = stoneOf(RIVER_IDS.root) as HTMLElement;
    expect(
      within(centre)
        .getAllByRole("link")
        .map((row) => row.textContent),
    ).toEqual(["Todo, 10 Dec", "README, 1 Dec", "Keys, 2 Nov"]);
    fireEvent.click(screen.getByRole("button", { name: "Groups" }));
    await waitFor(() =>
      expect(within(stoneOf(RIVER_IDS.root) as HTMLElement).queryAllByRole("link")).toHaveLength(0),
    );
    expect(
      within(stoneOf(RIVER_IDS.root) as HTMLElement).getByText("Notes · Session records"),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Drive" }));
    await waitFor(() => expect(last(fake.rivers)).toMatchObject({ mode: "title" }));
    await waitFor(() =>
      expect(places("chart").every((el) => el.dataset.mode === "title")).toBe(true),
    );
    expect(within(stoneOf(RIVER_IDS.work) as HTMLElement).queryAllByRole("link")).toHaveLength(0);
    expect(
      within(stoneOf(RIVER_IDS.root) as HTMLElement).getByText("12 collections · 3 files"),
    ).toBeInTheDocument();
  });

  it("offers Unfold only on the focus's child stones: never the parent or a grandchild", async () => {
    const fake = await opened(fakeClient());
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(5));
    fireEvent.click(screen.getByRole("button", { name: "Unfold Notes" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    // Journal holds collections but sits in Notes' bank: a grandchild.
    expect(screen.queryByRole("button", { name: "Unfold Journal" })).toBeNull();
    const asked = fake.rivers.length;
    button(RIVER_IDS.journal).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "u" });
    expect(fake.rivers).toHaveLength(asked);

    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(crumbs()).toEqual(["tgdrive", "Notes"]));
    // tgdrive is the parent here, and holds collections.
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("chart");
    expect(screen.queryByRole("button", { name: "Unfold tgdrive" })).toBeNull();
    expect(screen.getByRole("button", { name: "Unfold Journal" })).toBeInTheDocument();
    const before = fake.rivers.length;
    button(RIVER_IDS.root).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "u" });
    expect(fake.rivers).toHaveLength(before);
  });

  it("draws each stone's mode as the frame answers it, never relabelled", async () => {
    const fake = await opened(fakeClient());
    // A stone whose stored view wins over nothing: the frame says `records` for one stone only.
    fake.frame = (input) => {
      const frame = riverFrame(input);
      return {
        ...frame,
        stones: frame.stones.map((stone) =>
          stone.node.id === RIVER_IDS.notes
            ? { ...stone, view: { ...stone.view, mode: "records" } }
            : stone,
        ),
      };
    };
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(5));
    expect(stoneOf(RIVER_IDS.notes)?.dataset.mode).toBe("records");
    expect(stoneOf("n-sessions")?.dataset.mode).toBe("names");
  });

  it("knows an unfolded bank's member is two levels down: one read on switching to Journey", async () => {
    const fake = await opened(fakeClient());
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(5));
    fireEvent.click(screen.getByRole("button", { name: "Unfold Notes" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    fireEvent.click(button(RIVER_IDS.journal));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("chart"));
    await waitFor(() => expect(last(fake.rivers)?.focus).toBe(RIVER_IDS.journal));
    await waitFor(() =>
      expect(screen.getByTestId("journey-level").textContent).toBe(
        "Red bridge · Level 3 · Journal",
      ),
    );
    const before = fake.rivers.length;
    fireEvent.click(screen.getByRole("button", { name: "One level" }));
    await waitFor(() => expect(landscape()).toBe("bridge"));
    expect(fake.rivers.slice(before).map((input) => input.page_size)).toEqual([5]);
  });
});

describe("the keyboard (E02-REQ-20)", () => {
  it("walks with → ↓ Enter ← Esc, and U unfolds in Chart", async () => {
    await opened(fakeClient());
    const map = screen.getByRole("navigation", { name: "River map, tgdrive" });
    button(RIVER_IDS.root).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowRight" });
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(document.activeElement).toBe(button("n-sessions"));
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    // Enter, as a key: the map opens the stone it is on.
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    expect(map).toHaveAccessibleName("River map, tgdrive › Notes");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowLeft" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river"));
    // The stone left behind keeps focus: it is now a child on the right bank.
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("right");

    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(document.activeElement).toBe(button(RIVER_IDS.root));

    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(0));
    button(RIVER_IDS.notes).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "u" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
  });

  it("moves through a stone's rows; Esc closes the open panels, then deselects", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    button(RIVER_IDS.y2026).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    expect(document.activeElement).toBe(rows[0]);
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(document.activeElement).toBe(rows[1]);
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    expect(rows[1]).toHaveAttribute("aria-current", "true");
    // Selecting a row opens the inspector (E02-REQ-23): the first Escape folds it, the row stays.
    expect(screen.getByRole("complementary", { name: "Inspector" })).toBeInTheDocument();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    expect(rows[1]).toHaveAttribute("aria-current", "true");
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(rows[1]).not.toHaveAttribute("aria-current");
  });
});

describe("step marks (E02-REQ-21, OKR-5)", () => {
  it("records one paint mark after each step's start mark", async () => {
    await opened(fakeClient());
    expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(0);
    let steps = 0;
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      await travel(id);
      steps += 1;
      await waitFor(() =>
        expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(steps),
      );
    }
    const starts = performance.getEntriesByName("journey.step.start");
    const paints = performance.getEntriesByName("journey.step.paint");
    expect(starts).toHaveLength(3);
    paints.forEach((paint, i) => {
      expect(paint.startTime).toBeGreaterThanOrEqual(starts[i].startTime);
      if (i + 1 < starts.length)
        expect(paint.startTime).toBeLessThanOrEqual(starts[i + 1].startTime);
    });
  });

  it("pairs each step's paint with its own start by step id, never cancelling an earlier paint", async () => {
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      next += 1;
      frames.set(next, callback);
      return next;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
    await opened(fakeClient());
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    // The second step settles before the browser draws the first.
    fireEvent.click(button(RIVER_IDS.journal));
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(0);
    act(() => {
      for (const [id, callback] of [...frames]) {
        frames.delete(id);
        callback(performance.now());
      }
    });
    const step = (entry: PerformanceEntry) => (entry as PerformanceMark).detail?.step;
    const starts = performance.getEntriesByName("journey.step.start").map(step);
    const paints = performance.getEntriesByName("journey.step.paint").map(step);
    expect(starts).toHaveLength(2);
    expect(new Set(starts).size).toBe(2);
    expect(paints).toEqual(starts);
  });

  it("never throws when the timeline refuses a mark", async () => {
    vi.spyOn(performance, "mark").mockImplementation(() => {
      throw new Error("no timeline");
    });
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
  });
});

describe("a failed frame (E02-REQ-22, INV-14)", () => {
  it("keeps the last frame and the breadcrumb, says why, and Retry asks the same input", async () => {
    const fake = await opened(fakeClient());
    fake.fail = STORAGE_FAILED;
    fireEvent.click(button(RIVER_IDS.notes));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("The drive's replica could not be read.");
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river");
    expect(within(breadcrumb()).getByText("tgdrive")).toBeInTheDocument();
    const failed = last(fake.rivers);
    fake.fail = null;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    expect(last(fake.rivers)).toEqual(failed);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("a stale frame (INV-18, KD/AD-9)", () => {
  it("re-reads the current frame in place on a watch event, and reopens an ended watch once", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const count = fake.rivers.length;
    performance.clearMarks();
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(last(fake.rivers)).toEqual(fake.rivers[count - 1]);
    expect(performance.getEntriesByName("journey.step.start")).toHaveLength(0);
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => fake.watches[0].onEnd?.(null));
    expect(fake.watches).toHaveLength(2);
    act(() => fake.watches[1].onEnd?.(null));
    expect(fake.watches).toHaveLength(2);
  });

  it("re-reads the frame on screen after a failed step, never the failed step's focus", async () => {
    const fake = await opened(fakeClient());
    fake.fail = STORAGE_FAILED;
    fireEvent.click(button(RIVER_IDS.notes));
    await screen.findByRole("alert");
    fake.fail = null;
    const count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: false });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(last(fake.rivers)?.focus).toBeNull();
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(stoneOf(RIVER_IDS.root)?.dataset.place).toBe("river");
  });

  it("re-reads the step in flight when an event arrives during it, and paints once", async () => {
    const fake = await opened(fakeClient());
    const held = gate();
    fake.riverGate = held.promise;
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(last(fake.rivers)?.focus).toBe(RIVER_IDS.notes));
    const count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "2", changed: [], more: false });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(last(fake.rivers)?.focus).toBe(RIVER_IDS.notes);
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    await waitFor(() => expect(performance.getEntriesByName("journey.step.paint")).toHaveLength(1));
    expect(performance.getEntriesByName("journey.step.start")).toHaveLength(1);
  });
});

describe("focus (E02-REQ-20)", () => {
  it("never moves focus on a watch tick: the pager, or the page outside the map, keep it", async () => {
    const fake = await opened(fakeClient());
    // A key pressed in the map first: the person walks by keyboard, then leaves for the pager.
    button(RIVER_IDS.root).focus();
    fireEvent.keyDown(button(RIVER_IDS.root), { key: "ArrowRight" });
    expect(document.activeElement).toBe(button(RIVER_IDS.notes));
    const next = within(screen.getByTestId("journey-pager")).getByRole("button", {
      name: "Next collections",
    });
    next.focus();
    let count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "tick-1", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(document.activeElement).toBe(next);
    next.blur();
    expect(document.activeElement).toBe(document.body);
    count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: "tick-2", changed: [], more: true });
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    expect(document.activeElement).toBe(document.body);
  });

  it("gives the current stone focus when a keyboard travel took the focused row away", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    // 2026 is a records stone on Journal's bank: focus one of its rows.
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "ArrowLeft" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    // Notes' frame draws no 2026: the row went with it, and the river takes focus.
    expect(stoneOf(RIVER_IDS.y2026)).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.notes)));
  });
});

describe("the breadcrumb by keyboard (E02-REQ-10, E02-REQ-20)", () => {
  it("lands focus on the new focus stone after Enter on a crumb", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const notes = within(breadcrumb()).getByRole("button", { name: "Notes" });
    notes.focus();
    fireEvent.keyDown(notes, { key: "Enter" });
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));
    // The crumb is the current crumb now, not a button: the river holds focus, never the page.
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.notes)));
  });

  it("deselects the row on Enter on the focus's own crumb, and gives the river focus", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    const reads = fake.rivers.length;
    const own = within(breadcrumb()).getByRole("button", { name: "2026" });
    own.focus();
    fireEvent.keyDown(own, { key: "Enter" });
    await waitFor(() => expect(rows[0]).not.toHaveAttribute("aria-current"));
    expect(within(breadcrumb()).queryByRole("button", { name: "2026" })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(RIVER_IDS.y2026)));
    expect(fake.rivers).toHaveLength(reads);
  });
});

describe("watch ticks are coalesced (INV-18, RJ/AD-11)", () => {
  it("reads at most twice for a burst of twenty ticks, and not at all for the revision on screen", async () => {
    const fake = await opened(fakeClient());
    const onScreen = riverFrame(last(fake.rivers) as GraphRiverInput).revision;
    let count = fake.rivers.length;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      fake.watches[0].onEvent({ domain: "tgdrive", revision: onScreen, changed: [], more: false });
    });
    await act(async () => {});
    expect(fake.rivers).toHaveLength(count);
    const held = gate();
    fake.riverGate = held.promise;
    await waitFor(() => expect(fake.watches.length).toBeGreaterThan(0));
    act(() => {
      for (let tick = 1; tick <= 20; tick += 1) {
        fake.watches[0].onEvent({
          domain: "tgdrive",
          revision: `burst-${tick}`,
          changed: [],
          more: false,
        });
      }
    });
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 1));
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() => expect(fake.rivers).toHaveLength(count + 2));
    await act(async () => {});
    count += 2;
    expect(fake.rivers).toHaveLength(count);
  });
});

describe("reduced motion (E02-REQ-41, RJ/AD-12)", () => {
  it("marks the view still when the system asks for reduced motion", async () => {
    // Replaced and put back by hand: the setup's `matchMedia` is a mock a spy's restore would empty.
    const original = window.matchMedia;
    window.matchMedia = (query: string) =>
      ({
        matches: query === "(prefers-reduced-motion: reduce)",
        media: query,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }) as MediaQueryList;
    try {
      await opened(fakeClient());
      expect(screen.getByRole("region", { name: "River" })).toHaveAttribute(
        "data-motion",
        "reduce",
      );
    } finally {
      window.matchMedia = original;
    }
  });

  it("moves when the system does not ask for reduced motion", async () => {
    await opened(fakeClient());
    expect(screen.getByRole("region", { name: "River" })).toHaveAttribute("data-motion", "full");
  });
});

describe("axe (E02-REQ-44, OKR-7)", () => {
  it("finds no moderate, serious or critical violation in Journey or Chart", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const view = screen.getByRole("region", { name: "River" });
    expect(await axeSerious(view)).toEqual([]);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    expect(await axeSerious(view)).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(0));
    expect(await axeSerious(view)).toEqual([]);
  });
});

const JOURNAL_LINK = `keeper://d/tgdrive/node/${RIVER_IDS.journal}`;
const journalView = `keeper://view/journey?focus=${encodeURIComponent(JOURNAL_LINK)}`;

describe("new window (E02-REQ-32)", () => {
  beforeEach(() => {
    vi.mocked(journeyOpenWindow).mockReset().mockResolvedValue("opened");
  });

  it("Ctrl Enter on Journal, twice: one invoke per press, the same view link and title", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    button(RIVER_IDS.journal).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter", ctrlKey: true });
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(2));
    expect(vi.mocked(journeyOpenWindow).mock.calls).toEqual([
      [journalView, "Journal"],
      [journalView, "Journal"],
    ]);
    // A chord never travels the map.
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river");
  });

  it("on a row opens the row's own stone, never the leaf (INV-13)", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    const rows = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "Enter", metaKey: true });
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(journeyOpenWindow).toHaveBeenCalledWith(
      `keeper://view/journey?focus=${encodeURIComponent(`keeper://d/tgdrive/node/${RIVER_IDS.y2026}`)}`,
      "2026",
    );
  });

  it("the New window button opens the selected row's stone, else the current stone", async () => {
    await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    fireEvent.click(screen.getByRole("button", { name: "New window" }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(vi.mocked(journeyOpenWindow).mock.calls[0]?.[1]).toBe("Notes");
    // The legend names the chord.
    expect(screen.getByText("Ctrl Enter").closest("span")?.textContent).toBe(
      "Ctrl EnterNew window",
    );
  });
});

describe("the leaf viewer and the map it leaves (E02-REQ-33, E02-REQ-34)", () => {
  beforeEach(() => {
    vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
    vi.mocked(filesReadonlyText)
      .mockReset()
      .mockImplementation(async (_domain, entryId) => ({
        text: riverLeafText(entryId) ?? "",
        truncated: false,
      }));
  });

  async function atYear(fake: Fake) {
    await opened(fake);
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    return within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
  }

  it("Open is offered for a selected row only, and Enter on the selected row opens it", async () => {
    const rows = await atYear(fakeClient());
    const open = screen.getByRole("button", { name: "Open" });
    expect(open).toBeDisabled();
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    expect(open).toBeEnabled();
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    const dialog = await screen.findByRole("dialog", { name: "Harbor walk" });
    expect(
      within(within(dialog).getByRole("navigation", { name: "Breadcrumb" }))
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
  });

  it("closing the viewer keeps the focus, selection, layout and page, and focus returns to the row", async () => {
    const fake = fakeClient();
    const rows = await atYear(fake);
    fireEvent.click(rows[1]);
    const before = {
      focus: last(fake.rivers)?.focus,
      layout: last(fake.rivers)?.layout,
      page: last(fake.rivers)?.page,
      asked: fake.rivers.length,
      crumbs: crumbs(),
    };
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    const dialog = await screen.findByRole("dialog", { name: "Winter light" });
    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(fake.rivers).toHaveLength(before.asked);
    expect(last(fake.rivers)?.focus).toBe(before.focus);
    expect(last(fake.rivers)?.layout).toBe(before.layout);
    expect(last(fake.rivers)?.page).toBe(before.page);
    expect(crumbs()).toEqual(before.crumbs);
    const after = within(stoneOf(RIVER_IDS.y2026) as HTMLElement).getAllByRole("link");
    expect(after[1]).toHaveAttribute("aria-current", "true");
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
    await waitFor(() => expect(document.activeElement).toBe(after[1]));

    // While a leaf is open, L and M are the viewer's: neither the light nor Motion behind it moves.
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    const reading = await screen.findByRole("dialog", { name: "Winter light" });
    const river = screen.getByRole("region", { name: "River" });
    const lightBefore = river.dataset.light;
    const motionBefore = river.dataset.motion;
    fireEvent.keyDown(reading, { key: "l" });
    fireEvent.keyDown(reading, { key: "M" });
    expect(river.dataset.light).toBe(lightBefore);
    expect(river.dataset.motion).toBe(motionBefore);
    fireEvent.keyDown(reading, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // Back to river does the same.
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    fireEvent.click(await screen.findByRole("button", { name: /Back to river/ }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(fake.rivers).toHaveLength(before.asked);
    expect(after[1]).toHaveAttribute("aria-current", "true");
  });
});

describe("the Web UI's binding (RJ/AD-14)", () => {
  it("offers no Open and opens no shell window without the shell", async () => {
    vi.mocked(journeyOpenWindow).mockClear();
    await opened(fakeClient(), null);
    await travel(RIVER_IDS.notes);
    expect(screen.queryByRole("button", { name: "Open" })).toBeNull();
    expect(screen.queryByRole("button", { name: "New window" })).toBeNull();
    button(RIVER_IDS.journal).focus();
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter", ctrlKey: true });
    expect(journeyOpenWindow).not.toHaveBeenCalled();
  });
});

describe("a detached window (E02-REQ-32, INV-14)", () => {
  it("starts at its focus with the breadcrumb from the root, and says the title", async () => {
    const fake = fakeClient();
    const onFocusTitle = vi.fn();
    render(
      <RiverView
        focus={{ domain: "tgdrive", server: RIVER_DOMAIN.server, node: RIVER_IDS.journal }}
        detached
        onFocusTitle={onFocusTitle}
      />,
    );
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    expect(fake.rivers[0]?.focus).toBe(RIVER_IDS.journal);
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal"]);
    expect(onFocusTitle).toHaveBeenLastCalledWith("Journal");
  });

  it("says a focus's domain is not on this device, with no Settings link", async () => {
    const fake = fakeClient();
    render(<RiverView focus={{ domain: "neuradrive", node: "n-1" }} detached />);
    expect(await screen.findByText("neuradrive is not on this device.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Settings › Drives" })).toBeNull();
    expect(fake.rivers).toHaveLength(0);
    // The breadcrumb and the map's landmark name the domain, never "Reading drives…".
    expect(crumbs()).toEqual(["neuradrive"]);
    expect(within(breadcrumb()).getByText("neuradrive")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("navigation", { name: "River map, neuradrive" })).toBeInTheDocument();
  });

  it("never follows a link opened in keeper's window", async () => {
    const fake = fakeClient();
    render(<RiverView focus={{ domain: "tgdrive", node: RIVER_IDS.journal }} detached />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
    const asked = fake.rivers.length;
    act(() => {
      openedLinkStore.getState().keep({
        kind: "view",
        view: "journey",
        focus: { kind: "node", domain: "tgdrive", node: RIVER_IDS.y2026 },
      });
    });
    await act(async () => {});
    expect(fake.rivers).toHaveLength(asked);
  });
});

describe("a journey link opened in keeper's window (D1.3 hand-off)", () => {
  const to2026 = {
    kind: "view" as const,
    view: "journey",
    focus: {
      kind: "node" as const,
      server: RIVER_DOMAIN.server,
      domain: "tgdrive",
      node: RIVER_IDS.y2026,
    },
  };

  it("travels there, once per opened link", async () => {
    const fake = await opened(fakeClient());
    act(() => openedLinkStore.getState().keep(to2026));
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026"]);
    const asked = fake.rivers.length;
    // The same store state again (a re-render, another subscriber) is not a new link.
    act(() => openedLinkStore.setState({ held: null }));
    await act(async () => {});
    expect(fake.rivers).toHaveLength(asked);
  });

  it("opens at a link that switched to the view before it mounted, and not again on a remount", async () => {
    openedLinkStore.getState().keep(to2026);
    const fake = fakeClient();
    const first = render(<RiverView />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
    expect(fake.rivers[0]?.focus).toBe(RIVER_IDS.y2026);
    first.unmount();
    const again = fakeClient();
    render(<RiverView />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    expect(again.rivers[0]?.focus).toBeNull();
  });

  it("keeps the map walked and says in the error bar that a link's domain is not here", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    const asked = fake.rivers.length;
    act(() =>
      openedLinkStore.getState().keep({
        ...to2026,
        focus: { ...to2026.focus, domain: "neuradrive" },
      }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("neuradrive is not on this device.");
    expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river");
    expect(crumbs()).toEqual(["tgdrive", "Notes"]);
    expect(fake.rivers).toHaveLength(asked);
    expect(screen.queryByRole("button", { name: "Settings › Drives" })).toBeNull();
  });

  it("says a link's domain is not here, naming it in the breadcrumb, before any drive is walked", async () => {
    openedLinkStore
      .getState()
      .keep({ ...to2026, focus: { ...to2026.focus, domain: "neuradrive" } });
    fakeClient();
    render(<RiverView />);
    expect(await screen.findByText("neuradrive is not on this device.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Settings › Drives" })).toBeInTheDocument();
    expect(crumbs()).toEqual(["neuradrive"]);
    expect(screen.getByRole("navigation", { name: "River map, neuradrive" })).toBeInTheDocument();
  });

  it("ignores a link to another view", async () => {
    const fake = await opened(fakeClient());
    const asked = fake.rivers.length;
    act(() => openedLinkStore.getState().keep({ kind: "view", view: "graph" }));
    await act(async () => {});
    expect(fake.rivers).toHaveLength(asked);
  });
});

describe("panels and incoming during a step in flight (journey E02 S3)", () => {
  it("re-asks a Chart travel in flight with the new budget when a panel opens, minting no step", async () => {
    const fake = await opened(fakeClient());
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(places("chart").length).toBeGreaterThan(5));
    const starts = performance.getEntriesByName("journey.step.start").length;
    const held = gate();
    fake.riverGate = held.promise;
    fireEvent.click(button(RIVER_IDS.notes));
    await waitFor(() => expect(last(fake.rivers)?.focus).toBe(RIVER_IDS.notes));
    fireEvent.click(screen.getByRole("button", { name: "Unfold inspector" }));
    await waitFor(() =>
      expect(last(fake.rivers)).toMatchObject({ focus: RIVER_IDS.notes, budget: 9 }),
    );
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() =>
      expect(
        screen.getByRole("navigation", { name: "River map, tgdrive › Notes" }),
      ).toBeInTheDocument(),
    );
    expect(places("chart").length).toBeLessThanOrEqual(9);
    expect(performance.getEntriesByName("journey.step.start")).toHaveLength(starts + 1);
  });

  it("hides incoming links asked while Show's frame is still loading", async () => {
    const fake = await opened(fakeClient());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    fireEvent.click(document.querySelector(`[data-row="f-2026-0"]`) as HTMLElement);
    const bar = document.querySelector<HTMLElement>(".journey-bottom") as HTMLElement;
    const held = gate();
    fake.riverGate = held.promise;
    fireEvent.click(within(bar).getByRole("button", { name: "3 incoming" }));
    await waitFor(() => expect(last(fake.rivers)?.selected).toBe("f-2026-0"));
    fireEvent.click(within(bar).getByRole("button", { name: "Hide incoming" }));
    await waitFor(() => expect(last(fake.rivers)?.selected).toBeUndefined());
    fake.riverGate = null;
    await act(async () => held.open());
    await waitFor(() =>
      expect(within(bar).getByRole("button", { name: "3 incoming" })).toBeInTheDocument(),
    );
    expect(places("source")).toHaveLength(0);
  });
});
