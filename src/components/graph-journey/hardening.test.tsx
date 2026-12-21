/**
 * The River view's panels under the independent review of journey E02 S3, through the real
 * `createCoreClient` over the fixture transport: a proposing door's real answers, reads and saves
 * tied to their node and generation, a multi-tag save that fails partway, the inspector's locks and
 * `editable`, focus after fold / unfold / Edit / Save / Cancel, `graph.find` races and limits, a
 * drive change, the search chord, the debounce, row-edge anchoring and deselect.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  GraphEditInput,
  GraphFindInput,
  GraphFindOutput,
  GraphRiverInput,
  GraphViewNodeOutput,
  ViewNode,
} from "@/lib/core/gen/operations";
import type { DesktopVm } from "@/lib/ipc/client";
import { platformStore } from "@/lib/stores/platform";
import {
  editNode,
  findNodes,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverFrame,
  viewNode,
} from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import RiverView from "./river-view";

const TARGET = { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain };

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

/** A promise and the function that settles it. */
function gate(): { promise: Promise<void>; open(): void } {
  let open = () => {};
  const promise = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { promise, open };
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const button = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-stone-button="${id}"]`);
  if (el === null) throw new Error(`no stone button ${id}`);
  return el;
};
const rowOf = (id: string) => {
  const el = document.querySelector<HTMLElement>(`[data-row="${id}"]`);
  if (el === null) throw new Error(`no row ${id}`);
  return el;
};
const panel = () => screen.getByRole("complementary", { name: "Inspector" });
const searchPanel = () => screen.getByRole("complementary", { name: "Search & filters" });
const field = (name: string) => {
  const el = panel().querySelector<HTMLElement>(`[data-field="${name}"]`);
  if (el === null) throw new Error(`no field ${name}`);
  return el;
};
const called = <T,>(t: RiverTransport, operation: string) =>
  t.calls.filter((c) => c.operation === operation).map((c) => c.input as T);
const edits = (t: RiverTransport) => called<GraphEditInput>(t, "graph.edit").map((c) => c.edit);
const finds = (t: RiverTransport) => called<GraphFindInput>(t, "graph.find");
const rivers = (t: RiverTransport) => called<GraphRiverInput>(t, "graph.river");
const last = <T,>(list: readonly T[]): T | undefined => list[list.length - 1];
const searchField = () => screen.getByRole("searchbox", { name: "Search tgdrive" });

async function opened() {
  render(<RiverView />);
  await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
}

async function chart() {
  fireEvent.click(screen.getByRole("button", { name: "River chart" }));
  await screen.findByRole("button", { name: "Unfold search & filters" });
}

async function travel(id: string) {
  fireEvent.click(button(id));
  await waitFor(() => expect(stoneOf(id)?.dataset.place).toBe("river"));
}

async function at2026() {
  await opened();
  await travel(RIVER_IDS.notes);
  await travel(RIVER_IDS.journal);
  await travel(RIVER_IDS.y2026);
  await screen.findByRole("list", { name: "2026 entries" });
}

async function inspectHarborWalk() {
  await at2026();
  fireEvent.click(rowOf(RIVER_IDS.harborWalk));
  fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "i" });
  await waitFor(() => expect(within(panel()).getByText("Draft")).toBeInTheDocument());
}

function editStatus(value: string) {
  fireEvent.change(within(panel()).getByRole("textbox", { name: "Status" }), {
    target: { value },
  });
}

function save() {
  fireEvent.click(within(panel()).getByRole("button", { name: "Save" }));
}

afterEach(() => {
  resetCoreClientForTest();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("a proposing door's answers (finding 1)", () => {
  for (const [proposal, sentence] of [
    ["rejected", "keeper rejected this proposal: invalid_change."],
    ["conflict", "This proposal conflicts with a newer change to this node."],
    ["unread", "keeper could not read the server's answer."],
    ["unsent", "keeper could not send this proposal: graph_unavailable."],
    ["refused", "keeper could not send this proposal: change_limit."],
    ["fenced", "keeper could not send this proposal: this drive is fenced on this device."],
  ] as const) {
    it(`keeps the draft and says why when the proposal is ${proposal}`, async () => {
      const t = rig({ door: "web", proposal });
      await inspectHarborWalk();
      fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
      editStatus("Reviewed");
      save();
      await waitFor(() =>
        expect(within(field("status")).getByRole("alert")).toHaveTextContent(sentence),
      );
      expect(edits(t)).toHaveLength(1);
      expect(within(panel()).getByRole("textbox", { name: "Status" })).toHaveValue("Reviewed");
      expect(within(panel()).queryByText("Proposed — decide it in keeper")).toBeNull();
      expect(within(panel()).queryByText("Saved on this device · syncing")).toBeNull();
    });
  }

  it("says Proposed for an outcome the server holds (accepted)", async () => {
    rig({ door: "web", proposal: "accepted" });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    save();
    await waitFor(() =>
      expect(within(panel()).getByText("Proposed — decide it in keeper")).toBeInTheDocument(),
    );
    expect(within(field("status")).getByText("Draft")).toBeInTheDocument();
  });

  it("never says Saved for the person's door answering kept: false", async () => {
    rig({
      answer: (operation) =>
        operation === "graph.edit"
          ? { ok: true, kept: false, sentence: "This edit waits behind one being sent." }
          : undefined,
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    save();
    await waitFor(() =>
      expect(within(field("status")).getByRole("alert")).toHaveTextContent(
        "This edit waits behind one being sent.",
      ),
    );
    expect(within(panel()).queryByText("Saved on this device · syncing")).toBeNull();
    expect(within(panel()).getByRole("button", { name: "Save" })).toBeInTheDocument();
  });
});

describe("reads and saves tied to their node (findings 2, 11, 13)", () => {
  /** A transport whose `graph.edit` waits for `held`. */
  function gatedEdits(held: Promise<void>) {
    return rig({
      answer: (operation, input) =>
        operation === "graph.edit" ? held.then(() => editNode(input as GraphEditInput)) : undefined,
    });
  }

  it("lands on the new node when the node changes mid-save", async () => {
    const held = gate();
    const t = gatedEdits(held.promise);
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    save();
    await waitFor(() => expect(edits(t)).toHaveLength(1));
    // While saving, the fields cannot change.
    expect(within(panel()).getByRole("textbox", { name: "Status" })).toBeDisabled();
    fireEvent.click(rowOf(RIVER_IDS.winterLight));
    await waitFor(() => expect(within(panel()).getByText("Winter light")).toBeInTheDocument());
    const reads = called<ViewNode>(t, "graph.view_node").length;
    await act(async () => held.open());
    await act(async () => {});
    expect(within(panel()).queryByText("Reading this node…")).toBeNull();
    expect(within(panel()).getByText("Winter light")).toBeInTheDocument();
    // No read of the old node after the save landed.
    expect(called<ViewNode>(t, "graph.view_node").slice(reads)).toEqual([]);
  });

  it("keeps the fresh panel when it is folded and unfolded mid-save (Chart)", async () => {
    const held = gate();
    const t = gatedEdits(held.promise);
    await inspectHarborWalk();
    await chart();
    fireEvent.click(screen.getByRole("button", { name: "Detail" }));
    await waitFor(() =>
      expect(document.querySelector(`[data-row="${RIVER_IDS.harborWalk}"]`)).not.toBeNull(),
    );
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Draft")).toBeInTheDocument());
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    save();
    await waitFor(() => expect(edits(t)).toHaveLength(1));
    fireEvent.click(within(panel()).getByRole("button", { name: "Fold inspector" }));
    fireEvent.click(screen.getByRole("button", { name: "Unfold inspector" }));
    await waitFor(() => expect(within(panel()).getByText("Draft")).toBeInTheDocument());
    const reads = called<ViewNode>(t, "graph.view_node").length;
    await act(async () => held.open());
    await act(async () => {});
    // The old save neither re-reads nor writes its state over the fresh panel.
    expect(called<ViewNode>(t, "graph.view_node")).toHaveLength(reads);
    expect(within(panel()).getByRole("button", { name: "Edit" })).toBeInTheDocument();
    expect(within(field("status")).queryByText("Reviewed")).toBeNull();
  });

  it("drops a saved tag for ticks landing together, the touching one first", async () => {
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
    save();
    await waitFor(() => expect(within(field("tags")).getByText("#field")).toBeInTheDocument());
    act(() => {
      t.emit([RIVER_IDS.harborWalk]);
      t.emit(["n-elsewhere"]);
    });
    await waitFor(() => expect(within(field("tags")).queryByText("#field")).toBeNull());
  });

  it("drops a saved tag when a touching tick's read is overtaken by an untouching one", async () => {
    let held: { promise: Promise<void>; open(): void } | null = null;
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        const read = () => {
          const model = viewNode(input as ViewNode);
          return { ...model, tags: model.tags.filter((tag) => tag !== "field") };
        };
        return held === null ? read() : held.promise.then(read);
      },
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    const tag = within(panel()).getByRole("textbox", { name: "Add tag" });
    fireEvent.change(tag, { target: { value: "field" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    save();
    await waitFor(() => expect(within(field("tags")).getByText("#field")).toBeInTheDocument());
    const reads = called<ViewNode>(t, "graph.view_node").length;
    const gateNow = gate();
    held = gateNow;
    // Two reads in flight, in two renders: the touching one, then one that is not.
    act(() => t.emit([RIVER_IDS.harborWalk]));
    await waitFor(() => expect(called<ViewNode>(t, "graph.view_node")).toHaveLength(reads + 1));
    act(() => t.emit(["n-elsewhere"]));
    await waitFor(() => expect(called<ViewNode>(t, "graph.view_node")).toHaveLength(reads + 2));
    await act(async () => gateNow.open());
    await waitFor(() => expect(within(field("tags")).queryByText("#field")).toBeNull());
  });
});

describe("a multi-tag save that fails partway (finding 6)", () => {
  it("never sends a kept tag again on retry", async () => {
    let refuse = true;
    const t = rig({
      answer: (operation, input) => {
        const edit = (input as GraphEditInput | undefined)?.edit;
        if (operation === "graph.edit" && edit?.kind === "add_tag" && edit.tag === "b" && refuse) {
          return { ok: false, kept: false, sentence: "Not now." };
        }
        return undefined;
      },
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    const tag = within(panel()).getByRole("textbox", { name: "Add tag" });
    for (const name of ["a", "b"]) {
      fireEvent.change(tag, { target: { value: name } });
      fireEvent.keyDown(tag, { key: "Enter" });
    }
    save();
    await waitFor(() =>
      expect(within(field("tags")).getByRole("alert")).toHaveTextContent("Not now."),
    );
    expect(edits(t).map((e) => (e.kind === "add_tag" ? e.tag : e.kind))).toEqual(["a", "b"]);
    refuse = false;
    save();
    await waitFor(() => expect(edits(t)).toHaveLength(3));
    expect(edits(t)[2]).toEqual({ kind: "add_tag", node_id: RIVER_IDS.harborWalk, tag: "b" });
  });
});

describe("locks, editable and whitespace (finding 9, 14)", () => {
  /** Harbor walk's model with `patch` applied. */
  function patched(patch: (model: GraphViewNodeOutput) => GraphViewNodeOutput) {
    return rig({
      answer: (operation, input) =>
        operation === "graph.view_node" ? patch(viewNode(input as ViewNode)) : undefined,
    });
  }

  it("keeps a property named constructor the node's own", async () => {
    patched((model) => ({
      ...model,
      properties: [
        ...model.properties,
        {
          key: "constructor",
          value: "rope",
          display: "rope",
          kind: "text",
          lock: "none",
          reason: null,
          editable: true,
          pending: null,
        },
      ],
    }));
    await inspectHarborWalk();
    expect(within(field("property:constructor")).getByText("rope")).toBeInTheDocument();
    expect(field("property:constructor").textContent).not.toContain("native code");
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    expect(within(panel()).getByRole("textbox", { name: "constructor" })).toHaveValue("rope");
  });

  it("locks Status the model locks, and a structured property, with their reasons", async () => {
    patched((model) => ({
      ...model,
      properties: [
        ...model.properties.map((p) =>
          p.key === "okf:status"
            ? { ...p, editable: false, reason: "Set by the profile tool." }
            : p,
        ),
        {
          key: "okf:route",
          value: { legs: 2 },
          display: '{"legs":2}',
          kind: "structured",
          lock: "none",
          reason: "A structured value: it can be removed here, not edited.",
          editable: false,
          pending: null,
        },
      ],
    }));
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    expect(within(panel()).queryByRole("textbox", { name: "Status" })).toBeNull();
    expect(
      within(field("status")).getByRole("img", { name: "Locked" }),
    ).toHaveAccessibleDescription("Set by the profile tool.");
    expect(within(field("property:okf:route")).queryByRole("textbox")).toBeNull();
    expect(
      within(field("property:okf:route")).getByRole("img", { name: "Locked" }),
    ).toHaveAccessibleDescription("A structured value: it can be removed here, not edited.");
  });

  it("offers no Edit on a node the person may not edit, and locks Status with its reason", async () => {
    patched((model) => ({
      ...model,
      editable: false,
      read_only_reason: "This node was merged into another.",
      properties: model.properties.map((p) => ({ ...p, editable: false })),
    }));
    await inspectHarborWalk();
    expect(within(panel()).queryByRole("button", { name: "Edit" })).toBeNull();
    expect(
      within(field("status")).getByRole("img", { name: "Locked" }),
    ).toHaveAccessibleDescription("This node was merged into another.");
  });

  it("sends nothing for whitespace around an unchanged value or alone", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("  Draft  ");
    fireEvent.change(within(panel()).getByRole("textbox", { name: "okf:weather" }), {
      target: { value: "Fog " },
    });
    save();
    await waitFor(() => expect(within(panel()).queryByRole("button", { name: "Save" })).toBeNull());
    expect(edits(t)).toEqual([]);
  });

  it("trims what it writes", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(panel()).getByRole("textbox", { name: "okf:weather" }), {
      target: { value: "  Rain " },
    });
    save();
    await waitFor(() => expect(edits(t)).toHaveLength(1));
    expect(edits(t)[0]).toMatchObject({
      key: "okf:weather",
      value: { kind: "text", value: "Rain" },
    });
  });
});

describe("focus after fold, unfold, Edit, Save and Cancel (finding 8)", () => {
  it("moves between a rail and its panel's fold button, and I closes from inside", async () => {
    rig();
    await opened();
    const trigger = screen.getByRole("button", { name: "Unfold inspector" });
    trigger.focus();
    fireEvent.click(trigger);
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByTestId("journey-inspector-toggle")),
    );
    fireEvent.click(screen.getByTestId("journey-inspector-toggle"));
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Unfold inspector" })),
    );
    // I from the trigger expands it, I from inside collapses it: focus never falls to the page.
    fireEvent.keyDown(document.activeElement as Element, { key: "i" });
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByTestId("journey-inspector-toggle")),
    );
    fireEvent.keyDown(document.activeElement as Element, { key: "i" });
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Unfold inspector" })),
    );

    await chart();
    const leftRail = screen.getByRole("button", { name: "Unfold inspector" });
    leftRail.focus();
    fireEvent.click(leftRail);
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Fold inspector" })),
    );
    fireEvent.click(screen.getByRole("button", { name: "Fold inspector" }));
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Unfold inspector" })),
    );

    const rightRail = screen.getByRole("button", { name: "Unfold search & filters" });
    rightRail.focus();
    fireEvent.click(rightRail);
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole("button", { name: "Fold search and filters" }),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Fold search and filters" }));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole("button", { name: "Unfold search & filters" }),
      ),
    );
  });

  it("moves Edit → Save, Cancel → Edit and Save → Edit", async () => {
    // Entries answering late renders the view between a press and its effect.
    rig({
      answer: (operation, input) =>
        operation === "graph.find"
          ? new Promise((resolve) => {
              setTimeout(() => resolve(findNodes(input as GraphFindInput)), 60);
            })
          : undefined,
    });
    await inspectHarborWalk();
    const edit = within(panel()).getByRole("button", { name: "Edit" });
    edit.focus();
    fireEvent.click(edit);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(panel()).getByRole("button", { name: "Save" })),
    );
    fireEvent.click(within(panel()).getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(document.activeElement).toBe(within(panel()).getByRole("button", { name: "Edit" })),
    );
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    save();
    await waitFor(() =>
      expect(document.activeElement).toBe(within(panel()).getByRole("button", { name: "Edit" })),
    );
    // Keys still reach the view: Escape collapses the bottom inspector back to summary.
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.getByRole("complementary", { name: "Inspector" })).toHaveAttribute(
      "data-expanded",
      "false",
    );
  });
});

describe("graph.find races (finding 4)", () => {
  it("keeps the later search when an earlier one answers last", async () => {
    const slow = gate();
    const t = rig({
      answer: (operation, input) => {
        const find = input as GraphFindInput;
        if (operation !== "graph.find") return undefined;
        return find.text === "harbor" ? slow.promise.then(() => findNodes(find)) : findNodes(find);
      },
    });
    await opened();
    await chart();
    fireEvent.change(searchField(), { target: { value: "harbor" } });
    await waitFor(() => expect(finds(t).filter((f) => f.text)).toHaveLength(1));
    fireEvent.change(searchField(), { target: { value: "winter" } });
    await waitFor(() => expect(finds(t).filter((f) => f.text)).toHaveLength(2));
    const list = await within(searchPanel()).findByRole("list", { name: "Results" });
    await waitFor(() => expect(within(list).getAllByRole("listitem")).toHaveLength(2));
    await act(async () => slow.open());
    await act(async () => {});
    expect(within(searchPanel()).getAllByRole("listitem")).toHaveLength(2);
    expect(within(searchPanel()).queryByText(/Harbor walk/)).toBeNull();
  });

  it("drops a next page still in flight when a tick re-reads the first, and asks one at a time", async () => {
    // Every next page waits for its own gate, in the order asked.
    const held: { promise: Promise<void>; open(): void }[] = [];
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.find") return undefined;
        const find = input as GraphFindInput;
        const page = findNodes({ ...find, limit: 30 });
        if (find.after == null) return page;
        const next = gate();
        held.push(next);
        return next.promise.then(() => page);
      },
    });
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2023);
    const list = await screen.findByRole("list", { name: "2023 entries" });
    await waitFor(() => expect(within(list).getAllByRole("listitem").length).toBeGreaterThan(0));
    const scroller = list.parentElement as HTMLElement;
    const pitch = Number.parseFloat(within(list).getAllByRole("listitem")[0].style.height);
    scroller.scrollTop = 25 * pitch;
    fireEvent.scroll(scroller);
    await waitFor(() => expect(finds(t).filter((f) => f.after === "30")).toHaveLength(1));
    // More scrolling while that page is in flight asks nothing more.
    scroller.scrollTop = 28 * pitch;
    fireEvent.scroll(scroller);
    await act(async () => {});
    expect(finds(t).filter((f) => f.after != null)).toHaveLength(1);
    // A tick re-reads the first page: the lock is free, so the fresh page (still at the list's
    // end) asks its own next page.
    const firsts = finds(t).filter((f) => f.after == null).length;
    act(() => t.emit([]));
    await waitFor(() => expect(finds(t).filter((f) => f.after == null)).toHaveLength(firsts + 1));
    await waitFor(() => expect(finds(t).filter((f) => f.after === "30")).toHaveLength(2));
    // The stale next page lands first and is dropped: nothing past the first page yet.
    await act(async () => held[0].open());
    await act(async () => {});
    expect(within(list).queryByText("Entry 31")).toBeNull();
    // The fresh one lands once, never twice.
    await act(async () => held[1].open());
    await waitFor(() => expect(within(list).getAllByText("Entry 31")).toHaveLength(1));
  });
});

describe("graph.find's limits (finding 5)", () => {
  async function searching() {
    const t = rig();
    await opened();
    await chart();
    fireEvent.change(searchField(), { target: { value: "harbor" } });
    await within(searchPanel()).findByRole("group", { name: "Filters" });
    return t;
  }
  const add = (label: string, value: string) => {
    const input = within(searchPanel()).getByRole("textbox", { name: label });
    fireEvent.change(input, { target: { value } });
    fireEvent.keyDown(input, { key: "Enter" });
  };

  it("caps the words at 200 characters", async () => {
    await searching();
    expect(searchField()).toHaveAttribute("maxLength", "200");
  });

  it("normalises tags, refuses a non-tag and a seventeenth, and says why", async () => {
    const t = await searching();
    add("Filter by tag", "#Harbor Walk");
    await waitFor(() => expect(last(finds(t))?.tags).toEqual(["harbor-walk"]));
    add("Filter by tag", "HARBOR walk");
    add("Filter by tag", "#---");
    expect(within(searchPanel()).getByText("“#---” is not a tag.")).toBeInTheDocument();
    for (let i = 1; i < 16; i += 1) add("Filter by tag", `t${i}`);
    await waitFor(() => expect(last(finds(t))?.tags).toHaveLength(16));
    add("Filter by tag", "one-more");
    expect(within(searchPanel()).getByText("At most 16 tags.")).toBeInTheDocument();
    expect(finds(t).every((f) => (f.tags?.length ?? 0) <= 16)).toBe(true);
  });

  it("refuses a property filter with no key, a bad key or no =, and says why", async () => {
    const t = await searching();
    add("Filter by property", "=val");
    expect(
      within(searchPanel()).getByText("A property filter needs a key before “=”."),
    ).toBeInTheDocument();
    add("Filter by property", 'a"b=1');
    expect(within(searchPanel()).getByText('“a"b” is not a property key.')).toBeInTheDocument();
    add("Filter by property", "status=draft");
    expect(within(searchPanel()).getByText("“status” is not a property key.")).toBeInTheDocument();
    add("Filter by property", "weather");
    expect(
      within(searchPanel()).getByText("Write a property filter as key=value."),
    ).toBeInTheDocument();
    add("Filter by property", "okf:weather=Fog");
    await waitFor(() => expect(last(finds(t))?.properties).toEqual(["okf:weather=Fog"]));
    expect(within(searchPanel()).queryByText(/property key|key=value|needs a key/)).toBeNull();
    expect(finds(t).some((f) => f.properties?.some((p) => !p.startsWith("okf:")))).toBe(false);
  });

  it("refuses in the fixture what graph.find refuses", () => {
    const target = TARGET;
    expect(() => findNodes({ target, text: "x", tags: Array(17).fill("a") })).toThrow();
    expect(() => findNodes({ target, text: "x", tags: ["#---"] })).toThrow();
    expect(() => findNodes({ target, text: "x", properties: ["=v"] })).toThrow();
    expect(() => findNodes({ target, text: "x".repeat(201) })).toThrow();
    const hits: GraphFindOutput = findNodes({ target, text: "harbor", tags: ["#HARBOR"] });
    expect(hits.count).toBe(1);
  });
});

describe("a drive change (finding 10)", () => {
  it("forgets the old drive's Entries collection", async () => {
    const other = { domain: "neuradrive", server: RIVER_DOMAIN.server };
    const t = rig({ domains: [RIVER_DOMAIN, other] });
    await opened();
    await travel(RIVER_IDS.notes);
    await travel(RIVER_IDS.journal);
    await travel(RIVER_IDS.y2026);
    await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.change(screen.getByRole("combobox", { name: "Drive" }), {
      target: { value: `${other.server} ${other.domain}` },
    });
    await waitFor(() =>
      expect(last(rivers(t))?.target).toEqual({ server: other.server, domain: other.domain }),
    );
    await waitFor(() => expect(button(RIVER_IDS.root)).toBeInTheDocument());
    await waitFor(() =>
      expect(finds(t).filter((f) => f.target.domain === other.domain).length).toBeGreaterThan(0),
    );
    // Never the old drive's 2026 on the new drive: Entries lists the new drive's root.
    const asked = finds(t).filter((f) => f.target.domain === other.domain);
    expect(asked.some((f) => f.collection === RIVER_IDS.y2026)).toBe(false);
    expect(last(asked)?.collection).toBe(RIVER_IDS.root);
  });
});

describe("the search chord and the debounce (findings 12, 14)", () => {
  const desktop = (vm: DesktopVm | undefined) =>
    platformStore
      .getState()
      .applySnapshot({ urlForm: "scheme", tablet: false, disclosure: null, desktop: vm });
  afterEach(() => desktop(undefined));

  it("relabels the chord when the platform answers, and ignores a key mid-composition", async () => {
    rig();
    await opened();
    expect(document.querySelector(".journey-kbd")).toHaveTextContent("Ctrl K");
    act(() => desktop({ chord: "linux" } as DesktopVm));
    expect(document.querySelector(".journey-kbd")).toHaveTextContent("Alt K");
    expect(document.querySelector(".journey-bottom")).toHaveTextContent("Alt KSearch");
    fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", altKey: true, isComposing: true });
    expect(document.activeElement).not.toBe(searchField());
    fireEvent.keyDown(button(RIVER_IDS.root), { key: "k", altKey: true });
    expect(document.activeElement).toBe(
      screen.getByRole("searchbox", { name: "Filter inside tgdrive" }),
    );
  });

  it("asks graph.find once for keystrokes inside 150 ms", async () => {
    const t = rig();
    await opened();
    vi.useFakeTimers();
    for (const text of ["h", "ha", "har", "harb"]) {
      fireEvent.change(searchField(), { target: { value: text } });
      act(() => {
        vi.advanceTimersByTime(100);
      });
    }
    expect(finds(t).filter((f) => f.text)).toHaveLength(0);
    await act(async () => {
      vi.advanceTimersByTime(150);
    });
    expect(finds(t).filter((f) => f.text)).toHaveLength(1);
    expect(last(finds(t))?.text).toBe("harb");
  });
});

describe("row-edge anchoring (finding 14)", () => {
  it("ends a Links to arrow on its row's measured near edge", async () => {
    rig();
    await inspectHarborWalk();
    const rect = (left: number, top: number, width: number, height: number) =>
      ({
        left,
        top,
        width,
        height,
        right: left + width,
        bottom: top + height,
        x: left,
        y: top,
        toJSON: () => ({}),
      }) as DOMRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      const el = this as HTMLElement;
      if (el.classList.contains("journey-stage") && !el.classList.contains("journey-backdrop")) {
        return rect(0, 0, 1672, 941);
      }
      switch (el.dataset.row) {
        case RIVER_IDS.harborWalk:
          return rect(700, 500, 200, 30);
        case RIVER_IDS.dawnSurvey:
          return rect(200, 200, 200, 20);
        case RIVER_IDS.harborDay:
          return rect(1100, 150, 200, 20);
        default:
          return rect(0, 0, 0, 0);
      }
    });
    fireEvent.click(within(panel()).getByRole("button", { name: "Show" }));
    await waitFor(() => expect(document.querySelectorAll('[data-place="source"]')).toHaveLength(3));
    const path = (id: string) =>
      document.querySelector<SVGPathElement>(`path[data-edge="${id}"]`)?.getAttribute("d") ?? "";
    await waitFor(() => expect(path("l-dawn")).toMatch(/^M 400 210 C .* 700 515$/));
    expect(path("l-harbor-day")).toMatch(/^M 1100 160 C .* 900 515$/);
  });
});

describe("deselect hides incoming links (finding 13)", () => {
  it("clears Show incoming on Escape's deselect and on a layout switch", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Show" }));
    await waitFor(() => expect(last(rivers(t))?.selected).toBe(RIVER_IDS.harborWalk));
    rowOf(RIVER_IDS.harborWalk).focus();
    fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "Escape" });
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    await waitFor(() => expect(last(rivers(t))?.selected).toBeUndefined());
    expect(document.querySelectorAll('[data-place="source"]')).toHaveLength(0);

    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "i" });
    fireEvent.click(await within(panel()).findByRole("button", { name: "Show" }));
    await waitFor(() => expect(last(rivers(t))?.selected).toBe(RIVER_IDS.harborWalk));
    fireEvent.click(screen.getByRole("button", { name: "River chart" }));
    await waitFor(() => expect(last(rivers(t))).toMatchObject({ layout: "chart" }));
    expect(last(rivers(t))?.selected).toBeUndefined();
  });
});

describe("the re-check (one high, two mediums, four lows)", () => {
  it("moves focus to Edit after a Save with nothing to send", async () => {
    const t = rig();
    await inspectHarborWalk();
    const edit = within(panel()).getByRole("button", { name: "Edit" });
    edit.focus();
    fireEvent.click(edit);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(panel()).getByRole("button", { name: "Save" })),
    );
    save();
    await waitFor(() =>
      expect(document.activeElement).toBe(within(panel()).getByRole("button", { name: "Edit" })),
    );
    expect(edits(t)).toEqual([]);
  });

  it("never moves focus later for a save whose node was left mid-save", async () => {
    const held = gate();
    rig({
      answer: (operation, input) =>
        operation === "graph.edit"
          ? held.promise.then(() => editNode(input as GraphEditInput))
          : undefined,
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    save();
    fireEvent.click(rowOf(RIVER_IDS.winterLight));
    searchField().focus();
    await waitFor(() =>
      expect(within(panel()).getByRole("button", { name: "Edit" })).toBeInTheDocument(),
    );
    await act(async () => held.open());
    await act(async () => {});
    expect(document.activeElement).toBe(searchField());
  });

  describe("panels at 1280 and 1920 wide", () => {
    function viewport(width: number) {
      vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (
        this: HTMLElement,
      ) {
        return this.classList.contains("journey-body") ? width - 156 : 0;
      });
      vi.spyOn(window, "innerWidth", "get").mockReturnValue(width);
    }

    it("keeps only the panel opened last at 1280, and Chart's budget is 9 with it", async () => {
      viewport(1280);
      const t = rig();
      await at2026();
      // The inspector stays open when switching to Chart.
      fireEvent.click(rowOf(RIVER_IDS.harborWalk));
      fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "i" });
      await chart();
      await waitFor(() => expect(panel()).toBeInTheDocument());
      expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
      expect(screen.getByRole("button", { name: "Unfold search & filters" })).toBeInTheDocument();
      // Search & filters opened now: the inspector folds.
      fireEvent.click(screen.getByRole("button", { name: "Unfold search & filters" }));
      await waitFor(() => expect(searchPanel()).toBeInTheDocument());
      expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
      await waitFor(() => expect(last(rivers(t))).toMatchObject({ layout: "chart", budget: 9 }));
      fireEvent.click(
        within(searchPanel()).getByRole("button", { name: "Fold search and filters" }),
      );
      await waitFor(() => expect(last(rivers(t))).toMatchObject({ budget: 16 }));
    });

    it("keeps both at 1920", async () => {
      viewport(1920);
      rig();
      await at2026();
      fireEvent.click(rowOf(RIVER_IDS.harborWalk));
      fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "i" });
      await chart();
      await waitFor(() => expect(panel()).toBeInTheDocument());
      fireEvent.click(screen.getByRole("button", { name: "Entries" }));
      await waitFor(() => expect(searchPanel()).toBeInTheDocument());
      expect(panel()).toBeInTheDocument();
    });
  });

  describe("Show incoming follows the selection", () => {
    async function shown(t: RiverTransport) {
      await inspectHarborWalk();
      fireEvent.click(within(panel()).getByRole("button", { name: "Show" }));
      await waitFor(() => expect(last(rivers(t))?.selected).toBe(RIVER_IDS.harborWalk));
    }

    it("hides it when the current stone is clicked", async () => {
      const t = rig();
      await shown(t);
      fireEvent.click(button(RIVER_IDS.y2026));
      await waitFor(() => expect(last(rivers(t))?.selected).toBeUndefined());
    });

    it("hides it when another row is selected", async () => {
      const t = rig();
      await shown(t);
      fireEvent.click(rowOf(RIVER_IDS.winterLight));
      await waitFor(() => expect(last(rivers(t))?.selected).toBeUndefined());
    });

    it("hides it when Search picks another node here", async () => {
      const t = rig();
      await shown(t);
      fireEvent.change(searchField(), { target: { value: "winter light" } });
      fireEvent.click(await screen.findByRole("link", { name: /Winter light/ }));
      await waitFor(() => expect(last(rivers(t))?.selected).toBeUndefined());
    });
  });

  it("sends nothing for tags only reordered", async () => {
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        return { ...viewNode(input as ViewNode), tags: ["a", "b"] };
      },
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    fireEvent.click(within(panel()).getByRole("button", { name: "Remove tag a" }));
    const tag = within(panel()).getByRole("textbox", { name: "Add tag" });
    fireEvent.change(tag, { target: { value: "a" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    save();
    await waitFor(() => expect(within(panel()).queryByRole("button", { name: "Save" })).toBeNull());
    expect(edits(t)).toEqual([]);
  });

  it("never proposes a tag again on retry over a proposing door", async () => {
    const t = rig({
      door: "web",
      answer: (operation, input) => {
        const edit = (input as GraphEditInput | undefined)?.edit;
        return operation === "graph.edit" && edit?.kind === "set_property"
          ? { ok: false, error: "invalid_change", detail: "Not that status." }
          : undefined;
      },
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("Reviewed");
    const tag = within(panel()).getByRole("textbox", { name: "Add tag" });
    fireEvent.change(tag, { target: { value: "x" } });
    fireEvent.keyDown(tag, { key: "Enter" });
    save();
    await waitFor(() =>
      expect(within(field("status")).getByRole("alert")).toHaveTextContent("Not that status."),
    );
    save();
    await waitFor(() => expect(edits(t)).toHaveLength(3));
    expect(edits(t).map((e) => e.kind)).toEqual(["set_property", "add_tag", "set_property"]);
  });

  it("shows a status saved as whitespace as None", async () => {
    const t = rig();
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Edit" }));
    editStatus("   ");
    save();
    await waitFor(() => expect(within(field("status")).getByText("None")).toBeInTheDocument());
    expect(edits(t)).toEqual([
      { kind: "remove_property", node_id: RIVER_IDS.harborWalk, key: "okf:status" },
    ]);
  });

  it("drops a saved tag on a tick that says more changed, whatever it names", async () => {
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
    save();
    await waitFor(() => expect(within(field("tags")).getByText("#field")).toBeInTheDocument());
    act(() => t.emit(["n-elsewhere"], true));
    await waitFor(() => expect(within(field("tags")).queryByText("#field")).toBeNull());
  });
});

describe("round 3", () => {
  function viewport(width: number) {
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.classList.contains("journey-body") ? width - 156 : 0;
    });
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(width);
  }
  const inspectorShown = () => screen.queryByRole("complementary", { name: "Inspector" });

  it("keeps the inspector at 1280 when a second row is selected", async () => {
    viewport(1280);
    rig();
    await at2026();
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "i" });
    await waitFor(() => expect(inspectorShown()).toBeInTheDocument());
    fireEvent.click(rowOf(RIVER_IDS.winterLight));
    await waitFor(() => expect(within(panel()).getByText("Winter light")).toBeInTheDocument());
    expect(inspectorShown()).toBeInTheDocument();
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
  });

  it("keeps the inspector at 1280 when a row is selected after the current stone", async () => {
    viewport(1280);
    rig();
    await at2026();
    fireEvent.click(button(RIVER_IDS.y2026));
    await waitFor(() => expect(within(field("type")).getByText("Collection")).toBeInTheDocument());
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    expect(inspectorShown()).toBeInTheDocument();
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
  });

  it("keeps Search & filters at 1280 when the person opens it after the inspector", async () => {
    viewport(1280);
    rig();
    await at2026();
    fireEvent.click(rowOf(RIVER_IDS.harborWalk));
    fireEvent.keyDown(rowOf(RIVER_IDS.harborWalk), { key: "i" });
    await waitFor(() => expect(inspectorShown()).toBeInTheDocument());
    await chart();
    fireEvent.click(screen.getByRole("button", { name: "Entries" }));
    await waitFor(() => expect(searchPanel()).toBeInTheDocument());
    expect(inspectorShown()).toBeNull();
    fireEvent.keyDown(document.body.querySelector(".journey-view") as Element, { key: "i" });
    await waitFor(() => expect(inspectorShown()).toBeInTheDocument());
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
    fireEvent.change(searchField(), { target: { value: "harbor" } });
    await waitFor(() => expect(searchPanel()).toBeInTheDocument());
    expect(inspectorShown()).toBeNull();
  });

  it("names a bank stone's whole title on hover, and none on the river", async () => {
    rig();
    await opened();
    await travel(RIVER_IDS.notes);
    const title = (id: string) => button(id).querySelector(".journey-title-text");
    expect(title(RIVER_IDS.journal)).toHaveAttribute("title", "Journal");
    expect(button(RIVER_IDS.notes)).not.toHaveAttribute("title");
  });

  it("draws only the first source row of a source stone, so none is focusable out of view", async () => {
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.river") return undefined;
        const frame = riverFrame(input as GraphRiverInput);
        return {
          ...frame,
          stones: frame.stones.map((stone) =>
            stone.role === "source"
              ? {
                  ...stone,
                  rows: [
                    ...stone.rows,
                    {
                      ...stone.rows[0],
                      node: {
                        ...stone.rows[0].node,
                        id: `${stone.node.id}-more`,
                        title: "Another source",
                      },
                    },
                  ],
                }
              : stone,
          ),
        };
      },
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Show" }));
    await waitFor(() => expect(document.querySelectorAll('[data-place="source"]')).toHaveLength(3));
    for (const stone of document.querySelectorAll<HTMLElement>('[data-place="source"]')) {
      expect(stone.querySelectorAll("[data-row]")).toHaveLength(1);
    }
    expect(screen.queryByText("Another source")).toBeNull();
  });

  it("hides incoming links when a source in this collection is opened from the inspector", async () => {
    const t = rig({
      answer: (operation, input) => {
        if (operation !== "graph.view_node") return undefined;
        const model = viewNode(input as ViewNode);
        if (model.node.id !== RIVER_IDS.harborWalk) return model;
        const here = viewNode({ node: RIVER_IDS.y2026, target: TARGET }).node;
        const winter = viewNode({ node: RIVER_IDS.winterLight, target: TARGET }).node;
        return {
          ...model,
          incoming: [
            ...model.incoming,
            { edge_id: "l-winter", relation: "okf:links_to", source: winter, collection: here },
          ],
        };
      },
    });
    await inspectHarborWalk();
    fireEvent.click(within(panel()).getByRole("button", { name: "Show" }));
    await waitFor(() => expect(last(rivers(t))?.selected).toBe(RIVER_IDS.harborWalk));
    fireEvent.click(within(panel()).getByRole("button", { name: /Winter light/ }));
    await waitFor(() => expect(last(rivers(t))?.selected).toBeUndefined());
    expect(rowOf(RIVER_IDS.winterLight)).toHaveAttribute("aria-current", "true");
  });
});
