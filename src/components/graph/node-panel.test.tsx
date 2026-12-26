import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { editCounts } from "@/lib/close-edits";
import type { GraphEditResultVm } from "@/lib/ipc/gen/GraphEditResultVm";
import type { GraphEditVm } from "@/lib/ipc/gen/GraphEditVm";
import type { GraphIntentVm } from "@/lib/ipc/gen/GraphIntentVm";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import type { GraphNodeVm } from "@/lib/ipc/gen/GraphNodeVm";
import type { GraphSuggestionsVm } from "@/lib/ipc/gen/GraphSuggestionsVm";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { SUGGEST_DELAY_MS } from "./graph-combobox";
import { NodePanel, WAITING_POLL_MS } from "./node-panel";

const graphEdit = vi.fn<(domain: string, edit: GraphEditVm) => Promise<GraphEditResultVm>>();
const graphSuggest = vi.fn<(...args: unknown[]) => Promise<GraphSuggestionsVm>>();
const graphIntentDismiss = vi.fn();

vi.mock("@/lib/ipc/client", () => ({
  graphEdit: (domain: string, edit: GraphEditVm) => graphEdit(domain, edit),
  graphSuggest: (...args: unknown[]) => graphSuggest(...args),
  graphIntentDismiss: (domain: string, id: string) => graphIntentDismiss(domain, id),
}));

function node(overrides: Partial<GraphNodeVm> = {}): GraphNodeVm {
  return {
    domain: "tgdrive",
    id: "N1",
    kind: "Resource",
    title: "Q4 report.md",
    description: null,
    titleGenerated: false,
    descriptionGenerated: false,
    lifecycle: "active",
    mergedInto: null,
    revision: "3",
    pending: false,
    properties: [
      {
        key: "ex:status",
        display: "draft",
        valueKind: "text",
        editable: true,
        removable: true,
        reason: null,
        pending: null,
      },
      {
        key: "$locator",
        display: "{}",
        valueKind: "structured",
        editable: false,
        removable: false,
        reason: "Names the file this node stands for.",
        pending: null,
      },
    ],
    tags: [{ text: "finance", label: null, pending: null }],
    connections: [
      {
        edgeId: "E1",
        relation: "ex:cites",
        direction: "out",
        other: { id: "N2", kind: "Concept", title: "Revenue", lifecycle: "active", pending: false },
        lifecycle: "active",
        pending: null,
      },
    ],
    connectionsSentence: null,
    files: [],
    intents: [],
    editable: true,
    readOnlyReason: null,
    ...overrides,
  };
}

function answer(vm: GraphNodeVm | null): GraphNodeAnswerVm {
  return {
    domain: "tgdrive",
    node: vm,
    sentence: vm ? null : "This item has no node in the graph yet.",
    createForEntry: vm ? null : "ENTRY1",
    createTitle: vm ? null : "plan.md",
    archivedNode: null,
    queueSentence: null,
  };
}

function suggestions(overrides: Partial<GraphSuggestionsVm> = {}): GraphSuggestionsVm {
  return {
    nodes: [],
    tags: [],
    relations: [],
    propertyKeys: [],
    preview: null,
    canCreate: false,
    ...overrides,
  };
}

function intent(overrides: Partial<GraphIntentVm>): GraphIntentVm {
  return {
    requestId: "R1",
    summary: "Add the tag “board”",
    state: "queued",
    resolved: false,
    tone: "waiting",
    sentence: "Waiting to sync: kept on this device and sent once the server can be reached.",
    nodes: ["N1"],
    ...overrides,
  };
}

const kept = (sentence = "kept"): GraphEditResultVm => ({
  kept: true,
  requestId: "R1",
  sentence,
  createdNode: null,
});

