/** The default for every chat as it is said: on or off only once Rust says that (all-in-river E04-REQ-03). */
import { beforeEach, describe, expect, it, vi } from "vitest";

/** As `registry.rs`: a write is kept, and a read answers what a settings file decides where one does. */
const rust = vi.hoisted(() => ({
  kept: false,
  file: null as boolean | null,
  read: async (): Promise<boolean> => false,
  write: async (_on: boolean): Promise<void> => {},
  chat: async (): Promise<unknown> => null,
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  incognitoGetGlobal: () => rust.read(),
  incognitoSetGlobal: (on: boolean) => rust.write(on),
  incognitoGet: () => rust.chat(),
}));

import { dispatchPaletteAction } from "@/components/command-palette/actions";
import {
  incognitoStore,
  readIncognitoDefault,
  refreshIncognito,
  turnIncognitoDefault,
} from "@/lib/stores/incognito";

const said = () => incognitoStore.getState().global;
const refuse = async () => {
  throw new Error("not kept");
};
const answers = async () => rust.file ?? rust.kept;
const keeps = async (on: boolean) => {
  rust.kept = on;
};
/** A write that ends when it is told to, one way or the other. */
const slow = () => {
  let end = (_how: "kept" | "refused") => {};
  const write = (on: boolean) =>
    new Promise<void>((yes, no) => {
      end = (how) => {
        if (how === "refused") return no(new Error("not kept"));
        rust.kept = on;
        yes();
      };
    });
  return { write, end: (how: "kept" | "refused") => end(how) };
};
/** Turned, by a write that is still on its way. */
const turning = (on: boolean) => {
  const { write, end } = slow();
  rust.write = write;
  const done = turnIncognitoDefault(on).then(
    () => "kept",
    () => "refused",
  );
  return { done, end };
};
/** Everything the store ever said, for a wrong word is heard at once. */
const listen = () => {
  const words: boolean[] = [];
  const stop = incognitoStore.subscribe(({ global }, before) => {
    if (global !== before.global) words.push(global);
  });
  return { words, stop };
};

beforeEach(() => {
  Object.assign(rust, { kept: false, file: null, read: answers, write: keeps });
  incognitoStore.getState().clear();
});

describe("incognito by default", () => {
  it("is said to be on, and to be off, only once that is kept", async () => {
    const on = turning(true);
    await readIncognitoDefault();
    expect(said()).toBe(false);
    on.end("kept");
    await on.done;
    expect(said()).toBe(true);
    const off = turning(false);
    expect(said()).toBe(true);
    off.end("kept");
    await off.done;
    expect(said()).toBe(false);
  });

  it("is what it was where the change was refused, was never said to be another, and whoever pressed hears it", async () => {
    rust.write = refuse;
    const { words, stop } = listen();
    await expect(turnIncognitoDefault(true)).rejects.toThrow();
    expect(said()).toBe(false);
    expect(words).toEqual([]);
    stop();
  });

  it.each([
    ["on and off, both refused", false, [true, false], ["refused", "refused"], false],
    ["on, and off refused", false, [true, false], ["kept", "refused"], true],
    ["off, and on refused", true, [false, true], ["kept", "refused"], false],
    ["off refused, and on", true, [false, true], ["refused", "kept"], true],
  ] as const)("ends on what is kept after two quick presses: %s", async (_, before, presses, ends, after) => {
    rust.kept = before;
    await readIncognitoDefault();
    const [first, second] = presses.map(turning);
    first.end(ends[0]);
    await first.done;
    second.end(ends[1]);
    await second.done;
    expect(rust.kept).toBe(after);
    expect(said()).toBe(after);
  });

  it("does not hear an answer that was asked before the press, or while it was on its way", async () => {
    const answered: ((on: boolean) => void)[] = [];
    rust.read = () => new Promise((done) => answered.push(done));
    const before = readIncognitoDefault();
    const press = turning(true);
    const meanwhile = readIncognitoDefault();
    rust.read = answers;
    press.end("kept");
    await press.done;
    for (const answer of answered) answer(false);
    await Promise.all([before, meanwhile]);
    expect(said()).toBe(true);
  });

  it("does not go back by what an open chat had asked before the press", async () => {
    rust.kept = true;
    await readIncognitoDefault();
    const chat = (global: boolean) => ({
      effective: global,
      source: "global",
      global,
      account: null,
      chat: null,
    });
    let answer = (_vm: unknown) => {};
    rust.chat = () =>
      new Promise((done) => {
        answer = done;
      });
    const asking = refreshIncognito("a", "!r");
    const { words, stop } = listen();
    await turnIncognitoDefault(false);
    answer(chat(true));
    await asking;
    expect(words).toEqual([false]);
    // Asked after it, it is the chat's to say again: another device may have turned it.
    rust.chat = async () => chat(true);
    await refreshIncognito("a", "!r");
    expect(said()).toBe(true);
    stop();
  });

  it("says what a settings file decides, whatever is written, also from the palette", async () => {
    rust.file = false;
    const { words, stop } = listen();
    await turnIncognitoDefault(true);
    await dispatchPaletteAction("toggle-incognito-global", null);
    expect(rust.kept).toBe(true);
    expect(said()).toBe(false);
    // Not for a moment: it would be heard.
    expect(words).toEqual([]);
    stop();
  });

  it("is turned by the palette from what is kept, and the open chat reads its own anew", async () => {
    rust.kept = true;
    const { policyVersion } = incognitoStore.getState();
    await dispatchPaletteAction("toggle-incognito-global", null);
    expect(rust.kept).toBe(false);
    expect(said()).toBe(false);
    expect(incognitoStore.getState().policyVersion).toBe(policyVersion + 1);
  });

  it("stays as it was last known where it cannot be read, and is never off by itself", async () => {
    rust.kept = true;
    await readIncognitoDefault();
    rust.read = refuse;
    await readIncognitoDefault();
    expect(said()).toBe(true);
    // What was kept is known all the same.
    await turnIncognitoDefault(false);
    expect(said()).toBe(false);
    rust.write = refuse;
    await expect(turnIncognitoDefault(true)).rejects.toThrow();
    expect(said()).toBe(false);
  });
});
