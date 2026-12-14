import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { EntryNodeButton } from "./entry-node-button";

const graphNodeOfEntry = vi.fn();

vi.mock("@/lib/ipc/client", () => ({
  graphNodeOfEntry: (domain: string, entryId: string) => graphNodeOfEntry(domain, entryId),
  graphEdit: vi.fn(),
  graphSuggest: vi.fn(),
  graphIntentDismiss: vi.fn(),
}));

beforeEach(() => {
  graphNodeOfEntry.mockReset();
  graphNodeOfEntry.mockResolvedValue({
    domain: "tgdrive",
    node: null,
    sentence: "This item has no node in the graph yet.",
    createForEntry: "E1",
    createTitle: "plan.md",
    archivedNode: null,
    queueSentence: null,
  });
});

describe("a Files entry's node button", () => {
  it("offers to create a node for an entry without one, read only when opened", async () => {
    render(<EntryNodeButton domain="tgdrive" entryId="E1" node={null} />);
    expect(graphNodeOfEntry).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Create node" }));
    await waitFor(() => expect(graphNodeOfEntry).toHaveBeenCalledWith("tgdrive", "E1"));
    expect(await screen.findByText("This item has no node in the graph yet.")).toBeInTheDocument();
  });

  it("names the entry's node when it has one", () => {
    render(
      <EntryNodeButton
        domain="tgdrive"
        entryId="E1"
        node={{
          id: "N1",
          kind: "Resource",
          title: "plan.md",
          lifecycle: "active",
          titleGenerated: false,
        }}
      />,
    );
    expect(screen.getByRole("button", { name: "Node plan.md" })).toBeInTheDocument();
  });
});