async function type(field: HTMLElement, text: string) {
  fireEvent.focus(field);
  fireEvent.change(field, { target: { value: text } });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(SUGGEST_DELAY_MS + 10);
  });
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  graphEdit.mockReset();
  graphSuggest.mockReset();
  graphIntentDismiss.mockReset();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("the node panel", () => {
  describe("when a link takes the person away from a field", () => {
    const FIELDS = [
      ["Title", "Rename", "Winter revenue"],
      ["Description", "Edit", "What the harbor earns in winter."],
    ] as const;
    const load = (id = "N1") =>
      vi.fn<() => Promise<GraphNodeAnswerVm>>().mockResolvedValue(answer(node({ id })));
    const open = async (id?: string) => {
      const panel = render(<NodePanel load={load(id)} loadKey={id ?? "N1"} />);
      await screen.findByRole("region", { name: "Properties" });
      return panel;
    };
    const type = async (name: string, press: string, text: string) => {
      const panel = await open();
      fireEvent.click(screen.getAllByRole("button", { name: press })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name }), { target: { value: text } });
      return panel;
    };

    it.each(
      FIELDS,
    )("has the %s again as it was, for this node alone", async (name, press, text) => {
      const editor = await type(name, press, text);
      expect(editCounts().kinds).toContain("node");
      leaveKeepingDrafts(editor.unmount);
      expect(editCounts().files).toBe(1);
      (await open("N2")).unmount();
      const back = await open();
      expect(screen.getAllByRole("textbox", { name })[0]).toHaveValue(text);
      const other = name === "Title" ? "Description" : "Title";
      expect(screen.queryByRole("textbox", { name: other })).toBeNull();
      // Let go of, it is not there a second time.
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      back.unmount();
      await open();
      expect(screen.queryByRole("textbox", { name })).toBeNull();
    });

    it("keeps nothing of an edit that is being saved, or was not changed", async () => {
      graphEdit.mockReturnValue(new Promise(() => {}));
      const saving = await type(...FIELDS[0]);
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      leaveKeepingDrafts(saving.unmount);
      const opened = await open();
      expect(screen.queryByRole("textbox", { name: "Title" })).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Rename" }));
      leaveKeepingDrafts(opened.unmount);
      await open();
      expect(screen.queryByRole("textbox", { name: "Title" })).toBeNull();
    });
  });

  it("adds a tag through autocomplete and shows it waiting, never as the node's own", async () => {
    const load = vi
      .fn<() => Promise<GraphNodeAnswerVm>>()
      .mockResolvedValueOnce(answer(node()))
      .mockResolvedValue(
        answer(
          node({
            tags: [
              { text: "finance", label: null, pending: null },
              { text: "board-pack", label: null, pending: "adding" },
            ],
            intents: [intent({})],
          }),
        ),
      );
    graphSuggest.mockResolvedValue(
      suggestions({ tags: [], preview: "board-pack", canCreate: true }),
    );
    graphEdit.mockResolvedValue(kept("Add the tag “board-pack”: kept on this device."));
    render(<NodePanel load={load} loadKey="N1" />);
    const field = await screen.findByRole("combobox", { name: "Add tag" });
    await type(field, "Board Pack");
    // Rust's canonical text is what the person is offered.
    fireEvent.mouseDown(await screen.findByRole("option", { name: /board-pack/ }));
    await waitFor(() =>
      expect(graphEdit).toHaveBeenCalledWith("tgdrive", {
        kind: "add_tag",
        node_id: "N1",
        tag: "Board Pack",
      }),
    );
    expect(await screen.findByRole("status")).toHaveTextContent("kept on this device");
    const chip = (await screen.findByText("board-pack")).closest("li");
    expect(chip).toHaveTextContent("waiting to sync");
    expect(
      within(screen.getByRole("region", { name: "Edits from this device" })).getByText(
        /Waiting to sync/,
      ),
    ).toBeInTheDocument();
  });

  it("reads the node again while an edit waits, until the outcome arrives", async () => {
    const load = vi
      .fn<() => Promise<GraphNodeAnswerVm>>()
      .mockResolvedValueOnce(answer(node({ intents: [intent({})] })))
      .mockResolvedValue(
        answer(
          node({
            intents: [
              intent({ state: "accepted", resolved: true, tone: "saved", sentence: "Saved." }),
            ],
          }),
        ),
      );
    render(<NodePanel load={load} loadKey="N1" />);
    await screen.findByText(/Waiting to sync/);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(WAITING_POLL_MS + 10);
    });
    expect(await screen.findByText("Saved.")).toBeInTheDocument();
    const calls = load.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(WAITING_POLL_MS * 3);
    });
    // Resolved: no more polling.
    expect(load.mock.calls.length).toBe(calls);
  });

  it("offers Reload for a conflict and dismisses it before reading again", async () => {
    const conflict = intent({
      state: "conflict",
      resolved: true,
      tone: "conflict",
      sentence: "Changed elsewhere before this edit arrived: reload and make it again.",
    });
    const load = vi
      .fn<() => Promise<GraphNodeAnswerVm>>()
      .mockResolvedValue(answer(node({ intents: [conflict] })));
    graphIntentDismiss.mockResolvedValue({});
    render(<NodePanel load={load} loadKey="N1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Reload" }));
    await waitFor(() => expect(graphIntentDismiss).toHaveBeenCalledWith("tgdrive", "R1"));
    await waitFor(() => expect(load.mock.calls.length).toBeGreaterThan(1));
  });

  it("edits a property with its typed value and never offers to edit a kept one", async () => {
    const load = vi.fn<() => Promise<GraphNodeAnswerVm>>().mockResolvedValue(answer(node()));
    graphEdit.mockResolvedValue(kept());
    render(<NodePanel load={load} loadKey="N1" />);
    const properties = await screen.findByRole("region", { name: "Properties" });
    // `$locator` names the file: shown with why, no Edit or Remove.
    expect(
      within(properties).getByText("Names the file this node stands for."),
    ).toBeInTheDocument();
    expect(within(properties).queryByRole("button", { name: "Remove $locator" })).toBeNull();
    fireEvent.click(within(properties).getByRole("button", { name: "Edit" }));
    fireEvent.change(within(properties).getByRole("combobox", { name: "Value type" }), {
      target: { value: "number" },
    });
    fireEvent.change(within(properties).getByRole("textbox", { name: "Value" }), {
      target: { value: "12" },
    });
    fireEvent.click(within(properties).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(graphEdit).toHaveBeenCalledWith("tgdrive", {
        kind: "set_property",
        node_id: "N1",
        key: "ex:status",
        value: { kind: "number", value: "12" },
      }),
    );
  });

  it("connects to a node made in the same edit when the target is new", async () => {
    const load = vi.fn<() => Promise<GraphNodeAnswerVm>>().mockResolvedValue(answer(node()));
    graphSuggest.mockImplementation(async (...args: unknown[]) =>
      args[1] === "relations"
        ? suggestions({ relations: ["ex:cites"] })
        : suggestions({ nodes: [], canCreate: true }),
    );
    graphEdit.mockResolvedValue(kept());
    render(<NodePanel load={load} loadKey="N1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Add connection" }));
    await type(screen.getByRole("combobox", { name: "Relation" }), "ex:ci");
    fireEvent.mouseDown(await screen.findByRole("option", { name: "ex:cites" }));
    await type(screen.getByRole("combobox", { name: "Connect to" }), "Margins");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Create “Margins”/ }));
    fireEvent.click(screen.getByRole("button", { name: "Create and connect" }));
    await waitFor(() =>
      expect(graphEdit).toHaveBeenCalledWith("tgdrive", {
        kind: "connect",
        node_id: "N1",
        relation: "ex:cites",
        outgoing: true,
        target: { kind: "new", title: "Margins", node_kind: "Concept" },
      }),
    );
  });

  it("archives a connection only after the person confirms", async () => {
    const load = vi.fn<() => Promise<GraphNodeAnswerVm>>().mockResolvedValue(answer(node()));
    graphEdit.mockResolvedValue(kept());
    render(<NodePanel load={load} loadKey="N1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Archive connection to Revenue" }));
    expect(graphEdit).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "Archive" }));
    await waitFor(() =>
      expect(graphEdit).toHaveBeenCalledWith("tgdrive", {
        kind: "archive_connection",
        edge_id: "E1",
      }),
    );
  });

  it("says Rust's refusal and keeps nothing on screen as saved", async () => {
    const load = vi.fn<() => Promise<GraphNodeAnswerVm>>().mockResolvedValue(answer(node()));
    graphSuggest.mockResolvedValue(
      suggestions({ tags: [{ text: "finance", label: null, uses: 3 }], preview: "finance" }),
    );
    graphEdit.mockResolvedValue({
      kept: false,
      requestId: null,
      sentence: "It already has the tag “finance”.",
      createdNode: null,
    });
    render(<NodePanel load={load} loadKey="N1" />);
    const field = await screen.findByRole("combobox", { name: "Add tag" });
    await type(field, "finance");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /^finance/ }));
    await waitFor(() => expect(graphEdit).toHaveBeenCalled());
    expect(await screen.findByRole("status")).toHaveTextContent("It already has the tag");
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("offers Create node for an entry without one", async () => {
    const load = vi.fn<() => Promise<GraphNodeAnswerVm>>().mockResolvedValue(answer(null));
    graphEdit.mockResolvedValue(kept());
    render(<NodePanel load={load} loadKey="ENTRY1" />);
    expect(await screen.findByText("This item has no node in the graph yet.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Create node" }));
    await waitFor(() =>
      expect(graphEdit).toHaveBeenCalledWith("tgdrive", {
        kind: "create_entry_node",
        entry_id: "ENTRY1",
        title: "plan.md",
      }),
    );
  });

  it("keeps the locked queue's reason in view instead of an empty panel", async () => {
    const locked =
      "This domain's graph is locked on this device: its access was withdrawn or refused.";
    const load = vi
      .fn<() => Promise<GraphNodeAnswerVm>>()
      .mockResolvedValue({ ...answer(node()), queueSentence: locked });
    render(<NodePanel load={load} loadKey="N1" />);
    expect(await screen.findByRole("alert")).toHaveTextContent(locked);
    // The accepted node is still shown beside the reason.
    expect(screen.getByRole("region", { name: "Node Q4 report.md" })).toBeInTheDocument();
  });

  it("does not say the locked queue a second time where its host already says it", async () => {
    const locked = "This domain's graph is locked on this device.";
    const load = vi
      .fn<() => Promise<GraphNodeAnswerVm>>()
      .mockResolvedValue({ ...answer(node()), queueSentence: locked });
    render(<NodePanel load={load} loadKey="N1" queueShown />);
    expect(await screen.findByRole("region", { name: "Node Q4 report.md" })).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says how many connections a hub has beyond the listed page", async () => {
    const more = "3000 outgoing and 0 incoming connections: the first 100 of each are listed.";
    const load = vi
      .fn<() => Promise<GraphNodeAnswerVm>>()
      .mockResolvedValue(answer(node({ connectionsSentence: more })));
    render(<NodePanel load={load} loadKey="N1" />);
    expect(
      await within(await screen.findByRole("region", { name: "Connections" })).findByText(more),
    ).toBeInTheDocument();
  });
});
