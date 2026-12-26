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
  expect(vi.mocked(windowReportEdits).mock.lastCall).toEqual([1, 0, ["comments"]]);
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
    [0, 0, []],
    [1, 0, ["comments"]],
    [1, 0, []],
    [1, 1, ["session"]],
    [0, 1, ["session"]],
    [0, 0, []],
  ]);
  unmount();
});

it("retries a lost report once and stops on unmount", async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.useFakeTimers();
  const send = vi.mocked(windowReportEdits).mockClear().mockRejectedValue(new Error("unavailable"));
  try {
    const { unmount } = renderHook(useCloseReport);
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(send).toHaveBeenCalledTimes(1);
    await act(() => vi.advanceTimersByTimeAsync(2000));
    expect(send).toHaveBeenCalledTimes(2);
    unmount();
    const other = renderHook(useCloseReport);
    await act(() => vi.advanceTimersByTimeAsync(1));
    other.unmount();
    await act(() => vi.advanceTimersByTimeAsync(2000));
    expect(send).toHaveBeenCalledTimes(3);
  } finally {
    send.mockResolvedValue(undefined);
    vi.useRealTimers();
  }
});

it("leaves peer-only live text out until this person writes", async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  const send = vi.mocked(windowReportEdits).mockClear();
  const draft = {
    domain: "test",
    entryId: "row",
    nodeId: "n",
    name: "private",
    draft: "remote",
    baseText: "",
  };
  const store = leafDraftsStore.getState();
  store.setDraft({ ...draft, others: true });
  const { unmount } = renderHook(useCloseReport);
  await act(async () => {});
  expect(send.mock.lastCall).toEqual([0, 0, []]);
  await act(async () => store.setDraft({ ...draft, draft: "local", others: false }));
  expect(send.mock.lastCall).toEqual([1, 0, []]);
  unmount();
});
