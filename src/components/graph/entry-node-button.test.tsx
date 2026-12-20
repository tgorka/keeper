import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";
import { filesTargetStore } from "@/lib/stores/files-target";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { EntryNodeButton } from "./entry-node-button";

const graphNodeOfEntry = vi.fn();

vi.mock("@/lib/ipc/client", () => ({
  graphNodeOfEntry: (domain: string, entryId: string) => graphNodeOfEntry(domain, entryId),
  graphEdit: vi.fn(),
  graphSuggest: vi.fn(),
  graphIntentDismiss: vi.fn(),
  graphDomains: vi.fn(),
}));

const NO_NODE: GraphNodeAnswerVm = {
  domain: "tgdrive",
  node: null,
  sentence: "This item has no node in the graph yet.",
  createForEntry: "E1",
  createTitle: "plan.md",
  archivedNode: null,
  queueSentence: null,
};

const MARK: NodeMark = {
  id: "N1",
  kind: "Resource",
  title: "Q4 report.md",
  lifecycle: "active",
  titleGenerated: false,
};

/** The node of entry E1, bound to `reports/Q4 report.md` of drive tgdrive. */
function bound(): GraphNodeAnswerVm {
  return {
    ...NO_NODE,
    sentence: null,
    createForEntry: null,
    createTitle: null,
    node: {
      domain: "tgdrive",
      id: "N1",
      kind: "Resource",
      title: "Q4 report.md",
      description: null,
      titleGenerated: false,
      descriptionGenerated: false,
      lifecycle: "active",
      revision: "3",
      editable: true,
      readOnlyReason: null,
      pending: false,
      mergedInto: null,
      properties: [],
      tags: [],
      connections: [],
      connectionsSentence: null,
      files: [
        {
          entryId: "E1",
          place: "tgdrive/reports/Q4 report.md",
          drive: "tgdrive",
          path: "reports/Q4 report.md",
          folder: "reports",
        },
      ],
      intents: [],
    },
  };
}

beforeEach(() => {
  graphNodeOfEntry.mockReset();
  graphNodeOfEntry.mockResolvedValue(NO_NODE);
  filesTargetStore.setState({ target: null });
  primaryViewStore.setState({ view: "graph" });
});

describe("a Files entry's node button", () => {
  it("offers to create a node for an entry without one on a writable drive", async () => {
    render(<EntryNodeButton domain="tgdrive" entryId="E1" node={null} held writable />);
    expect(graphNodeOfEntry).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Create node" }));
    await waitFor(() => expect(graphNodeOfEntry).toHaveBeenCalledWith("tgdrive", "E1"));
    expect(await screen.findByText("This item has no node in the graph yet.")).toBeInTheDocument();
  });

  it("offers nothing for an entry without a node on a read-only drive", () => {
    render(<EntryNodeButton domain="tgdrive" entryId="E1" node={null} held writable={false} />);
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("offers nothing where this device does not hold the domain's graph", () => {
    render(<EntryNodeButton domain="tgdrive" entryId="E1" node={MARK} held={false} writable />);
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("opens an entry's node on a read-only drive, and Open in Files goes to its folder", async () => {
    graphNodeOfEntry.mockResolvedValue(bound());
    render(<EntryNodeButton domain="tgdrive" entryId="E1" node={MARK} held writable={false} />);
    fireEvent.click(screen.getByRole("button", { name: "Node Q4 report.md" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Open in Files: tgdrive/reports/Q4 report.md" }),
    );
    expect(filesTargetStore.getState().target).toMatchObject({
      domain: "tgdrive",
      drive: "tgdrive",
      folder: "reports",
      entryId: "E1",
    });
    expect(primaryViewStore.getState().view).toBe("files");
    // The dialog closes: the browser behind it shows the entry.
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});
