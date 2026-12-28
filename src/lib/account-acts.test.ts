/** What the acts of the accounts do where keeper answers late, refuses or does not answer (all-in-river E04-REQ-03). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  read: async (): Promise<boolean> => false,
  write: async (_on: boolean): Promise<void> => {},
  signOut: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  incognitoGetGlobal: () => ipc.read(),
  incognitoSetGlobal: (on: boolean) => ipc.write(on),
  dndGetGlobal: async () => {
    throw new Error("no answer");
  },
  signOut: ipc.signOut,
}));

import { DO_NOT_DISTURB, INCOGNITO_FOR_EVERYONE, signOutAct } from "@/lib/account-acts";
import { accountDialogsStore } from "@/lib/stores/account-dialogs";
import { accountsStore } from "@/lib/stores/accounts";
import { incognitoStore } from "@/lib/stores/incognito";

const on = () => incognitoStore.getState().global;
const refuse = async () => {
  throw new Error("not kept");
};

beforeEach(() => {
  ipc.read = async () => on();
  ipc.write = async () => {};
});
afterEach(() => {
  incognitoStore.getState().clear();
  accountsStore.getState().clear();
});

describe("incognito for everyone", () => {
  it("stays as it was last known where it cannot be read, and is never off by itself", async () => {
    incognitoStore.getState().applyGlobal(true);
    ipc.read = refuse;
    expect(await INCOGNITO_FOR_EVERYONE.read()).toBe(true);
    expect(on()).toBe(true);
  });

  it("is said at once when it is turned on, and off only once that was kept", async () => {
    let kept = () => {};
    ipc.write = () =>
      new Promise((done) => {
        kept = done;
      });
    const turning = INCOGNITO_FOR_EVERYONE.turn(true);
    expect(on()).toBe(true);
    kept();
    await turning;
    const back = INCOGNITO_FOR_EVERYONE.turn(false);
    expect(on()).toBe(true);
    kept();
    await back;
    expect(on()).toBe(false);
  });

  it("is what it was where the change was refused, and whoever pressed hears it", async () => {
    ipc.write = refuse;
    await expect(INCOGNITO_FOR_EVERYONE.turn(true)).rejects.toThrow();
    expect(on()).toBe(false);
    incognitoStore.getState().applyGlobal(true);
    await expect(INCOGNITO_FOR_EVERYONE.turn(false)).rejects.toThrow();
    expect(on()).toBe(true);
  });

  it("does not hear an answer that was asked before the press", async () => {
    let answer = (_on: boolean) => {};
    ipc.read = () =>
      new Promise((done) => {
        answer = done;
      });
    const reading = INCOGNITO_FOR_EVERYONE.read();
    await INCOGNITO_FOR_EVERYONE.turn(true);
    answer(false);
    expect(await reading).toBe(true);
    expect(on()).toBe(true);
  });
});

describe("the other acts", () => {
  it("shows Do not disturb as off where it cannot be read, as the menu does", async () => {
    expect(await DO_NOT_DISTURB.read()).toBe(false);
  });

  it("asks before it signs out, and asks of nobody who is not here", () => {
    const account = {
      accountId: "a",
      userId: "@alice:example.org",
      homeserverUrl: "https://matrix.example.org/",
      hueIndex: 0,
      provider: "password",
    } as const;
    signOutAct(account).run();
    expect(accountDialogsStore.getState().standing).toBeNull();
    accountsStore.getState().addAccount(account);
    signOutAct(account).run();
    expect(accountDialogsStore.getState().standing).toEqual({ what: "sign-out", accountId: "a" });
    expect(ipc.signOut).not.toHaveBeenCalled();
  });
});
