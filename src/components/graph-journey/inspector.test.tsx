/**
 * The Inspector over the water (journey E02 S3) through the real `createCoreClient` over the
 * fixture transport (`dev/river-transport.ts`): inspect a row and a collection, locks and their
 * reasons, Edit / Save / Cancel through `graph.edit` (kept, refused, rejected, proposed), Changed
 * elsewhere, a stone's View, Show incoming on the map, markup as text (INV-12), the breadcrumb in
 * every state (INV-14) and axe while editing over a search (E02-REQ-44).
 */
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  DomainVm,
  GraphEditInput,
  GraphRiverInput,
  GraphRiverNodeVm,
  GraphViewNodeOutput,
  ViewNode,
} from "@/lib/core/gen/operations";
import { withPlaceViewAction } from "@/lib/places/requested-place";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { itsTurn } from "@/test/letter-turn";
import { editNode, growRiver, RIVER_DOMAIN, RIVER_IDS, viewNode } from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import { resetAskAboutForTest } from "./ask-gate";
import {
  type AskDispatchHost,
  type AskLiveContext,
  openSavedAboutNode,
  peekFileApproval,
  prepareAboutLiveOpen,
  resetAskHandoffForTest,
  settleAboutOpen,
} from "./ask-handoff";
import type { Atlas, Place } from "./atlas";
import { ASK_HANDOFF, FACE_FILTER } from "./pressed";
import RiverView from "./river-view";
import type { AboutOpenContext, AboutSectionProps, JourneyShell } from "./shell-port";

beforeAll(async () => {
  await Promise.all([FACE_FILTER.load(), ASK_HANDOFF.load()]);
});

