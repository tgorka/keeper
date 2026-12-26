/** keeper ends: what waits in a page is written, and what nobody saved is handed over where nobody is asked. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { writesWhenAsked } from "@/lib/draft-writes";
import { windowEndFollow, windowEndKeep, windowEndSaid } from "@/lib/ipc/client";
import type { EndingVm } from "@/lib/ipc/gen/EndingVm";
import { followEnd } from "@/lib/last-words";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";

vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowEndFollow: vi.fn(),
  windowEndKeep: vi.fn(async () => {}),
  windowEndSaid: vi.fn(async () => {}),
}));

let say: (word: EndingVm) => void;
const settle = () => vi.advanceTimersByTimeAsync(0);
const draft = { domain: "alpha", entryId: "e", nodeId: "n", name: "a.md", baseText: "before" };

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  resetLeafDraftsForTest();
  vi.mocked(windowEndFollow).mockImplementation(async (hears) => {
    say = hears;
    return 7;
  });
});
afterEach(() => {
  vi.useRealTimers();
});

it("says that it is done once all is written, and a slow note keeps no text from the disk", async () => {
  const stop = followEnd();
  let saved = () => {};
  const forget = writesWhenAsked(() => new Promise<void>((done) => (saved = done)));
  const { setDraft } = leafDraftsStore.getState();
  setDraft({ ...draft, draft: "mine" });
  setDraft({ ...draft, entryId: "live", draft: "theirs", others: true });
  say({ page: 7, token: 1, keep: true });
  await settle();
  // What others wrote live is in the file's own document.
  const { name, domain, entryId, nodeId, baseText } = draft;
  const mine = { domain, entryId, nodeId, name, baseText, text: "mine" };
  expect(windowEndKeep).toHaveBeenCalledWith(7, 1, [mine]);
  expect(windowEndSaid).not.toHaveBeenCalled();
  saved();
  await settle();
  expect(windowEndSaid).toHaveBeenCalledWith(7, 1);
  forget();
  stop();
});

it("hands nothing over where a person is asked, and is done where a write fails", async () => {
  const stop = followEnd();
  const forget = writesWhenAsked(() => Promise.reject(new Error("no")));
  leafDraftsStore.getState().setDraft({ ...draft, draft: "mine" });
  say({ page: 7, token: 2, keep: false });
  await settle();
  expect(windowEndKeep).not.toHaveBeenCalled();
  expect(windowEndSaid).toHaveBeenCalledWith(7, 2);
  forget();
  stop();
  say({ page: 7, token: 3, keep: true });
  await settle();
  expect(windowEndSaid).toHaveBeenCalledTimes(1);
});

it("asks to be told again where nothing answered", async () => {
  vi.mocked(windowEndFollow).mockRejectedValueOnce(new Error("no"));
  const stop = followEnd();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(windowEndFollow).toHaveBeenCalledTimes(2);
  stop();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(windowEndFollow).toHaveBeenCalledTimes(2);
});
