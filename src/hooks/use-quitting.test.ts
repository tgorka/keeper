/** The names of files with unsaved text go to Rust, which asks before a quit discards it. */
import { act, renderHook } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { useQuitting } from "@/hooks/use-quitting";
import { windowUnsavedFilesSet } from "@/lib/ipc/client";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";

vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowUnsavedFilesSet: vi.fn(async () => {}),
}));

beforeEach(resetLeafDraftsForTest);

it("names each file once, and says when none is left", () => {
  const { setDraft, clearDraft } = leafDraftsStore.getState();
  const file = { domain: "alpha", entryId: "e", nodeId: "n", name: "a.md", baseText: "" };
  const { unmount } = renderHook(() => useQuitting());
  act(() => setDraft({ ...file, draft: "w" }));
  act(() => setDraft({ ...file, draft: "wo" }));
  act(() => clearDraft("alpha", "e"));
  unmount();
  act(() => setDraft({ ...file, draft: "later" }));
  expect(vi.mocked(windowUnsavedFilesSet).mock.calls).toEqual([[["a.md"]], [[]]]);
});