const TARGET = { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain };

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) {
    const have = Array.from(document.querySelectorAll<HTMLElement>("[data-stone-button]")).map(
      (n) => n.dataset.stoneButton,
    );
    throw new Error(`no stone button ${id} (have: ${have.join(", ")})`);
  }
  return el;
};
const rowOf = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-row="${id}"]`);
  if (el === null) throw new Error(`no row ${id}`);
  return el;
};
const panel = () => screen.getByRole("complementary", { name: "Inspector" });
const field = (name: string) => {
  const el = panel().querySelector<HTMLElement>(`[data-field="${name}"]`);
  if (el === null) throw new Error(`no field ${name}`);
  return el;
};
const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);
const called = (t: RiverTransport, operation: string) =>
  t.calls.filter((c) => c.operation === operation).map((c) => c.input);

async function travel(id: string) {
  await waitFor(() => expect(button(id)).toBeInTheDocument());
  fireEvent.click(button(id));
  await waitFor(() => expect(stoneOf(id)?.dataset.place).toBe("river"));
}

/** Open the view and walk Flow A to 2026 at the falls. */
async function at2026() {
  render(<RiverView />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
  await travel(RIVER_IDS.notes);
  await travel(RIVER_IDS.journal);
  await travel(RIVER_IDS.y2026);
  await screen.findByRole("list", { name: "2026 entries" });
}

/** The inspector whole: it opens as a summary, and All properties lists the rest. */
async function allProperties() {
  const toggle = await screen.findByTestId("journey-inspector-toggle");
  if (panel().dataset.expanded !== "true") fireEvent.click(toggle);
}

/** Flow A step 5: Harbor walk selected, the inspector read. */
async function inspectHarborWalk() {
  await at2026();
  fireEvent.click(rowOf(RIVER_IDS.harborWalk));
  await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
  await allProperties();
}

async function axeSerious(root: Element) {
  const result = await axe.run(root, { resultTypes: ["violations"] });
  return result.violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

afterEach(() => {
  resetAskAboutForTest();
  resetAskHandoffForTest();
  primaryViewStore.setState({ view: RIVER_VIEW });
  resetCoreClientForTest();
});

describe("inspect (E02-REQ-23, E02-REQ-24)", () => {
  it("reads Harbor walk once and shows its properties, locks, source and incoming links", async () => {
    const t = rig();
    await inspectHarborWalk();
    const asked = (called(t, "graph.view_node") as ViewNode[]).filter(
      (v) => v.node === RIVER_IDS.harborWalk,
    );
    expect(asked).toEqual([{ node: RIVER_IDS.harborWalk, target: TARGET }]);
    expect(within(panel()).getByText("Resource · Markdown")).toBeInTheDocument();

    // Parent 2026, locked by the drive's path; Type and Date locked by the server.
    expect(within(field("parent")).getByText("2026")).toBeInTheDocument();
    const parentLock = within(field("parent")).getByRole("img", { name: "Locked" });
    expect(parentLock).toHaveAttribute("tabindex", "0");
    expect(parentLock).toHaveAttribute("title", "Set by the drive's path.");
    expect(parentLock).toHaveAccessibleDescription("Set by the drive's path.");
    expect(within(field("type")).getByText("Resource")).toBeInTheDocument();
    expect(within(field("type")).getByRole("img", { name: "Locked" })).toHaveAccessibleDescription(
      "Set by the server.",
    );
    expect(within(field("date")).getByText("18 Dec 2026")).toBeInTheDocument();
    expect(within(field("date")).getByRole("img", { name: "Locked" })).toBeInTheDocument();
    // The band and its number; the property itself is no row of its own.
    expect(within(field("priority")).getByText("High")).toHaveTextContent(/^High 20$/);
    expect(within(field("priority")).queryByRole("img", { name: "Locked" })).toBeNull();
    expect(document.querySelector('[data-field="property:keeper:priority"]')).toBeNull();
    expect(within(field("status")).getByText("Draft")).toBeInTheDocument();
    expect(within(field("tags")).getByText("#harbor")).toBeInTheDocument();
    expect(within(field("property:okf:weather")).getByText("Fog")).toBeInTheDocument();

    const source = within(panel()).getByRole("region", { name: "Source" });
    expect(within(source).getByText("10-notes/journal/2026/harbor-walk.md")).toBeInTheDocument();
    expect(within(source).getByRole("img", { name: "Locked" })).toHaveAccessibleDescription(
      "Names the file this node stands for.",
    );

    const links = within(panel()).getByRole("list", { name: "Incoming links" });
    expect(
      within(links)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Pier scheduleWork", "Dawn surveySession records", "Harbor dayEvents"]);
    expect(within(panel()).getByText("Incoming links").textContent).toContain("3");

    // The row stays a row (INV-13), the breadcrumb ends with it, and 2026's 32 entries list.
    expect(stoneOf(RIVER_IDS.harborWalk)).toBeNull();
    expect(rowOf(RIVER_IDS.harborWalk)).toHaveAttribute("aria-current", "true");
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    await waitFor(() =>
      expect(called(t, "graph.find")).toContainEqual(
        expect.objectContaining({ collection: RIVER_IDS.y2026, limit: 100 }),
      ),
    );
  });

  it("marks a description a model wrote, folded and whole, and none a person wrote (D-72)", async () => {
    const marks = () => panel().querySelectorAll(".journey-water-prose .journey-said-mark").length;
    for (const [model, count] of [
      [undefined, 0],
      [{ stale: true }, 1],
    ] as const) {
      rig();
      growRiver.say(RIVER_IDS.harborWalk, { model });
      await at2026();
      fireEvent.click(rowOf(RIVER_IDS.harborWalk));
      await waitFor(() => expect(panel()).toHaveTextContent("Fog over the pier"));
      expect(panel().dataset.expanded).not.toBe("true");
      expect(marks()).toBe(count);
      await allProperties();
      const whole = within(panel()).getByRole("region", { name: "Description" });
      expect(whole).toHaveTextContent("Fog over the pier");
      expect(marks()).toBe(count);
      if (count > 0) expect(whole).toHaveTextContent(/Written by a model\. Out of date/);
      cleanup();
    }
  });

  it("inspects the focus collection from the current stone, or I with no row, with its View", async () => {
    const t = rig();
    await at2026();
    fireEvent.click(button(RIVER_IDS.y2026));
    await allProperties();
    await waitFor(() => expect(within(field("type")).getByText("Collection")).toBeInTheDocument());
    expect(
      (called(t, "graph.view_node") as ViewNode[]).filter((v) => v.node === RIVER_IDS.y2026),
    ).toEqual([{ node: RIVER_IDS.y2026, target: TARGET }]);
    const view = within(panel()).getByRole("region", { name: "View" });
    expect(within(view).getByText("Ordered records")).toBeInTheDocument();
    expect(within(view).getByText("4")).toBeInTheDocument();
    expect(within(field("parent")).getByText("Journal")).toBeInTheDocument();

    // I closes it, leaving the map whole, and opens it as a summary again.
    fireEvent.keyDown(button(RIVER_IDS.y2026), { key: "i" });
    await itsTurn();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    fireEvent.keyDown(button(RIVER_IDS.y2026), { key: "I" });
    await itsTurn();
    expect(panel()).toHaveAttribute("data-expanded", "false");
    await waitFor(() => expect(within(panel()).getByText("2026")).toBeInTheDocument());
  });

  it("says when a file and a folder were made and changed, folded and whole (map-ways E01-REQ-14)", async () => {
    rig();
    const told = (name: string, whole: boolean) => {
      const row = panel().querySelector(whole ? `[data-field="${name}"]` : `[data-fact="${name}"]`);
      return row?.textContent;
    };
    const day = String.raw`\d{1,2} [A-Z][a-z]{2} \d{4}`;
    const moment = day + String.raw`, \d{2}:\d{2}`;
    await at2026();
    // Harbor walk, changed today by the person, and the folder it lies in.
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(told("created", false)).toBeDefined());
    const walk = [
      // Whose a change of the file itself was is not known on a device.
      new RegExp(`^Created${moment}1 week ago$`),
      new RegExp(`^Modified${moment}(just now|\\d+ (minute|hour)s? ago) · by you$`),
    ];
    expect(told("created", false)).toMatch(new RegExp(`^Created${day}1 week ago$`));
    expect(told("modified", false)).toMatch(
      new RegExp(`^Modified${day}(just now|[0-9]+ (minute|hour)s? ago)$`),
    );
    // The date the document says of itself stays what it is.
    const dateRow = within(panel()).getByText("Date").closest(".journey-water-fact");
    expect(dateRow).not.toBeNull();
    expect(within(dateRow as HTMLElement).getByText("18 Dec 2026")).toBeInTheDocument();
    await allProperties();
    expect(told("created", true)).toMatch(walk[0]);
    expect(told("modified", true)).toMatch(walk[1]);
    expect(within(field("date")).getByText("18 Dec 2026")).toBeInTheDocument();

    fireEvent.click(button(RIVER_IDS.y2026));
    await waitFor(() => expect(within(field("type")).getByText("Collection")).toBeInTheDocument());
    const folder = [
      new RegExp(`^Created${moment}1 year ago · by you$`),
      new RegExp(`^Modified${moment}.+ · by another person$`),
    ];
    expect(told("created", true)).toMatch(folder[0]);
    expect(told("modified", true)).toMatch(folder[1]);
    fireEvent.click(screen.getByTestId("journey-inspector-toggle"));
    expect(told("created", false)).toMatch(new RegExp(`^Created${day}1 year ago$`));
    expect(told("modified", false)).toMatch(new RegExp(`^Modified${day}(yesterday|.+ ago)$`));
  });

  it("says that the dates of a file whose row is not here are not known here (E01-REQ-13)", async () => {
    rig();
    await at2026();
    fireEvent.click(rowOf("f-2026-3"));
    await within(panel()).findByText("Jetty repairs");
    expect(within(panel()).getAllByText("Not known here")).toHaveLength(2);
    expect(within(panel()).getByRole("button", { name: "Copy where it leads" })).toBeEnabled();
    await allProperties();
    await waitFor(() => expect(within(panel()).getByText("Jetty repairs")).toBeInTheDocument());
    expect(field("created")).toHaveTextContent(/^CreatedNot known here$/);
    expect(field("modified")).toHaveTextContent(/^ModifiedNot known here$/);
  });

  it("has a fixture whose document says its own date, as keeper answers it (E01-REQ-10)", () => {
    const said = (value: string) =>
      growRiver.file(RIVER_IDS.y2026, `f-${value}`, "Tide tables", undefined, {
        properties: { "keeper:created_at": value },
      });
    const times = (id: string) => viewNode({ node: id, target: TARGET }).times;
    const own = times(said("2019-05-04T08:00:00Z"));
    expect(own?.created_ms).toBe(Date.UTC(2019, 4, 4, 8));
    expect(own?.created_by).toBeUndefined();
    expect(times(said("no date"))?.created_ms).toBeGreaterThan(Date.UTC(2019, 4, 4, 8));
  });

  it("says that the dates of an older keeper's node are not known here", async () => {
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        const { times: _, ...older } = viewNode(input as ViewNode);
        return older satisfies GraphViewNodeOutput;
      },
    });
    await inspectHarborWalk();
    expect(field("created")).toHaveTextContent(/^CreatedNot known here$/);
    expect(field("modified")).toHaveTextContent(/^ModifiedNot known here$/);
  });

  it("says why a read failed with Retry, and that a node is gone, keeping the breadcrumb (INV-14)", async () => {
    let failing = true;
    let gone = false;
    const t = rig({
      answer: (operation) => {
        if (operation !== "graph.view_node") return undefined;
        if (gone)
          throw {
            code: "NOT_FOUND",
            reason: "unknown_domain",
            message: "unknown_domain",
            retryable: false,
          };
        if (failing) {
          throw {
            code: "UNAVAILABLE",
            reason: "storage_unavailable",
            message: "The drive's replica could not be read.",
            retryable: true,
          };
        }
        return undefined;
      },
    });
    await at2026();
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    const alert = await within(panel()).findByRole("alert");
    expect(alert).toHaveTextContent("The drive's replica could not be read.");
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
    failing = false;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(within(panel()).getByText("Draft")).toBeInTheDocument());
    expect(
      (called(t, "graph.view_node") as ViewNode[]).filter((v) => v.node === RIVER_IDS.harborWalk),
    ).toHaveLength(2);

    gone = true;
    act(() => t.emit([RIVER_IDS.harborWalk]));
    await waitFor(() =>
      expect(
        within(panel()).getByText("This node is no longer in this drive."),
      ).toBeInTheDocument(),
    );
    expect(within(panel()).queryByRole("button", { name: "Retry" })).toBeNull();
    expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal", "2026", "Harbor walk"]);
  });

  it("shows markup in a title and a property as literal text, never as elements (INV-12)", async () => {
    const markup = '<img src=x onerror="alert(1)">';
    const link = '<a href="javascript:alert(1)">open</a>';
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        const model = viewNode(input as ViewNode);
        return {
          ...model,
          node: { ...model.node, title: markup },
          properties: model.properties.map((p) =>
            p.key === "okf:weather" ? { ...p, value: link, display: link } : p,
          ),
          incoming: model.incoming.map((l) => ({ ...l, source: { ...l.source, title: link } })),
        } satisfies GraphViewNodeOutput;
      },
    });
    await at2026();
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText(markup)).toBeInTheDocument());
    await allProperties();
    expect(within(panel()).getAllByText(link).length).toBeGreaterThanOrEqual(2);
    expect(panel().querySelector("img")).toBeNull();
    expect(panel().querySelector("a")).toBeNull();
  });
});

describe("edit (E02-REQ-25, E02-REQ-31)", () => {
  /** Edit, Status "Reviewed", add `field`. */
  async function editStatusAndTag() {
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(panel()).getByRole("textbox", { name: "Status" }), {
      target: { value: "Reviewed" },
    });
    const tag = within(panel()).getByRole("textbox", { name: "Add tag" });
    fireEvent.change(tag, { target: { value: "#field" } });
    fireEvent.keyDown(tag, { key: "Enter" });
  }

  it("saves one graph.edit per field, shows the values at once and syncing until accepted", async () => {
    const t = rig();
    await inspectHarborWalk();
    const changed = field("modified").textContent;
    await editStatusAndTag();
    // Parent, Type, Date and Source stay locked while editing.
    expect(within(field("parent")).getByRole("img", { name: "Locked" })).toBeInTheDocument();
    expect(within(field("date")).queryByRole("textbox")).toBeNull();
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(within(panel()).getByText("Saved on this device · syncing")).toBeInTheDocument(),
    );
    expect((called(t, "graph.edit") as GraphEditInput[]).map((c) => c.edit)).toEqual([
      {
        kind: "set_property",
        node_id: RIVER_IDS.harborWalk,
        key: "okf:status",
        value: { kind: "text", value: "Reviewed" },
      },
      { kind: "add_tag", node_id: RIVER_IDS.harborWalk, tag: "field" },
    ]);
    expect(within(field("status")).getByText("Reviewed")).toBeInTheDocument();
    expect(within(field("tags")).getByText("#field")).toBeInTheDocument();
    expect(within(panel()).queryByRole("button", { name: "Save" })).toBeNull();
    // The map keeps its selection.
    expect(rowOf(RIVER_IDS.harborWalk)).toHaveAttribute("aria-current", "true");
    // Read back after the save: still pending, still syncing.
    await waitFor(() =>
      expect(
        (called(t, "graph.view_node") as ViewNode[]).filter((v) => v.node === RIVER_IDS.harborWalk),
      ).toHaveLength(2),
    );
    expect(within(panel()).getByText("Saved on this device · syncing")).toBeInTheDocument();
    // What waits on this device moves no date (D-110).
    expect(field("modified")).toHaveTextContent(changed ?? "");

    act(() => {
      t.accept();
    });
    await waitFor(() =>
      expect(within(panel()).queryByText("Saved on this device · syncing")).toBeNull(),
    );
    expect(within(field("status")).getByText("Reviewed")).toBeInTheDocument();
    expect(within(field("tags")).getByText("#field")).toBeInTheDocument();
    expect(field("modified")).toHaveTextContent(/just now · by you$/);
    expect(rowOf(RIVER_IDS.harborWalk)).toHaveAttribute("aria-current", "true");
  });

  it("keeps edit mode with the refusal's sentence under its field", async () => {
    const t = rig({
      answer: (operation, input) => {
        const edit = (input as GraphEditInput | undefined)?.edit;
        if (operation === "graph.edit" && edit?.kind === "set_property") {
          return { ok: false, kept: false, sentence: "A status is at most 64 characters." };
        }
        return undefined;
      },
    });
    await inspectHarborWalk();
    await editStatusAndTag();
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(field("status")).getByRole("alert")).toHaveTextContent(
        "A status is at most 64 characters.",
      ),
    );
    expect(within(panel()).getByRole("button", { name: "Save" })).toBeInTheDocument();
    expect(within(panel()).getByRole("textbox", { name: "Status" })).toHaveValue("Reviewed");
    // The tag was kept: a second Save sends only the status again.
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(called(t, "graph.edit")).toHaveLength(3));
    expect((called(t, "graph.edit")[2] as GraphEditInput).edit.kind).toBe("set_property");
  });

  it("says why a save was rejected and stays in edit mode", async () => {
    rig({
      answer: (operation) => {
        if (operation !== "graph.edit") return undefined;
        throw {
          code: "UNAVAILABLE",
          reason: "storage_unavailable",
          message: "keeper could not keep this edit on this device.",
          retryable: true,
        };
      },
    });
    await inspectHarborWalk();
    await editStatusAndTag();
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(
        within(panel()).getByText("keeper could not keep this edit on this device."),
      ).toBeInTheDocument(),
    );
    expect(within(panel()).getByRole("textbox", { name: "Status" })).toHaveValue("Reviewed");
  });

  it("Cancel restores the values with no call, keeping the selection", async () => {
    const t = rig();
    await inspectHarborWalk();
    await editStatusAndTag();
    fireEvent.click(within(panel()).getByRole("button", { name: "Cancel" }));
    expect(within(field("status")).getByText("Draft")).toBeInTheDocument();
    expect(within(field("tags")).queryByText("#field")).toBeNull();
    expect(called(t, "graph.edit")).toHaveLength(0);
    expect(rowOf(RIVER_IDS.harborWalk)).toHaveAttribute("aria-current", "true");
  });

  it("keeps a draft a watch tick changed elsewhere, and says what it reads now", async () => {
    const t = rig();
    await inspectHarborWalk();
    await editStatusAndTag();
    // Another device's edit lands while this one is editing.
    editNode({
      target: TARGET,
      edit: {
        kind: "set_property",
        node_id: RIVER_IDS.harborWalk,
        key: "okf:status",
        value: { kind: "text", value: "Published" },
      },
    });
    act(() => {
      t.accept();
    });
    await waitFor(() =>
      expect(
        within(field("status")).getByText("Changed elsewhere · now “Published”"),
      ).toBeInTheDocument(),
    );
    expect(within(panel()).getByRole("textbox", { name: "Status" })).toHaveValue("Reviewed");
  });

  it("writes a band, and shows its number once it is the drive's", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(panel()).getByRole("combobox", { name: "Priority" }), {
      target: { value: "low" },
    });
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(called(t, "graph.edit")).toHaveLength(1));
    expect((called(t, "graph.edit")[0] as GraphEditInput).edit).toEqual({
      kind: "set_priority",
      node_id: RIVER_IDS.harborWalk,
      priority: "low",
    });
    const shown = () => field("priority").querySelector(".journey-value")?.textContent;
    await waitFor(() => expect(shown()).toBe("Low"));
    act(() => {
      t.accept();
    });
    await waitFor(() => expect(shown()).toBe("Low 80"));
  });

  it("sets a stone's view with one set_view, and the stone redraws after the tick (Flow E)", async () => {
    const t = rig();
    await at2026();
    fireEvent.click(button(RIVER_IDS.y2026));
    await allProperties();
    await waitFor(() =>
      expect(within(panel()).getByRole("region", { name: "View" })).toBeInTheDocument(),
    );
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    const view = within(panel()).getByRole("region", { name: "View" });
    fireEvent.click(within(view).getByRole("radio", { name: "Ordered records" }));
    fireEvent.change(within(view).getByRole("combobox", { name: "Rows" }), {
      target: { value: "2" },
    });
    const sort = within(view).getByRole("combobox", { name: "Sort" });
    // The priority goes before every sort.
    expect([...(sort as HTMLSelectElement).options].map((option) => option.text)).toEqual([
      "Priority, then updated",
      "Priority, then date",
      "Priority, then title",
      "Priority, then order",
    ]);
    fireEvent.change(sort, { target: { value: "title" } });
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(called(t, "graph.edit")).toHaveLength(1));
    expect((called(t, "graph.edit")[0] as GraphEditInput).edit).toEqual({
      kind: "set_view",
      node_id: RIVER_IDS.y2026,
      mode: "records",
      rows: 2,
      sort: "title",
    });
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.viewSort).toBe("date");
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.viewRows).toBe("4");
    act(() => {
      t.accept();
    });
    await waitFor(() => {
      expect(stoneOf(RIVER_IDS.y2026)?.dataset.viewSort).toBe("title");
      expect(stoneOf(RIVER_IDS.y2026)?.dataset.viewRows).toBe("2");
    });
  });

  it("saves a view without the sort nobody touched, which goes on following the priorities", async () => {
    const t = rig();
    render(<RiverView />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.agents);
    fireEvent.click(button(RIVER_IDS.agents));
    await allProperties();
    await waitFor(() =>
      expect(within(panel()).getByRole("region", { name: "View" })).toBeInTheDocument(),
    );
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    const view = within(panel()).getByRole("region", { name: "View" });
    expect(within(view).getByRole("combobox", { name: "Sort" })).toHaveValue("updated");
    fireEvent.change(within(view).getByRole("combobox", { name: "Rows" }), {
      target: { value: "3" },
    });
    // A member's priority does not count as a change of the view.
    await act(async () => {
      await t.call("graph.edit", {
        target: TARGET,
        edit: { kind: "set_priority", node_id: "n-templates", priority: "high" },
      });
      t.accept();
    });
    await waitFor(() => expect(stoneOf(RIVER_IDS.agents)?.dataset.viewSort).toBe("updated"));
    expect(within(view).queryByText(/Changed elsewhere/)).toBeNull();
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(called(t, "graph.edit")).toHaveLength(2));
    const { edit } = called(t, "graph.edit")[1] as GraphEditInput;
    expect(JSON.parse(JSON.stringify(edit))).toEqual({
      kind: "set_view",
      node_id: RIVER_IDS.agents,
      mode: "names",
      rows: 3,
    });
  });

  it("on a proposing door says Proposed, keeps the accepted values and marks the fields", async () => {
    const t = rig({ door: "web" });
    await inspectHarborWalk();
    await editStatusAndTag();
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(panel()).getByText("Proposed — decide it in keeper")).toBeInTheDocument(),
    );
    expect(called(t, "graph.edit")).toHaveLength(2);
    expect(within(panel()).queryByText("Saved on this device · syncing")).toBeNull();
    expect(within(field("status")).getByText("Draft")).toBeInTheDocument();
    expect(within(field("status")).getByText("Proposed")).toBeInTheDocument();
    expect(within(field("tags")).queryByText("#field")).toBeNull();
    expect(within(field("tags")).getByText("Proposed")).toBeInTheDocument();
  });
});

describe("incoming links on the map (E02-REQ-26)", () => {
  it("draws the three sources with dashed paths ending on the row's near edges, and hides them", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Show" }));
    await waitFor(() => expect(document.querySelectorAll('[data-place="source"]')).toHaveLength(3));
    const rivers = called(t, "graph.river") as GraphRiverInput[];
    expect(rivers[rivers.length - 1]).toMatchObject({
      focus: RIVER_IDS.y2026,
      selected: RIVER_IDS.harborWalk,
    });
    const sources = [...document.querySelectorAll<HTMLElement>('[data-place="source"]')].map(
      (el) => [el.dataset.stone, Number(el.style.getPropertyValue("--x"))],
    );
    expect(sources.map(([id]) => id)).toEqual([
      RIVER_IDS.work,
      RIVER_IDS.sessions,
      RIVER_IDS.events,
    ]);
    // Each source stone shows only its source row.
    expect(
      within(stoneOf(RIVER_IDS.sessions) as HTMLElement)
        .getAllByRole("link")
        .map((r) => r.dataset.row),
    ).toEqual([RIVER_IDS.dawnSurvey]);
    const links = [...document.querySelectorAll<SVGPathElement>("path.journey-edge-links")];
    // Left-bank sources end on the row's left edge, the right-bank one on its right (riverlight 05).
    expect(Object.fromEntries(links.map((p) => [p.dataset.edge, p.dataset.end]))).toEqual({
      "l-pier": "left",
      "l-dawn": "left",
      "l-harbor-day": "right",
    });
    expect(document.querySelectorAll("path.journey-edge-contains")).toHaveLength(1);
    // The selection is unchanged, and the inspector says how to undo.
    expect(rowOf(RIVER_IDS.harborWalk)).toHaveAttribute("aria-current", "true");
    fireEvent.click(within(panel()).getByRole("button", { name: "Hide incoming" }));
    await waitFor(() => expect(document.querySelectorAll('[data-place="source"]')).toHaveLength(0));
    expect(document.querySelectorAll("path.journey-edge-links")).toHaveLength(0);
    const after = called(t, "graph.river") as GraphRiverInput[];
    expect(after[after.length - 1].selected).toBeUndefined();
  });

  it("counts a source no collection here holds and draws none for it", async () => {
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        const model = viewNode(input as ViewNode);
        const far = model.incoming[0];
        return {
          ...model,
          incoming: [
            ...model.incoming,
            {
              ...far,
              edge_id: "l-far",
              collection: null,
              source: { ...far.source, id: "far", title: "Far note" },
            },
          ],
          incoming_total: 4,
        };
      },
    });
    await inspectHarborWalk();
    expect(
      within(panel()).getByText("1 more from a domain not on this device"),
    ).toBeInTheDocument();
    expect(within(panel()).queryByText("Far note")).toBeNull();
  });

  it("travels to a source's collection and inspects the source from the incoming list", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: /Dawn survey/ }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.sessions)?.dataset.place).toBe("river"));
    await waitFor(() =>
      expect(called(t, "graph.view_node")).toContainEqual({
        node: RIVER_IDS.dawnSurvey,
        target: TARGET,
      }),
    );
    await waitFor(() => expect(within(panel()).getByText("Dawn survey")).toBeInTheDocument());
  });
});

describe("review fixes", () => {
  it("marks a queued edit from the model itself after the panel remounts", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(panel()).getByRole("textbox", { name: "Status" }), {
      target: { value: "Reviewed" },
    });
    fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(called(t, "graph.edit")).toHaveLength(1));
    // Switch away to another node and back: the inspector forgets its local saved map; the model
    // still says pending.
    fireEvent.click(rowOf(RIVER_IDS.winterLight));
    await waitFor(() => expect(within(panel()).getByText("Winter light")).toBeInTheDocument());
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(field("status")).getByText("Syncing")).toBeInTheDocument());
    expect(within(panel()).getByText("Saved on this device · syncing")).toBeInTheDocument();
    // The accepted value, never the queued one as if accepted.
    expect(within(field("status")).getByText("Draft")).toBeInTheDocument();
    act(() => {
      t.accept();
    });
    await waitFor(() => expect(within(field("status")).queryByText("Syncing")).toBeNull());
    expect(within(panel()).queryByText("Saved on this device · syncing")).toBeNull();
    expect(within(field("status")).getByText("Reviewed")).toBeInTheDocument();
  });

  for (const [name, emitArgs] of [
    ["a tick naming the node", [[RIVER_IDS.harborWalk], false]],
    ["a tick with `more` and nothing named", [[], true]],
  ] as const) {
    it(`keeps a saved tag over another node's tick, and drops it on ${name}`, async () => {
      // A model that never lists the queued tag: only the panel's saved value shows it.
      const t = rig({
        answer: (operation, input) => {
          if (operation !== "graph.view_node") return undefined;
          const model = viewNode(input as ViewNode);
          return { ...model, tags: model.tags.filter((tag) => tag !== "field") };
        },
      });
      await inspectHarborWalk();
      fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
      const tag = within(panel()).getByRole("textbox", { name: "Add tag" });
      fireEvent.change(tag, { target: { value: "field" } });
      fireEvent.keyDown(tag, { key: "Enter" });
      fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
      await waitFor(() => expect(within(field("tags")).getByText("#field")).toBeInTheDocument());
      const reads = called(t, "graph.view_node").length;
      act(() => t.emit(["n-elsewhere"]));
      await waitFor(() => expect(called(t, "graph.view_node").length).toBe(reads + 1));
      expect(within(field("tags")).getByText("#field")).toBeInTheDocument();
      act(() => t.emit([...emitArgs[0]], emitArgs[1]));
      await waitFor(() => expect(within(field("tags")).queryByText("#field")).toBeNull());
    });
  }

  it("writes a property reading `high` or `constructor` as it is (INV-12)", async () => {
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        const model = viewNode(input as ViewNode);
        const text = (key: string, value: string) => ({
          key,
          value,
          display: value,
          kind: "text" as const,
          lock: "none" as const,
          reason: null,
          editable: true,
          pending: null,
        });
        return {
          ...model,
          properties: [
            ...model.properties,
            text("okf:tide", "high"),
            text("okf:mood", "constructor"),
          ],
        };
      },
    });
    await inspectHarborWalk();
    expect(within(field("property:okf:tide")).getByText("high")).toBeInTheDocument();
    expect(within(field("property:okf:tide")).queryByText("High")).toBeNull();
    expect(within(field("property:okf:mood")).getByText("constructor")).toBeInTheDocument();
  });

  it("treats an operation not served yet as a failure with Retry, never as gone", async () => {
    rig({
      answer: (operation) => {
        if (operation !== "graph.view_node") return undefined;
        throw {
          code: "NOT_FOUND",
          reason: "unknown_operation",
          message: "no such operation, domain or entity",
          retryable: false,
        };
      },
    });
    await at2026();
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    const alert = await within(panel()).findByRole("alert");
    expect(alert).toHaveTextContent("no such operation, domain or entity");
    expect(within(alert).getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(within(panel()).queryByText("This node is no longer in this drive.")).toBeNull();
  });
});

