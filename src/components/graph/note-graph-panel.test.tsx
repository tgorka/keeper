import { render, renderHook, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import { NoteGraphPanel, useNoteGraph } from "./note-graph-panel";

const graphNodeOfNote = vi.fn<(v: string, n: string) => Promise<GraphNodeAnswerVm | null>>();
const graphNeighbourhood = vi.fn();

vi.mock("@/lib/ipc/client", () => ({
  graphNodeOfNote: (v: string, n: string) => graphNodeOfNote(v, n),
  graphNeighbourhood: (...args: unknown[]) => graphNeighbourhood(...args),
  graphEdit: vi.fn(),
  graphSuggest: vi.fn(async () => ({
    nodes: [],
    tags: [],
    relations: [],
    propertyKeys: [],
    preview: null,
    canCreate: false,
  })),
  graphIntentDismiss: vi.fn(),
}));

const onDrive: GraphNodeAnswerVm = {
  domain: "tgdrive",
  node: {
    domain: "tgdrive",
    id: "N1",
    kind: "Resource",
    title: "Weekly review.md",
    description: null,
    titleGenerated: false,
    descriptionGenerated: false,
    lifecycle: "active",
    mergedInto: null,
    revision: "1",
    pending: false,
    properties: [],
    tags: [{ text: "review", label: null, pending: null }],
    connections: [],
    connectionsSentence: null,
    files: [],
    intents: [],
    editable: true,
    readOnlyReason: null,
  },
  sentence: null,
  createForEntry: null,
  createTitle: null,
  archivedNode: null,
  queueSentence: null,
};

beforeEach(() => {
  graphNodeOfNote.mockReset();
  graphNeighbourhood.mockReset();
  graphNeighbourhood.mockResolvedValue({
    domain: "tgdrive",
    focus: "N1",
    depth: 1,
    nodes: [
      {
        node: {
          id: "N1",
          kind: "Resource",
          title: "Weekly review.md",
          lifecycle: "active",
          pending: false,
        },
        depth: 0,
      },
    ],
    edges: [],
    truncated: false,
    sentence: null,
    kinds: ["Resource"],
  });
});

describe("a note's Graph tab", () => {
  it("exists for a note on a drive and not for a git vault's note", async () => {
    graphNodeOfNote.mockResolvedValueOnce(onDrive).mockResolvedValueOnce(null);
    const drive = renderHook(() => useNoteGraph("files-ab", "note1"));
    await waitFor(() => expect(drive.result.current).toBe(true));
    const git = renderHook(() => useNoteGraph("p1", "note2"));
    await waitFor(() => expect(git.result.current).toBe(false));
  });

  it("has no tab where the graph is not part of the build", async () => {
    graphNodeOfNote.mockRejectedValue({ code: "unsupported", message: "no graph" });
    const { result } = renderHook(() => useNoteGraph("files-ab", "note1"));
    await waitFor(() => expect(result.current).toBe(false));
  });

  it("shows the note's node with its tags, editable", async () => {
    graphNodeOfNote.mockResolvedValue(onDrive);
    render(<NoteGraphPanel vaultId="files-ab" noteId="note1" />);
    expect(await screen.findByRole("heading", { name: "Weekly review.md" })).toBeInTheDocument();
    expect(screen.getByText("review")).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Add tag" })).toBeInTheDocument();
  });
});
