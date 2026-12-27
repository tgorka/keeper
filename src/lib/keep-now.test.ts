import { afterEach, describe, expect, it, vi } from "vitest";

const shell = vi.hoisted(() => ({
  android: {} as object | null,
  keep: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/client", () => ({ choicesKeep: shell.keep }));
vi.mock("@/lib/stores/platform", () => ({
  get ANDROID_FACTS() {
    return shell.android;
  },
}));
vi.mock("@/lib/failure", () => ({ logFailure: () => () => {} }));

const { keepNow } = await import("./keep-now");
const { setPenOnly } = await import("./pen-only");
const settled = () => new Promise((done) => setTimeout(done, 0));

afterEach(async () => {
  await settled();
  shell.android = {};
  shell.keep.mockReset().mockResolvedValue(undefined);
});

describe("keeping a choice at once", () => {
  it("has Pen only on the disk before keeper can be ended, and asks for nothing where nothing changed", () => {
    setPenOnly(true, "mia");
    expect(document.cookie).toContain("penOnly%22%3Atrue");
    expect(shell.keep).toHaveBeenCalledTimes(1);
    setPenOnly(true, "mia");
    expect(shell.keep).toHaveBeenCalledTimes(1);
  });

  it("writes what came meanwhile once more, however much it was", async () => {
    let done = () => {};
    shell.keep.mockImplementationOnce(() => new Promise((end) => (done = () => end(undefined))));
    for (let i = 0; i < 4; i += 1) keepNow();
    expect(shell.keep).toHaveBeenCalledTimes(1);
    done();
    await settled();
    expect(shell.keep).toHaveBeenCalledTimes(2);
  });

  it("goes on after one that failed, and is nothing off Android", async () => {
    shell.keep.mockRejectedValueOnce(new Error("no disk"));
    keepNow();
    await settled();
    keepNow();
    expect(shell.keep).toHaveBeenCalledTimes(2);
    await settled();
    shell.android = null;
    keepNow();
    expect(shell.keep).toHaveBeenCalledTimes(2);
  });
});