describe("axe (E02-REQ-44)", () => {
  it("finds no serious or critical violation with Inspector editing and results on the stone", async () => {
    rig();
    await inspectHarborWalk();

    fireEvent.click(screen.getByRole("button", { name: "Filter in 2026" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter 2026" }), {
      target: { value: "harbor" },
    });
    await waitFor(() =>
      expect(
        within(screen.getByRole("list", { name: "2026 filter results" })).getAllByRole("listitem")
          .length,
      ).toBeGreaterThan(0),
    );
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    expect(await axeSerious(document.body)).toEqual([]);
  });
});

describe("Inspector Ask reactivity & return token (story 3.4)", () => {
  beforeEach(() => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
  });

  it("reacts to subscribeAvailability, hides while editing, and restores expansion on return from conversation", async () => {
    rig();
    primaryViewStore.setState({ view: RIVER_VIEW });
    let available = false;
    const listeners = new Set<() => void>();
    const setAvailable = (next: boolean) => {
      available = next;
      for (const listener of listeners) listener();
    };
    const ask = vi.fn(async (_subject, opts?: { actionId?: number }) => {
      withPlaceViewAction(opts?.actionId, () =>
        primaryViewStore.setState({ view: COMPANION_VIEW }),
      );
      return true;
    });
    const shell: JourneyShell = {
      LeafViewer: () => null,
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => available,
        subscribeAvailability: (listener) => {
          listeners.add(listener);
          return () => {
            listeners.delete(listener);
          };
        },
        linuxShortcuts: () => true,
        openInT3: vi.fn(async () => true),
        ask,
      },
    };
    render(<RiverView shell={shell} />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());

    // Initially unavailable -> Ask button absent.
    expect(screen.queryByTestId("inspector-ask-about")).toBeNull();

    // Turning Companion on reveals Ask reactively with Linux aria-keyshortcuts.
    act(() => setAvailable(true));
    const askBtn = await screen.findByTestId("inspector-ask-about");
    expect(askBtn).toHaveAttribute("aria-keyshortcuts", "Alt+A");

    // Entering Edit mode hides Ask; cancelling restores it.
    await allProperties();
    expect(panel().dataset.expanded).toBe("true");
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    expect(screen.queryByTestId("inspector-ask-about")).toBeNull();
    fireEvent.click(within(panel()).getByRole("button", { name: "Cancel" }));
    const askBtnAfter = await screen.findByTestId("inspector-ask-about");

    // Asking from expanded Inspector remembers expansion and restores Inspector on return from Companion.
    act(() => askBtnAfter.focus());
    fireEvent.click(askBtnAfter);
    await waitFor(() =>
      expect(ask).toHaveBeenCalledWith(
        {
          title: "Harbor walk",
          link: `keeper://d/tgdrive/node/${RIVER_IDS.harborWalk}`,
        },
        expect.objectContaining({ actionId: expect.any(Number), isCurrent: expect.any(Function) }),
      ),
    );
    // Simulate closing Inspector while away (as ordinary navigation would), then returning to River.
    fireEvent.click(within(panel()).getByRole("button", { name: "Close inspector" }));
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await waitFor(() => expect(panel()).toHaveAttribute("data-expanded", "true"));
    // The map comes back in steps and its row takes the focus after the Inspector is there. The way back
    // still ends where it began.
    const row = rowOf(RIVER_IDS.harborWalk);
    act(() => row.focus());
    await waitFor(() => expect(screen.getByTestId("inspector-ask-about")).toHaveFocus());
    // What the person presses next is theirs.
    fireEvent.pointerDown(row);
    act(() => row.focus());
    await act(() => new Promise((passed) => setTimeout(passed, 200)));
    expect(row).toHaveFocus();
  });

  it("expires Inspector return token on separate-window Ask, refusal, or interleaved ordinary full-screen visit", async () => {
    rig();
    let resolvePendingAsk!: (ok: boolean) => void;
    let askImpl: () => Promise<boolean> = async () => true;
    const ask = vi.fn(() => askImpl());
    const shell: JourneyShell = {
      LeafViewer: () => null,
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => true,
        linuxShortcuts: () => true,
        openInT3: vi.fn(async () => true),
        ask,
      },
    };
    render(<RiverView shell={shell} />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    await allProperties();

    // 1. Successful separate-window Ask from Inspector -> return token expires immediately.
    fireEvent.click(await screen.findByTestId("inspector-ask-about"));
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    fireEvent.click(within(panel()).getByRole("button", { name: "Close inspector" }));
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();

    // Later ordinary Companion visit and return to River MUST keep Inspector closed!
    act(() => primaryViewStore.setState({ view: COMPANION_VIEW }));
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await Promise.resolve();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();

    // 2. While a separate-window Ask is STILL PENDING (before settlement), an ordinary full-screen
    // Companion visit (no actionId) MUST NOT claim the return token or restore Inspector on return!
    askImpl = () =>
      new Promise<boolean>((resolve) => {
        resolvePendingAsk = resolve;
      });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    fireEvent.click(await screen.findByTestId("inspector-ask-about"));
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(2));
    fireEvent.click(within(panel()).getByRole("button", { name: "Close inspector" }));
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    act(() => primaryViewStore.setState({ view: COMPANION_VIEW }));
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await Promise.resolve();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    resolvePendingAsk(true);
    await Promise.resolve();

    // 3. Refused Ask from Inspector also expires return token before a later ordinary visit.
    askImpl = async () => false;
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    fireEvent.click(await screen.findByTestId("inspector-ask-about"));
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(3));
    fireEvent.click(within(panel()).getByRole("button", { name: "Close inspector" }));
    act(() => primaryViewStore.setState({ view: COMPANION_VIEW }));
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await Promise.resolve();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
  });
});

