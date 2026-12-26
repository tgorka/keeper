import { act, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { windowReportEdits } from "@/lib/ipc/client";
import { dropDraft, keepDraft } from "@/lib/kept-drafts";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { useCloseReport } from "./use-close-report";

vi.mock("@/lib/ipc/client", () => ({ windowReportEdits: vi.fn(async () => {}) }));

afterEach(() => {
  resetLeafDraftsForTest();
  vi.unstubAllGlobals();
});

it("reports counts only, including comments, without repeating an unchanged count", async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  const { unmount } = renderHook(useCloseReport);
  const store = leafDraftsStore.getState();
  const file = { domain: "private", entryId: "a", nodeId: "node" };
  const draft = { key: "session", text: "private" };
  await act(async () => {
    store.setComments({
      ...file,
      items: [
        {
          id: "one",
          fileLink: "private",
          fileName: "private",
          quote: "private",
          note: "private",
          anchor: { kind: "line", line: 1 },
        },
      ],
    });
  });
  expect(vi.mocked(windowReportEdits).mock.lastCall).toEqual([1, 0]);
  await act(async () => {
    store.setDraft({ ...file, name: "private", draft: "first", baseText: "" });
    store.setDraft({ ...file, name: "private", draft: "second", baseText: "" });
    store.clearComments(file.domain, file.entryId);
    await Promise.resolve();
    keepDraft(draft);
    await Promise.resolve();
    store.clearDraft(file.domain, file.entryId);
    await Promise.resolve();
    dropDraft(draft.key, draft.text);
  });
  expect(vi.mocked(windowReportEdits).mock.calls).toEqual([
    [0, 0],
    [1, 0],
    [1, 1],
    [0, 1],
    [0, 0],
  ]);
  unmount();
});
