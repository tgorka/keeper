/** A chat's writes keep their order, one under way at a time, and only the newest that waits is made. */
import { beforeEach, expect, it, vi } from "vitest";
import { reportFrontendError } from "@/lib/crash-report";
import {
  clearDraft,
  draftsWritten,
  failedChatDrafts,
  failedDraftNames,
  followDraftWrites,
  followFailedChatDrafts,
  hasActiveChatWrites,
  isKeptAs,
  keepDraft,
  loadDraft,
  replaceDraft,
  resetDraftWritesForTest,
  saveDraft,
  writeAllNow,
  writesWhenAsked,
} from "@/lib/draft-writes";

const core = vi.hoisted(() => {
  const asked: { said: string; ends: (fails?: Error) => void }[] = [];
  const ask = (name: string) => (_account: string, room: string, body?: string | string[]) =>
    new Promise<null>((ok, no) => {
      const said = [name, room, body].filter((part) => part !== undefined).join(" ");
      asked.push({ said, ends: (fails) => (fails === undefined ? ok(null) : no(fails)) });
    });
  return { asked, ask };
});
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/ipc/client", () => ({
  saveDraft: core.ask("save"),
  keepDraft: core.ask("keep"),
  clearDraft: core.ask("clear"),
  loadDraft: core.ask("load"),
}));

const said = () => core.asked.map((one) => one.said);
/** Write `n` ends, and whoever waited for it goes on. */
async function ends(n: number, fails?: Error) {
  core.asked[n]?.ends(fails);
  await new Promise((ok) => setTimeout(ok));
}

beforeEach(async () => {
  for (const { ends } of core.asked) ends();
  await draftsWritten();
  resetDraftWritesForTest();
  core.asked.length = 0;
});

it("writes at once, then only the newest that was asked for meanwhile", async () => {
  const first = saveDraft("a", "r", "h");
  expect(said()).toEqual(["save r h"]);
  const waits = [saveDraft("a", "r", "he"), saveDraft("a", "r", "hel")];
  // Another chat waits for none of it.
  void saveDraft("a", "other", "x");
  expect(said()).toEqual(["save r h", "save other x"]);
  await ends(0);
  await first;
  expect(said()).toEqual(["save r h", "save other x", "save r hel"]);
  await ends(2);
  await Promise.all(waits);
  void saveDraft("a", "r", "hell");
  expect(said().slice(-1)[0]).toBe("save r hell");
});

it("writes nothing older after a message was sent, and goes on after a failure", async () => {
  const fails = saveDraft("a", "r", "on its way");
  void saveDraft("a", "r", "on its way!");
  void clearDraft("a", "r", ["on its way", "on its way!"]);
  await Promise.all([expect(fails).rejects.toThrow("locked"), ends(0, new Error("locked"))]);
  expect(said()).toEqual(["save r on its way", "clear r on its way,on its way!"]);
});

it("goes on after a write that could not even be begun", async () => {
  void saveDraft("a", "r", "h");
  const breaks = keepDraft("a", "r", {
    toString: () => {
      throw new Error("not begun");
    },
  } as unknown as string);
  await Promise.all([expect(breaks).rejects.toThrow("not begun"), ends(0)]);
  void saveDraft("a", "r", "he");
  expect(said()).toEqual(["save r h", "save r he"]);
});

it("keeps what stood in a chat after the write under way, unless a newer one waits", async () => {
  void saveDraft("a", "r", "this");
  void keepDraft("a", "r", "this");
  await ends(0);
  expect(said()).toEqual(["save r this", "keep r this"]);
  void saveDraft("a", "r", "this one");
  void keepDraft("a", "r", "this one");
  await ends(1);
  expect(said().slice(2)).toEqual(["save r this one"]);
});

it("reads a chat after what waits to be written there, and says when all is", async () => {
  void saveDraft("a", "r", "h");
  void saveDraft("a", "r", "he");
  void loadDraft("a", "r");
  const all = vi.fn();
  void draftsWritten().then(all);
  await ends(0);
  expect(said()).toEqual(["save r h", "save r he"]);
  expect(all).not.toHaveBeenCalled();
  await ends(1);
  expect(said().slice(-1)[0]).toBe("load r");
  expect(all).toHaveBeenCalled();
});