describe("Inspector Conversations about this section (story 3.4)", () => {
  beforeEach(() => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
  });
  it("loads lazily only on expansion, focuses heading from collapsed fact, hides in edit mode, and wires graphTick including watch loss", async () => {
    const t = rig({
      answer: (operation, input) => {
        if (operation === "link.resolve") {
          const link = (input as { link?: string }).link ?? "";
          const match = /^keeper:\/\/d\/([^/]+)\/node\/([^/]+)$/.exec(link);
          if (match !== null) {
            return {
              kind: "node",
              server: RIVER_DOMAIN.server,
              domain: match[1],
              node: match[2],
            };
          }
        }
        return undefined;
      },
    });
    const seenTicks: number[] = [];
    const seenFocusTokens: number[] = [];
    const aboutSection = vi.fn(async () => {
      return function MockAboutSection({
        target,
        graphTick,
        focusHeadingToken,
        onBeginActivation,
        onOpenSavedNode,
      }: AboutSectionProps) {
        if (graphTick !== undefined) seenTicks.push(graphTick);
        if (focusHeadingToken !== undefined) seenFocusTokens.push(focusHeadingToken);
        return (
          <section
            className="journey-water-subsec"
            data-testid="mock-about-section"
            data-target={`${target.server}|${target.domain}|${target.nodeId}`}
          >
            <h4 tabIndex={-1} data-testid="mock-about-heading">
              Conversations about this
            </h4>
            <button
              type="button"
              onClick={() => {
                const activation = onBeginActivation?.() ?? undefined;
                void onOpenSavedNode(
                  {
                    server: target.server,
                    domain: target.domain,
                    nodeId: RIVER_IDS.winterLight,
                  },
                  {
                    actionId: activation?.actionId,
                    activation,
                    keyboard: false,
                    isCurrent: () => true,
                  },
                );
              }}
            >
              Open saved chat
            </button>
          </section>
        );
      };
    });
    const openWindow = vi.fn(async () => {});
    const openedLeaves: string[] = [];
    const shell: JourneyShell = {
      openWindow,
      LeafViewer: ({ node }) => {
        openedLeaves.push(node.id);
        return <div data-testid="opened-leaf">{node.title}</div>;
      },
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => true,
        openInT3: vi.fn(async () => true),
        aboutSection,
      },
    };
    render(<RiverView shell={shell} />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());

    // Collapsed Inspector shows the fact with NO counter and ZERO calls to `aboutSection()`.
    const factBtn = screen.getByTestId("inspector-conversations-fact");
    expect(factBtn).toHaveTextContent("Conversations about this");
    expect(aboutSection).not.toHaveBeenCalled();

    // Pressing the collapsed fact expands Inspector and lazily loads `aboutSection()`.
    fireEvent.click(factBtn);
    const section = await screen.findByTestId("mock-about-section");
    expect(aboutSection).toHaveBeenCalledTimes(1);
    expect(section).toHaveAttribute(
      "data-target",
      `${RIVER_DOMAIN.server}|${RIVER_DOMAIN.domain}|${RIVER_IDS.harborWalk}`,
    );
    expect(seenFocusTokens[seenFocusTokens.length - 1]).toBe(1);

    // Section appears immediately BEFORE Incoming links.
    const incomingSection = within(panel())
      .getByRole("heading", { name: /Incoming links/ })
      .closest("section");
    expect(
      section.compareDocumentPosition(incomingSection as Node) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Watch tick advances `graphTick`.
    const tickBefore = seenTicks[seenTicks.length - 1] ?? 0;
    act(() => t.emit(["n-edge-only"]));
    await waitFor(() => expect(seenTicks[seenTicks.length - 1]).toBeGreaterThan(tickBefore));

    // Edit mode hides the section; Cancel restores it.
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    expect(screen.queryByTestId("mock-about-section")).toBeNull();
    fireEvent.click(within(panel()).getByRole("button", { name: "Cancel" }));
    await screen.findByTestId("mock-about-section");

    // Opening a verified saved node uses `openViewer(..., "inside")`, NEVER `openWindow`!
    fireEvent.click(screen.getByRole("button", { name: "Open saved chat" }));
    await waitFor(() => expect(openedLeaves).toContain(RIVER_IDS.winterLight));
    expect(openWindow).not.toHaveBeenCalled();
  });

  it("enforces press-time activation capture, fresh resolution, exact matching second place, live file binding, overlapping action settlement, and cancellation across async boundaries", async () => {
    const DRIVE_A: DomainVm = { server: "https://hq-a.example", domain: "alpha" };
    const DRIVE_B: DomainVm = { server: "https://hq-b.example", domain: "beta" };
    const savedNode: GraphRiverNodeVm = {
      id: "joined-saved",
      link: "keeper://d/beta/node/n-saved",
      kind: "Resource",
      title: "Saved conversation",
      priority: "normal",
      priority_number: null,
      importance: null,
      module: null,
      tag: null,
      date: null,
      stands_for: "file",
    };
    const wrongPlace: Place = { drive: DRIVE_A, id: "n-wrong" };
    const rightPlace: Place = { drive: DRIVE_B, id: "n-saved" };

    // Put the matching place SECOND in atlas.placesOf(...) to prove places[0] is NEVER chosen!
    const fakeAtlas = {
      drives: [DRIVE_A, DRIVE_B],
      placesOf: (id: string) => (id === savedNode.id ? [wrongPlace, rightPlace] : []),
    } as unknown as Atlas;

    let ticket = 10;
    const authority = 1;
    const inspectorOpen = true;
    let viewResponse: GraphViewNodeOutput = {
      ...viewNode({ target: TARGET, node: RIVER_IDS.winterLight }),
      ok: true,
      lifecycle: "active",
      node: { ...savedNode, id: "n-saved" },
      locator: {
        kind: "internal",
        management: "drive",
        locator: "files:beta/e-saved",
        entry_id: "e-saved",
        format: "markdown",
      },
    };
    const readLink = vi.fn(async (_link: string, _opts?: { fresh?: boolean; server?: string }) => ({
      drive: DRIVE_B,
      hit: { node: savedNode, incoming: 0, collection: null, path: [] },
      stone: null,
    }));
    const openViewer = vi.fn();
    const refuse = vi.fn();

    const makeHost = (): AskDispatchHost => ({
      mounted: { current: true },
      refuse: vi.fn(),
      live: {
        current: {
          client: {
            call: vi.fn(async (op: string) => {
              if (op === "graph.view_node") return viewResponse;
              throw new Error(`unexpected ${op}`);
            }),
          },
          atlas: fakeAtlas,
          frame: {
            focus: "f",
            stones: [],
            path: [],
            revision: "1",
          } as unknown as AskLiveContext["frame"],
          ticket: () => ticket,
          press: () => {
            ticket += 1;
            return ticket;
          },
          authorityGen: () => authority,
          readLink,
          openViewer,
          inspectorOpen,
          inspectedAt: { drive: DRIVE_B, id: "n-parent" },
          inspected: "n-parent",
          inspectorFull: true,
          inspector: { current: null },
          onPlace: null,
          standing: false,
          filed: false,
          openLeaf: null,
          rawFile: {
            modal: false,
            door: { current: null },
          } as unknown as AskLiveContext["rawFile"],
          covered: false,
          mapModal: false,
          room: null,
          hasRooms: false,
        } as unknown as AskLiveContext,
      },
    });

    // 1. Happy path with matching place SECOND in places: passes exact rightPlace and fresh: true!
    const host = makeHost();
    const ok = await openSavedAboutNode(
      { server: DRIVE_B.server, domain: DRIVE_B.domain, nodeId: "n-saved" },
      host,
      refuse,
      { originTicket: ticket, originAuthorityGen: authority, isCurrent: () => true },
    );
    expect(ok).toBe(true);
    expect(readLink).toHaveBeenCalledWith("keeper://d/beta/node/n-saved", {
      fresh: true,
      server: DRIVE_B.server,
      codeOnlyLog: true,
    });
    expect(openViewer).toHaveBeenCalledWith(
      savedNode,
      [],
      "inside",
      null,
      expect.objectContaining({ place: rightPlace, guard: expect.any(Function) }),
    );
    // Deferred dirty-file leave callback guard returns false once visit or authority shifts!
    const guard = openViewer.mock.calls[0]?.[4]?.guard as () => boolean;
    expect(guard()).toBe(true);
    ticket += 1;
    expect(guard()).toBe(false);

    // 1b. Real useLinks fresh read NEVER returns a cached prior positive hit when refresh fails/goes gone!
    const { renderHook } = await import("@testing-library/react");
    const { useLinks } = await import("./places/links");
    let linkCalls = 0;
    const linkClient = {
      call: vi.fn(async (op: string) => {
        if (op === "link.resolve") {
          linkCalls += 1;
          if (linkCalls === 1) {
            return {
              kind: "node",
              server: DRIVE_B.server,
              domain: DRIVE_B.domain,
              node: "n-saved",
            };
          }
          throw { code: "NOT_FOUND", reason: "not_found", message: "gone", retryable: false };
        }
        if (op === "graph.river") {
          return {
            selected: { ...savedNode, id: "n-saved" },
            path: [{ ...savedNode, id: "n-saved" }],
            stones: [],
          };
        }
        throw new Error(`unexpected ${op}`);
      }),
    };
    const linksAtlas = {
      drives: [DRIVE_A, DRIVE_B],
      missing: [],
      pathOf: () => [],
      idOf: (_drive: DomainVm, id: string) => id,
    } as unknown as Atlas;
    const savedLink = "keeper://d/beta/node/n-saved";
    const { result: linksHook, unmount: unmountLinks } = renderHook(() =>
      useLinks(linkClient as never, linksAtlas, [savedLink], { seq: 0, event: null, recent: [] }),
    );
    await waitFor(() => expect(typeof linksHook.current.get(savedLink)).toBe("object"));
    // Non-fresh read returns cached hit; fresh read bypasses cache and observes gone!
    expect(typeof (await linksHook.current.read(savedLink))).toBe("object");
    expect(await linksHook.current.read(savedLink, { fresh: true, server: DRIVE_B.server })).toBe(
      "gone",
    );
    unmountLinks();

    // 2. Replace saved node with a graph-only Resource (no live file binding) -> refused inline, ZERO openViewer!
    openViewer.mockClear();
    refuse.mockClear();
    viewResponse = {
      ...viewResponse,
      node: { ...savedNode, id: "n-saved", stands_for: "graph" },
      locator: null,
    };
    const graphOnlyOk = await openSavedAboutNode(
      { server: DRIVE_B.server, domain: DRIVE_B.domain, nodeId: "n-saved" },
      host,
      refuse,
      { originTicket: ticket, originAuthorityGen: authority, isCurrent: () => true },
    );
    expect(graphOnlyOk).toBe(false);
    expect(openViewer).not.toHaveBeenCalled();
    expect(refuse).toHaveBeenCalledWith("This saved conversation could not be verified.");

    // 3. Pause link read and cancel / revoke / switch visit before resolution -> ZERO openViewer!
    openViewer.mockClear();
    refuse.mockClear();
    viewResponse = {
      ...viewResponse,
      node: { ...savedNode, id: "n-saved", stands_for: "file" },
      locator: {
        kind: "internal",
        management: "drive",
        locator: "files:beta/e-saved",
        entry_id: "e-saved",
        format: "markdown",
      },
    };
    let resolveLink!: (value: Awaited<ReturnType<typeof readLink>>) => void;
    readLink.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveLink = resolve;
        }),
    );
    let current = true;
    const staleOpen = openSavedAboutNode(
      { server: DRIVE_B.server, domain: DRIVE_B.domain, nodeId: "n-saved" },
      host,
      refuse,
      { originTicket: ticket, originAuthorityGen: authority, isCurrent: () => current },
    );
    current = false;
    resolveLink({
      drive: DRIVE_B,
      hit: { node: savedNode, incoming: 0, collection: null, path: [] },
      stone: null,
    });
    expect(await staleOpen).toBe(false);
    expect(openViewer).not.toHaveBeenCalled();
    expect(refuse).not.toHaveBeenCalled();

    // 4. Blur during keyboard live-open key-release wait cancels prepareAboutLiveOpen.
    const releaseKeysRef: { current: (() => void) | null } = { current: null };
    const hostLive = makeHost();
    hostLive.live.current.shell = {
      LeafViewer: () => null,
      conversation: {
        localEnvironment: () => "env-1",
        canChat: () => true,
        openInT3: vi.fn(async () => true),
        afterKeysReleased: (run) => {
          releaseKeysRef.current = run;
          return () => {
            if (releaseKeysRef.current === run) releaseKeysRef.current = null;
          };
        },
      },
    };
    const livePending = prepareAboutLiveOpen(
      { server: DRIVE_B.server, domain: DRIVE_B.domain, nodeId: "n-parent" },
      hostLive,
      {
        keyboard: true,
        originTicket: ticket,
        originAuthorityGen: authority,
        isCurrent: () => true,
      },
    );
    window.dispatchEvent(new Event("blur"));
    releaseKeysRef.current?.();
    expect(await livePending).toBe(false);

    // 4b. Overlapping live-row settlement: an older actionId failing NEVER clears a newer actionId's approval!
    const doorMock = {
      ask: (go: () => void) => go(),
      leave: () => {},
      closeApproved: () => {},
      editVersion: () => 5,
      penDown: () => false,
      asking: () => false,
      back: () => {},
      owns: () => false,
      holds: () => false,
    };
    const hostOverlap = makeHost();
    hostOverlap.live.current.filed = true;
    hostOverlap.live.current.openLeaf = {
      node: savedNode,
      place: rightPlace,
      path: [],
      row: null,
      returnTo: null,
      over: null,
      step: false,
    };
    hostOverlap.live.current.rawFile = {
      modal: false,
      door: { current: doorMock },
    } as unknown as AskLiveContext["rawFile"];
    expect(
      await prepareAboutLiveOpen(
        { server: DRIVE_B.server, domain: DRIVE_B.domain, nodeId: "n-parent" },
        hostOverlap,
        {
          actionId: 101,
          originTicket: ticket,
          originAuthorityGen: authority,
          isCurrent: () => true,
        },
      ),
    ).toBe(true);
    expect(
      await prepareAboutLiveOpen(
        { server: DRIVE_B.server, domain: DRIVE_B.domain, nodeId: "n-parent" },
        hostOverlap,
        {
          actionId: 102,
          originTicket: ticket,
          originAuthorityGen: authority,
          isCurrent: () => true,
        },
      ),
    ).toBe(true);
    // Settling older actionId 101 as failed MUST NOT clear newer actionId 102's staged approval!
    settleAboutOpen(101, false);
    expect(peekFileApproval(ticket, 102)).not.toBeNull();
    expect(peekFileApproval(ticket, undefined)).toBeNull();
    settleAboutOpen(102, false);
    expect(peekFileApproval(ticket, 102)).toBeNull();

    // 5. Capture visit/authority AT ACTIVATION via onBeginActivation and reject if visit shifts before handoff,
    // AND pause ASK_HANDOFF.load() inside WaterInspector and close Inspector before it resolves -> ZERO navigation!
    rig();
    const beginRef: { current: AboutSectionProps["onBeginActivation"] } = { current: undefined };
    const triggerSavedRef: {
      current:
        | ((t: { server: string; domain: string; nodeId: string }, c?: AboutOpenContext) => unknown)
        | null;
    } = { current: null };
    const aboutSection = vi.fn(async () => {
      return function PauseTestSection({ onBeginActivation, onOpenSavedNode }: AboutSectionProps) {
        beginRef.current = onBeginActivation;
        triggerSavedRef.current = onOpenSavedNode;
        return <section data-testid="pause-about-section" />;
      };
    });
    const openedLeaves2: string[] = [];
    const shell2: JourneyShell = {
      LeafViewer: ({ node }) => {
        openedLeaves2.push(node.id);
        return <div data-testid="opened-leaf-2">{node.title}</div>;
      },
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => true,
        openInT3: vi.fn(async () => true),
        aboutSection,
      },
    };
    const view = render(<RiverView shell={shell2} />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    fireEvent.click(screen.getByTestId("inspector-conversations-fact"));
    await screen.findByTestId("pause-about-section");

    // Capture activation snapshot BEFORE a visit shift; passing stale activation token rejects immediately!
    const capturedActivation = beginRef.current?.();
    expect(capturedActivation).not.toBeNull();
    expect(capturedActivation?.actionId).toBeGreaterThan(0);
    // Simulate a visit shift (click another row, then back to Harbor walk so Inspector target matches again
    // while visitTicket has advanced!).
    fireEvent.click(rowOf(RIVER_IDS.winterLight));
    await waitFor(() => expect(within(panel()).getByText("Winter light")).toBeInTheDocument());
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    const staleByActivation = await triggerSavedRef.current?.(
      { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain, nodeId: RIVER_IDS.winterLight },
      {
        actionId: capturedActivation?.actionId,
        activation: capturedActivation ?? undefined,
        keyboard: false,
        isCurrent: () => true,
      },
    );
    expect(staleByActivation).toBe(false);
    expect(openedLeaves2).toEqual([]);

    // Missing activation (e.g. onBeginActivation returned null) MUST refuse cleanly without taking a later ticket!
    const loadRefuseSpy = vi.spyOn(ASK_HANDOFF, "load");
    const missingActivation = await triggerSavedRef.current?.(
      { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain, nodeId: RIVER_IDS.winterLight },
      { keyboard: false, isCurrent: () => true },
    );
    expect(missingActivation).toBe(false);
    expect(openedLeaves2).toEqual([]);
    expect(loadRefuseSpy).not.toHaveBeenCalled();
    loadRefuseSpy.mockRestore();

    const realHandoff = ASK_HANDOFF.get();
    let resolveHandoff!: () => void;
    const getSpy = vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null);
    const loadSpy = vi.spyOn(ASK_HANDOFF, "load").mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveHandoff = () => {
            getSpy.mockReturnValue(realHandoff);
            resolve();
          };
        }),
    );
    try {
      const freshActivation = beginRef.current?.();
      const pendingSaved = triggerSavedRef.current?.(
        { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain, nodeId: RIVER_IDS.winterLight },
        {
          actionId: freshActivation?.actionId,
          activation: freshActivation ?? undefined,
          keyboard: false,
          isCurrent: () => true,
        },
      );
      expect(loadSpy).toHaveBeenCalledTimes(1);
      // Close Inspector while ASK_HANDOFF is still loading!
      fireEvent.click(within(panel()).getByRole("button", { name: "Close inspector" }));
      resolveHandoff();
      expect(await pendingSaved).toBe(false);
      expect(openedLeaves2).toEqual([]);
    } finally {
      getSpy.mockRestore();
      loadSpy.mockRestore();
      view.unmount();
    }
  });

  it("logs fixed allowlisted codes only when aboutSection or ASK_HANDOFF dynamic imports fail with path canaries", async () => {
    rig();
    const reported: unknown[] = [];
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    mockIPC((command, payload) => {
      if (command === "frontend_error_report") {
        reported.push(payload);
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });

    const sectionErr = new Error(
      "Failed to fetch dynamically imported module: https://localhost/CANARY_SECTION_PATH/node-conversations.tsx",
    );
    sectionErr.stack = "Error: CANARY_SECTION_STACK at /Users/secret/node-conversations.tsx:9";
    const failingAboutSection = vi.fn(async () => {
      throw sectionErr;
    });

    const triggerSavedRef: {
      current:
        | ((t: { server: string; domain: string; nodeId: string }, c?: AboutOpenContext) => unknown)
        | null;
    } = { current: null };
    const triggerBeforeRef: {
      current: ((c?: AboutOpenContext) => Promise<boolean>) | null;
    } = { current: null };
    const shell: JourneyShell = {
      LeafViewer: () => null,
      conversation: {
        localEnvironment: () => "env-local",
        canChat: () => true,
        openInT3: vi.fn(async () => true),
        aboutSection: failingAboutSection,
      },
    };
    const view1 = render(<RiverView shell={shell} />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    fireEvent.click(screen.getByTestId("inspector-conversations-fact"));
    expect(await screen.findByText("Some conversations could not be checked.")).toBeInTheDocument();
    view1.unmount();
    rig();

    // Now test ASK_HANDOFF.load() rejection in both openSavedAbout and beforeAboutLiveOpen.
    const handoffErr = new Error("CANARY_HANDOFF_PATH /private/ask-handoff.tsx failed");
    handoffErr.stack = "Error: CANARY_HANDOFF_STACK at /private/ask-handoff.tsx:3";
    const probeBeginRef: { current: AboutSectionProps["onBeginActivation"] } = {
      current: undefined,
    };
    const workingAboutSection = vi.fn(async () => {
      return function ProbeSection({
        onBeginActivation,
        onOpenSavedNode,
        onBeforeOpen,
      }: AboutSectionProps) {
        probeBeginRef.current = onBeginActivation;
        triggerSavedRef.current = onOpenSavedNode;
        triggerBeforeRef.current = onBeforeOpen ?? null;
        return <section data-testid="probe-about-section" />;
      };
    });
    const view2 = render(
      <RiverView
        shell={{
          LeafViewer: () => null,
          conversation: {
            localEnvironment: () => "env-local",
            canChat: () => true,
            openInT3: vi.fn(async () => true),
            aboutSection: workingAboutSection,
          },
        }}
      />,
    );
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    fireEvent.click(screen.getByTestId("inspector-conversations-fact"));
    await screen.findByTestId("probe-about-section");

    const getSpy = vi.spyOn(ASK_HANDOFF, "get").mockReturnValue(null);
    const loadSpy = vi.spyOn(ASK_HANDOFF, "load").mockRejectedValue(handoffErr);
    try {
      // Missing activation on either saved or live open refuses before touching ASK_HANDOFF.load().
      expect(
        await triggerSavedRef.current?.(
          {
            server: RIVER_DOMAIN.server,
            domain: RIVER_DOMAIN.domain,
            nodeId: RIVER_IDS.winterLight,
          },
          { isCurrent: () => true },
        ),
      ).toBe(false);
      expect(await triggerBeforeRef.current?.({ isCurrent: () => true })).toBe(false);
      expect(loadSpy).not.toHaveBeenCalled();

      const actSaved = probeBeginRef.current?.() ?? undefined;
      expect(actSaved).toBeDefined();
      expect(
        await triggerSavedRef.current?.(
          {
            server: RIVER_DOMAIN.server,
            domain: RIVER_DOMAIN.domain,
            nodeId: RIVER_IDS.winterLight,
          },
          { actionId: actSaved?.actionId, activation: actSaved, isCurrent: () => true },
        ),
      ).toBe(false);
      const actLive = probeBeginRef.current?.() ?? undefined;
      expect(actLive).toBeDefined();
      expect(
        await triggerBeforeRef.current?.({
          actionId: actLive?.actionId,
          activation: actLive,
          isCurrent: () => true,
        }),
      ).toBe(false);
      expect(loadSpy).toHaveBeenCalledTimes(2);

      const serialized = JSON.stringify({
        body: document.body.textContent,
        reported,
        consoleErr: errorSpy.mock.calls,
        consoleWarn: warnSpy.mock.calls,
      });
      expect(serialized).not.toContain("CANARY_SECTION_");
      expect(serialized).not.toContain("CANARY_HANDOFF_");
      expect(serialized).not.toContain("/Users/secret");
      expect(serialized).not.toContain("/private/ask-handoff");
    } finally {
      getSpy.mockRestore();
      loadSpy.mockRestore();
      errorSpy.mockRestore();
      warnSpy.mockRestore();
      clearMocks();
      view2.unmount();
    }
  });

  it("omits Conversations about this in detached/mobile shells without aboutSection", async () => {
    rig();
    const shell: JourneyShell = {
      LeafViewer: () => null,
      conversation: undefined,
    };
    render(<RiverView shell={shell} />);
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    expect(screen.queryByTestId("inspector-conversations-fact")).toBeNull();
    await allProperties();
    expect(screen.queryByTestId("node-conversations")).toBeNull();
    expect(screen.queryByTestId("node-conversations-loading")).toBeNull();
  });
});
