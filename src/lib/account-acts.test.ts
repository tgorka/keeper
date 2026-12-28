/** What the acts of the accounts do where keeper answers late, refuses or does not answer (all-in-river E04-REQ-03). */
import { afterEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  signOut: vi.fn(async () => {}),
  noAnswer: async () => {
    throw new Error("no answer");
  },
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  incognitoGetAccount: ipc.noAnswer,
  dndGetGlobal: ipc.noAnswer,
  signOut: ipc.signOut,
}));

import { DO_NOT_DISTURB, incognitoAct, signOutAct } from "@/lib/account-acts";
import { accountDialogsStore } from "@/lib/stores/account-dialogs";
import { accountsStore } from "@/lib/stores/accounts";

const alice = {
  accountId: "a",
  userId: "@alice:example.org",
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
} as const;

afterEach(() => {
  accountsStore.getState().clear();
});

describe("the acts of an account", () => {
  it("say that its own incognito could not be read, for as by default is something else", async () => {
    await expect(incognitoAct(alice).read()).rejects.toThrow();
  });

  it("shows Do not disturb as off where it cannot be read, as the menu does", async () => {
    expect(await DO_NOT_DISTURB.read()).toBe(false);
  });

  it("asks before it signs out, and asks of nobody who is not here", () => {
    signOutAct(alice).run();
    expect(accountDialogsStore.getState().standing).toBeNull();
    accountsStore.getState().addAccount(alice);
    signOutAct(alice).run();
    expect(accountDialogsStore.getState().standing).toEqual({ what: "sign-out", accountId: "a" });
    expect(ipc.signOut).not.toHaveBeenCalled();
  });
});