it("reads a chat after a write of several steps, though it began, and says as each begins", async () => {
  const begins = vi.fn(() => expect(hasActiveChatWrites()).toBe(true));
  const stop = followDraftWrites(begins);
  const written = replaceDraft("a", "r", "mine", ["theirs"], { orNone: true });
  expect(begins).toHaveBeenCalledTimes(1);
  void loadDraft("a", "r");
  expect(said()).toEqual(["load r"]);
  // Nothing stands there any more.
  await ends(0);
  expect(said()).toEqual(["load r", "save r mine"]);
  await ends(1);
  // Only now does whoever opened the chat read it.
  expect(said()).toEqual(["load r", "save r mine", "load r"]);
  stop();
  void written;
});

it("knows a text by what Rust keeps of a long one", () => {
  const long = "x".repeat(20_000);
  const row = `${long.slice(0, 16_384)}\n\n[keeper: clipped]`;
  expect([isKeptAs(row, long), isKeptAs(long, long), isKeptAs("other", long)]).toEqual([
    true,
    true,
    false,
  ]);
  expect([isKeptAs("abc", "ab"), isKeptAs("ab", null)]).toEqual([false, false]);
});

it("has every composer write what it waits with, until that one goes", () => {
  const [one, other] = [vi.fn(), vi.fn()];
  const gone = writesWhenAsked(one, () => []);
  writesWhenAsked(other, () => []);
  writeAllNow();
  gone();
  writeAllNow("lock");
  expect([one.mock.calls.length, other.mock.calls.length]).toEqual([1, 2]);
  expect(one).toHaveBeenCalledWith("quit");
  expect(other).toHaveBeenLastCalledWith("lock");
});

it("says whether every one of them has all of it kept, and calls them all in the same task", async () => {
  const asked: string[] = [];
  const writer = (name: string, answer: () => unknown) =>
    writesWhenAsked(
      () => {
        asked.push(name);
        return answer();
      },
      () => [],
    );
  const quiet = [writer("nothing", () => undefined), writer("later", async () => 3)];
  await expect(writeAllNow()).resolves.toBe(true);
  asked.length = 0;
  for (const refuses of [
    () => false,
    async () => false,
    async () => Promise.reject(new Error("the disk is full")),
    () => {
      throw new Error("the disk is full");
    },
  ]) {
    const stop = writer("refuses", refuses);
    const after = writer("after", () => true);
    const all = writeAllNow("lock");
    expect(asked.splice(0)).toEqual(["nothing", "later", "refuses", "after"]);
    await expect(all).resolves.toBe(false);
    stop();
    after();
  }
  expect(reportFrontendError).toHaveBeenCalled();
  await expect(writeAllNow()).resolves.toBe(true);
  for (const stop of quiet) stop();
});

it("tracks failed chat draft names, distinguishable room defaults, and change listeners until recovery", async () => {
  const onChange = vi.fn();
  const stop = followFailedChatDrafts(onChange);
  const failedNamed = saveDraft("a", "r-fail", "unsaved reply", "Chat: General");
  await Promise.all([expect(failedNamed).rejects.toThrow("full"), ends(0, new Error("full"))]);
  const failedDefault = saveDraft("a", "r-other", "second room");
  await Promise.all([expect(failedDefault).rejects.toThrow("rofs"), ends(1, new Error("rofs"))]);

  expect(failedDraftNames()).toEqual(["Chat: General", "Chat draft (r-other)"]);
  expect(failedChatDrafts()).toEqual([
    { id: "chat:a\u0000r-fail", name: "Chat: General", reason: "full" },
    { id: "chat:a\u0000r-other", name: "Chat draft (r-other)", reason: "rofs" },
  ]);
  expect(onChange).toHaveBeenCalledTimes(2);

  const retriedNamed = saveDraft("a", "r-fail", "unsaved reply", "Chat: General");
  // Persistent failure stays visible while retry is still in flight (cleared only on success).
  expect(failedChatDrafts()).toEqual([
    { id: "chat:a\u0000r-fail", name: "Chat: General", reason: "full" },
    { id: "chat:a\u0000r-other", name: "Chat draft (r-other)", reason: "rofs" },
  ]);
  expect(onChange).toHaveBeenCalledTimes(2);
  await ends(2);
  await retriedNamed;
  expect(failedChatDrafts()).toEqual([
    { id: "chat:a\u0000r-other", name: "Chat draft (r-other)", reason: "rofs" },
  ]);
  expect(onChange).toHaveBeenCalledTimes(3);
  const retriedDefault = saveDraft("a", "r-other", "second room");
  await ends(3);
  await retriedDefault;
  expect(failedDraftNames()).toEqual([]);
  expect(failedChatDrafts()).toEqual([]);
  expect(onChange).toHaveBeenCalledTimes(4);
  stop();
});
