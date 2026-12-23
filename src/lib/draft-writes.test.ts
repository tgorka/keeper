/** A chat's writes keep their order, one under way at a time, and only the newest that waits is made. */
import { beforeEach, expect, it, vi } from "vitest";
import { clearDraft, draftsWritten, keepDraft, loadDraft, saveDraft } from "@/lib/draft-writes";

const core = vi.hoisted(() => {
  const asked: { said: string; ends: (fails?: Error) => void }[] = [];
  const ask = (name: string) => (_account: string, room: string, body?: string) =>
    new Promise<void>((ok, no) => {
      const said = [name, room, body].filter((part) => part !== undefined).join(" ");
      asked.push({ said, ends: (fails) => (fails === undefined ? ok() : no(fails)) });
    });
  return { asked, ask };
});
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
  void clearDraft("a", "r");
  await Promise.all([expect(fails).rejects.toThrow("locked"), ends(0, new Error("locked"))]);
  expect(said()).toEqual(["save r on its way", "clear r"]);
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
