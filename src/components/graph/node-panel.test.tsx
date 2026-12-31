import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { editCounts } from "@/lib/close-edits";
import type { GraphEditResultVm } from "@/lib/ipc/gen/GraphEditResultVm";
import type { GraphEditVm } from "@/lib/ipc/gen/GraphEditVm";
import type { GraphIntentVm } from "@/lib/ipc/gen/GraphIntentVm";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import type { GraphNodeVm } from "@/lib/ipc/gen/GraphNodeVm";
import type { GraphSuggestionsVm } from "@/lib/ipc/gen/GraphSuggestionsVm";
import { leaveKeepingDrafts, purgeDrafts, rescueAllKeptDrafts } from "@/lib/kept-drafts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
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

  describe("A -> B -> A revert preservation and field switching for title and description", () => {
    const FIELD_CASES = [
      {
        field: "title" as const,
        label: "Title",
        openButton: "Rename",
        otherButton: "Edit",
        initialA: "Q4 report.md",
        editedB: "Q4 draft.md",
        withValue: (value: string) => node({ title: value, description: "Initial notes." }),
      },
      {
        field: "description" as const,
        label: "Description",
        openButton: "Edit",
        otherButton: "Rename",
        initialA: "Initial notes.",
        editedB: "Temporary notes.",
        withValue: (value: string) => node({ title: "Q4 report.md", description: value }),
      },
    ];

    beforeEach(() => {
      purgeDrafts();
      resetKeptTextsForTest();
    });

    afterEach(() => {
      cleanup();
      purgeDrafts();
      resetKeptTextsForTest();
    });

    const rescuedTextsFor = (field: "title" | "description") => {
      const key = JSON.stringify(["tgdrive", "N1", field]);
      return untold()
        .flatMap((turn) => turn.texts)
        .filter((text) => text.entryId === key)
        .map((text) => text.text);
    };

    it.each(
      FIELD_CASES,
    )("(a) keeps $field A -> B -> A typed while B is in flight across B resolving and delayed reload", async ({
      field,
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      let resolveReload = (_next: GraphNodeAnswerVm) => {};
      const load = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveReload = done;
            }),
        );
      let resolveEdit = (_result: GraphEditResultVm) => {};
      graphEdit.mockImplementationOnce(
        () =>
          new Promise<GraphEditResultVm>((done) => {
            resolveEdit = done;
          }),
      );

      const panel = render(<NodePanel load={load} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });

      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));

      // Revert back to A BEFORE B's edit resolves.
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: initialA },
      });

      // Resolve B while reload is still pending: editor MUST stay open with A and rescue A on lock.
      await act(async () => {
        resolveEdit(kept());
      });
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(initialA);
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(initialA);

      // Delayed reload delivers B: MUST NOT overwrite or close the newer revert A, and leave keeps A.
      await act(async () => {
        resolveReload(answer(withValue(editedB)));
      });
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(initialA);
      leaveKeepingDrafts(panel.unmount);
      const reloadAfter = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(editedB)));
      render(<NodePanel load={reloadAfter} loadKey="N1" />);
      expect(await screen.findByRole("textbox", { name: label })).toHaveValue(initialA);
    });

    it.each(
      FIELD_CASES,
    )("(b) keeps $field A when reopened after B closed and before delayed reload delivers B", async ({
      field,
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      let resolveReload = (_next: GraphNodeAnswerVm) => {};
      const load = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveReload = done;
            }),
        );
      graphEdit.mockResolvedValueOnce(kept());

      const panel = render(<NodePanel load={load} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });

      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(screen.queryByRole("textbox", { name: label })).toBeNull());

      // Reopen BEFORE delayed reload delivers B: input opens with B, user reverts to A.
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(editedB);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: initialA },
      });

      // Lock before reload MUST rescue A (compared against acceptedBaseline B, not stale prop A).
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(initialA);

      // Delayed reload delivers B: MUST NOT overwrite A or close the editor.
      await act(async () => {
        resolveReload(answer(withValue(editedB)));
      });
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(initialA);

      // Leave and reopen: reverted A is preserved across navigation too.
      leaveKeepingDrafts(panel.unmount);
      const reloadAfter = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(editedB)));
      render(<NodePanel load={reloadAfter} loadKey="N1" />);
      expect(await screen.findByRole("textbox", { name: label })).toHaveValue(initialA);
    });

    it.each(
      FIELD_CASES,
    )("(c) preserves $field unsaved A -> B -> A revert when switching to edit the other field", async ({
      field,
      label,
      openButton,
      otherButton,
      initialA,
      editedB,
      withValue,
    }) => {
      const load = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementationOnce(() => new Promise<GraphNodeAnswerVm>(() => {}));
      graphEdit.mockResolvedValueOnce(kept());

      const panel = render(<NodePanel load={load} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });

      // Save B cleanly (closing field while reload stays pending), reopen, and revert to A.
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(screen.queryByRole("textbox", { name: label })).toBeNull());

      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: initialA },
      });

      // Switch to Edit/Rename the OTHER field without saving or cancelling the first field.
      fireEvent.click(screen.getAllByRole("button", { name: otherButton })[0] as HTMLElement);

      // Lock MUST still rescue the first field's unsaved revert A.
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(initialA);

      // Leaving and returning MUST also restore the first field's unsaved revert A.
      leaveKeepingDrafts(panel.unmount);
      const reloadAfter = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(editedB)));
      render(<NodePanel load={reloadAfter} loadKey="N1" />);
      expect(await screen.findByRole("textbox", { name: label })).toHaveValue(initialA);
    });

    it.each(
      FIELD_CASES,
    )("(d) does not promote an ordinary kept draft's old base when returning to a newer server prop B ($field)", async ({
      field,
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      const loadA = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(initialA)));
      const panel = render(<NodePanel load={loadA} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });

      // Ordinary unsaved edit X on server prop A (no save succeeded!), then leave via link.
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: "Ordinary draft X" },
      });
      leaveKeepingDrafts(panel.unmount);

      // Return to the same node when the server now holds B; typing A is a real change vs B.
      const loadB = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(editedB)));
      render(<NodePanel load={loadB} loadKey="N1" />);
      // The newer text stands, and what was typed over the older one waits with the unsaved texts.
      expect(await screen.findByText(editedB)).toBeVisible();
      expect(screen.queryByRole("textbox", { name: label })).toBeNull();
      const { offers } = keptTextsStore.getState();
      expect(offers.map(({ text }) => text)).toEqual(["Ordinary draft X"]);

      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(editedB);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: initialA },
      });

      // A MUST stay dirty and be rescued on lock (never settled against stale pre-leave A).
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(initialA);
    });

    it.each(
      FIELD_CASES,
    )("(e) settles B(v1) -> C(v2) -> B(v3) on save so unmount leaves no stale recovery offer while C != B still offers ($field)", async ({
      field,
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      // Part 1: B(v1) in flight -> C(v2) -> B(v3) -> rescueAllKeptDrafts -> B resolves -> unmount:
      // already-saved B must NOT remain as a stale loosened recovery offer.
      let resolveEditB = (_result: GraphEditResultVm) => {};
      const load1 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementationOnce(() => new Promise<GraphNodeAnswerVm>(() => {}));
      graphEdit.mockImplementationOnce(
        () =>
          new Promise<GraphEditResultVm>((done) => {
            resolveEditB = done;
          }),
      );

      const panel1 = render(<NodePanel load={load1} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: "Mid-flight C" },
      });
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(editedB);

      await act(async () => {
        resolveEditB(kept());
      });
      expect(screen.queryByRole("textbox", { name: label })).toBeNull();
      panel1.unmount();

      expect(rescuedTextsFor(field)).toEqual([]);
      expect(untold().flatMap((turn) => turn.loose)).toEqual([]);

      // Part 2: B(v1) in flight -> C(v2) (!= B) -> rescueAllKeptDrafts -> B resolves -> unmount:
      // genuinely different C MUST still be preserved as a loosened recovery offer.
      purgeDrafts();
      resetKeptTextsForTest();
      let resolveEditB2 = (_result: GraphEditResultVm) => {};
      const load2 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementationOnce(() => new Promise<GraphNodeAnswerVm>(() => {}));
      graphEdit.mockImplementationOnce(
        () =>
          new Promise<GraphEditResultVm>((done) => {
            resolveEditB2 = done;
          }),
      );

      const panel2 = render(<NodePanel load={load2} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: "Still unsaved C" },
      });
      rescueAllKeptDrafts();

      await act(async () => {
        resolveEditB2(kept());
      });
      expect(screen.getByRole("textbox", { name: label })).toHaveValue("Still unsaved C");
      panel2.unmount();

      expect(rescuedTextsFor(field)).toContain("Still unsaved C");
      expect(untold().flatMap((turn) => turn.loose).length).toBeGreaterThan(0);
    });

    it.each(
      FIELD_CASES,
    )("(f) rejects a late edit() resolution from turn 1 after switching to turn 2 ($field)", async ({
      field,
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      setOffers({ turn: 1, texts: [] });
      let resolveTurn1Edit = (_result: GraphEditResultVm) => {};
      const load1 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(initialA)));
      graphEdit.mockImplementationOnce(
        () =>
          new Promise<GraphEditResultVm>((done) => {
            resolveTurn1Edit = done;
          }),
      );

      const turn1Panel = render(<NodePanel load={load1} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));

      // Turn switches to turn 2 and unmounts turn 1's NodeHeader BEFORE turn 1's edit resolves.
      setOffers({ turn: 2, texts: [], resetEditors: true });
      turn1Panel.unmount();

      // Now turn 1's stale edit resolves with kept = true: MUST NOT stamp turn 1's B into turn 2!
      await act(async () => {
        resolveTurn1Edit(kept());
      });

      const load2 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(initialA)));
      render(<NodePanel load={load2} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      // Turn 2 opens with prop A (NEVER turn 1's B).
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(initialA);
      // Typing B in turn 2 is a genuine unsaved edit against A and MUST be rescued on lock.
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(editedB);
    });

    it.each(
      FIELD_CASES,
    )("(g) clears accepted baseline on clean unmount without kept draft and on purgeDrafts() ($field)", async ({
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      // Part 1: clean save B -> normal unmount -> remount with prop A must not resurrect stale B.
      const load1 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementationOnce(() => new Promise<GraphNodeAnswerVm>(() => {}));
      graphEdit.mockResolvedValueOnce(kept());

      const panel1 = render(<NodePanel load={load1} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(screen.queryByRole("textbox", { name: label })).toBeNull());
      panel1.unmount();

      const load2 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(initialA)));
      const panel2 = render(<NodePanel load={load2} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(initialA);
      panel2.unmount();

      // Part 2: purgeDrafts() clears an accepted baseline even on a still-mounted node.
      const load3 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(withValue(initialA)))
        .mockImplementation(() => new Promise<GraphNodeAnswerVm>(() => {}));
      graphEdit.mockResolvedValueOnce(kept());

      render(<NodePanel load={load3} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(screen.queryByRole("textbox", { name: label })).toBeNull());

      act(() => {
        purgeDrafts();
      });
      // Reopening after purgeDrafts() compares against prop A (no stale accepted baseline B).
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: initialA },
      });
      rescueAllKeptDrafts();
      expect(untold().flatMap((turn) => turn.texts)).toEqual([]);
    });

    it("(h) drops stale edit() side effects after purgeDrafts() on a still-mounted panel without sticking busy", async () => {
      let resolveEdit = (_result: GraphEditResultVm) => {};
      const load = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(node({ title: "Q4 report.md", description: "Initial notes." })));
      const onChanged = vi.fn();
      graphEdit.mockImplementationOnce(
        () =>
          new Promise<GraphEditResultVm>((done) => {
            resolveEdit = done;
          }),
      );

      render(<NodePanel load={load} loadKey="N1" onChanged={onChanged} />);
      await screen.findByRole("region", { name: "Properties" });
      expect(load).toHaveBeenCalledTimes(1);

      fireEvent.click(screen.getAllByRole("button", { name: "Rename" })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: "Title" }), {
        target: { value: "Q4 draft.md" },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

      // Epoch changes via purgeDrafts() while the panel remains mounted and edit() is in flight.
      act(() => {
        purgeDrafts();
      });
      expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled();

      // Late resolution from the old epoch must NOT fire onChanged, reload, or old-epoch status.
      await act(async () => {
        resolveEdit(kept("Saved in old epoch."));
      });
      expect(onChanged).not.toHaveBeenCalled();
      expect(load).toHaveBeenCalledTimes(1);
      expect(screen.queryByRole("status")).toBeNull();
      expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled();
    });

    it.each(
      FIELD_CASES,
    )("(i) settles B(v1) -> C(v2) -> B(v3) after leaveKeepingDrafts() without leaving orphaned acceptedBaseline B ($field)", async ({
      field,
      label,
      openButton,
      initialA,
      editedB,
      withValue,
    }) => {
      let resolveEdit = (_result: GraphEditResultVm) => {};
      const load1 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(initialA)));
      graphEdit.mockImplementationOnce(
        () =>
          new Promise<GraphEditResultVm>((done) => {
            resolveEdit = done;
          }),
      );

      const panel1 = render(<NodePanel load={load1} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: "Mid-flight C" },
      });
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });

      // Navigate away keeping drafts before B(v1) resolves, then resolve B(v1).
      leaveKeepingDrafts(panel1.unmount);
      await act(async () => {
        resolveEdit(kept());
      });

      // Remount with prop A: no resurrected acceptedBaseline = B!
      const load2 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValue(answer(withValue(initialA)));
      render(<NodePanel load={load2} loadKey="N1" />);
      await screen.findByRole("region", { name: "Properties" });
      fireEvent.click(screen.getAllByRole("button", { name: openButton })[0] as HTMLElement);
      expect(screen.getByRole("textbox", { name: label })).toHaveValue(initialA);

      // Typing A stays clean, while typing B is treated normally as a dirty edit vs prop A.
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toEqual([]);
      fireEvent.change(screen.getByRole("textbox", { name: label }), {
        target: { value: editedB },
      });
      rescueAllKeptDrafts();
      expect(rescuedTextsFor(field)).toContain(editedB);
    });

    it("(j) reissues a deferred initial load on purgeDrafts() or confirmed turn and discards stale responses arriving after FRESH", async () => {
      let resolveStale1 = (_next: GraphNodeAnswerVm) => {};
      let resolveFresh1 = (_next: GraphNodeAnswerVm) => {};
      const load1 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveStale1 = done;
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveFresh1 = done;
            }),
        );

      const panel1 = render(<NodePanel load={load1} loadKey="N1" />);
      expect(screen.getByText("Reading the graph…")).toBeInTheDocument();
      expect(load1).toHaveBeenCalledTimes(1);

      // Epoch changes via purgeDrafts() while initial load is still deferred and loadKey is unchanged.
      act(() => {
        purgeDrafts();
      });
      expect(load1).toHaveBeenCalledTimes(2);

      // Reissued read settles with FRESH; panel leaves "Reading the graph…" and renders FRESH.
      await act(async () => {
        resolveFresh1(answer(node({ title: "FRESH" })));
      });
      expect(screen.queryByText("Reading the graph…")).toBeNull();
      expect(screen.getByRole("region", { name: "Node FRESH" })).toBeInTheDocument();

      // Old invalidated initial load settles AFTER FRESH with STALE: MUST be discarded!
      await act(async () => {
        resolveStale1(answer(node({ title: "STALE" })));
      });
      expect(screen.getByRole("region", { name: "Node FRESH" })).toBeInTheDocument();
      expect(screen.queryByText("STALE")).toBeNull();
      panel1.unmount();

      // Also verify first confirmed turn arriving during a deferred initial load reissues cleanly.
      purgeDrafts();
      resetKeptTextsForTest();
      let resolveStale2 = (_next: GraphNodeAnswerVm) => {};
      let resolveFresh2 = (_next: GraphNodeAnswerVm) => {};
      const load2 = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveStale2 = done;
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveFresh2 = done;
            }),
        );

      render(<NodePanel load={load2} loadKey="N1" />);
      expect(screen.getByText("Reading the graph…")).toBeInTheDocument();
      act(() => {
        setOffers({ turn: 1, texts: [] });
      });
      expect(load2).toHaveBeenCalledTimes(2);
      await act(async () => {
        resolveFresh2(answer(node({ title: "FRESH TURN" })));
      });
      expect(screen.getByRole("region", { name: "Node FRESH TURN" })).toBeInTheDocument();
      await act(async () => {
        resolveStale2(answer(node({ title: "STALE TURN" })));
      });
      expect(screen.getByRole("region", { name: "Node FRESH TURN" })).toBeInTheDocument();
      expect(screen.queryByText("STALE TURN")).toBeNull();
    });

    it("(k) does not let a slow periodic poll (> 1500ms) supersede itself before resolving", async () => {
      let resolveSlowPoll = (_next: GraphNodeAnswerVm) => {};
      const load = vi
        .fn<() => Promise<GraphNodeAnswerVm>>()
        .mockResolvedValueOnce(answer(node({ intents: [intent({})] })))
        .mockImplementationOnce(
          () =>
            new Promise<GraphNodeAnswerVm>((done) => {
              resolveSlowPoll = done;
            }),
        )
        .mockImplementation(() => new Promise<GraphNodeAnswerVm>(() => {}));

      render(<NodePanel load={load} loadKey="N1" />);
      await screen.findByText(/Waiting to sync/);
      expect(load).toHaveBeenCalledTimes(1);

      // First periodic poll starts after WAITING_POLL_MS (1500ms).
      await act(async () => {
        await vi.advanceTimersByTimeAsync(WAITING_POLL_MS + 10);
      });
      expect(load).toHaveBeenCalledTimes(2);

      // Poll takes 2000ms (> 1500ms): MUST NOT fire an overlapping 3rd poll or supersede it!
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
      expect(load).toHaveBeenCalledTimes(2);

      // Slow poll resolves with the finished intent: renders cleanly and stops polling.
      await act(async () => {
        resolveSlowPoll(
          answer(
            node({
              intents: [
                intent({ state: "accepted", resolved: true, tone: "saved", sentence: "Saved." }),
              ],
            }),
          ),
        );
      });
      expect(await screen.findByText("Saved.")).toBeInTheDocument();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(WAITING_POLL_MS * 3);
      });
      expect(load).toHaveBeenCalledTimes(2);
    });
  });
});
