/**
 * FR-267 — the notes half of the search surface.
 */
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { NoteSearchHitVm } from "@/lib/ipc/client";

interface HookResult<T> {
  hits: T[];
  running: boolean;
  error: string | null;
}

const notesResult: HookResult<NoteSearchHitVm> = { hits: [], running: false, error: null };
const notesArgs = vi.fn<(vaultId: string | null, query: string) => void>();

vi.mock("@/hooks/use-notes-search", () => ({
  useNotesSearch: (vaultId: string | null, query: string) => {
    notesArgs(vaultId, query);
    return notesResult;
  },
}));

import {
  DOCUMENT_SEARCH_ROW_TESTID,
  DocumentSearchPanel,
} from "@/components/search/document-search-panel";
import { notesVaultsStore } from "@/lib/stores/notes-vaults";
import { activePanel, panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { primaryViewStore } from "@/lib/stores/primary-view";

function opened() {
  return activePanel(panelsStore.getState()).target;
}

function noteHit(p: Partial<NoteSearchHitVm> = {}): NoteSearchHitVm {
  return {
    id: p.id ?? "n1",
    path: p.path ?? "ideas/plan.md",
    title: p.title ?? "The plan",
    line: p.line ?? 4,
    snippet: p.snippet ?? "the plan is simple",
  };
}

beforeEach(() => {
  notesResult.hits = [];
  notesResult.running = false;
  notesResult.error = null;
  notesArgs.mockReset();
  notesVaultsStore.setState({ activeVaultId: "v1" });
  primaryViewStore.setState({ view: "inbox" });
  resetPanelsStoreForTest();
});

afterEach(() => {
  notesVaultsStore.setState({ activeVaultId: null });
  primaryViewStore.setState({ view: "inbox" });
});

describe("DocumentSearchPanel", () => {
  it("scans the active vault", () => {
    render(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    expect(notesArgs).toHaveBeenLastCalledWith("v1", "");
  });

  it("passes the typed query to the active source", () => {
    render(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("Search query"), { target: { value: "plan" } });
    expect(notesArgs).toHaveBeenLastCalledWith("v1", "plan");
  });

  it("opens a note hit in the notes view and closes the surface", () => {
    notesResult.hits = [noteHit()];
    const onClose = vi.fn();
    render(<DocumentSearchPanel source="notes" active onClose={onClose} />);
    fireEvent.click(screen.getByTestId(`${DOCUMENT_SEARCH_ROW_TESTID}-0`));
    expect(primaryViewStore.getState().view).toBe("notes");
    expect(opened()).toEqual({ kind: "note", vaultId: "v1", noteId: "n1" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("tints the query inside the snippet", () => {
    notesResult.hits = [noteHit({ snippet: "the plan is simple" })];
    render(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("Search query"), { target: { value: "plan" } });
    const marks = document.querySelectorAll("mark");
    expect(marks).toHaveLength(1);
    expect(marks[0]?.textContent).toBe("plan");
  });

  it("names the missing scope rather than showing an empty list", () => {
    notesVaultsStore.setState({ activeVaultId: null });
    render(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    expect(screen.getByText(/No vault is open/)).toBeInTheDocument();
  });

  it("reports a failed scan", () => {
    notesResult.error = "vault vanished";
    render(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    expect(screen.getByRole("alert")).toHaveTextContent("vault vanished");
  });

  it("says it is searching, then says nothing matched", () => {
    notesResult.running = true;
    const { rerender } = render(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("Search query"), { target: { value: "plan" } });
    expect(screen.getByText("Searching…")).toBeInTheDocument();

    notesResult.running = false;
    rerender(<DocumentSearchPanel source="notes" active onClose={vi.fn()} />);
    expect(screen.getByText("No matches in this vault.")).toBeInTheDocument();
  });

  it("does not scan while the surface is closed", () => {
    render(<DocumentSearchPanel source="notes" active={false} onClose={vi.fn()} />);
    expect(notesArgs).toHaveBeenLastCalledWith(null, "");
  });
});
