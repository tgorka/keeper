/** The questions about an account, without the menu that used to hold them (all-in-river E04-REQ-03). What each says is `account-footer.test.tsx`. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountVm } from "@/lib/ipc/client";

const signOut = vi.fn(async (_accountId: string, _options?: { deleteArchive?: boolean }) => {});
vi.mock("@/hooks/use-sign-out", () => ({ useSignOut: () => signOut }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  encryptionPosture: async () => false,
  accountShare: async () => ({ link: "keeper://setup?descriptor=x", qrSvg: null }),
}));

import { AccountDialogs } from "@/components/account/account-dialogs";
import { SHARE_SHEET_TITLE } from "@/components/account/account-share-sheet";
import { signOutAct } from "@/lib/account-acts";
import { accountDialogsStore } from "@/lib/stores/account-dialogs";
import { accountsStore } from "@/lib/stores/accounts";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { lateClick } from "@/test/late-click";

const account = (name: string, provider: AccountVm["provider"] = "password"): AccountVm => ({
  accountId: `id-${name}`,
  userId: `@${name}:example.org`,
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider,
});
const [alice, bob, carol] = [account("alice"), account("bob"), account("carol", "beeper")];
const ask = (of: AccountVm) => act(() => signOutAct(of).run());
const question = () => screen.queryByRole("alertdialog");

beforeEach(() => {
  signOut.mockReset();
  signOut.mockResolvedValue(undefined);
  accountsStore.getState().hydrateAll([alice, bob]);
});
afterEach(() => {
  accountsStore.getState().clear();
  accountDialogsStore.getState().close();
  settingsUiStore.getState().setSettingsOpen(false);
});

describe("a question about an account", () => {
  it("stays the pressed account's while others come, go and are read anew", async () => {
    render(<AccountDialogs />);
    ask(bob);
    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "…and delete this Account's archive" }),
    );
    const typed = () => screen.getByLabelText(`Type ${bob.userId} to confirm deletion`);
    fireEvent.change(typed(), { target: { value: bob.userId } });

    act(() => accountsStore.getState().removeAccount(alice.accountId));
    act(() => accountsStore.getState().addAccount(carol));
    act(() => accountsStore.getState().addAccount({ ...bob }));
    act(() => accountsStore.getState().hydrateAll([carol, bob, alice]));
    expect(question()).toBe(dialog);
    expect(typed()).toHaveValue(bob.userId);
    fireEvent.click(within(dialog).getByRole("button", { name: "Sign out and delete archive" }));
    await waitFor(() => expect(signOut).toHaveBeenCalledOnce());
    expect(signOut).toHaveBeenCalledWith(bob.accountId, { deleteArchive: true });
  });

  it("stands alone: another press changes neither it nor whose it is", async () => {
    render(<AccountDialogs />);
    ask(alice);
    ask(bob);
    act(() => accountDialogsStore.getState().ask({ what: "share" }));
    expect(await screen.findByText(/signed out of @alice:example.org/)).toBeInTheDocument();
    expect(screen.queryByText(/@bob:example.org/)).toBeNull();
    expect(screen.queryByText(SHARE_SHEET_TITLE)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(question()).toBeNull());
    expect(signOut).not.toHaveBeenCalled();
  });

  it("goes with its account, does not come back with it, and is asked of nobody who is not here", async () => {
    render(<AccountDialogs />);
    ask(bob);
    await screen.findByRole("alertdialog");
    act(() => accountsStore.getState().removeAccount(bob.accountId));
    expect(question()).toBeNull();
    act(() => accountsStore.getState().addAccount(bob));
    expect(question()).toBeNull();
    act(() => accountsStore.getState().removeAccount(bob.accountId));
    ask(bob);
    act(() => accountsStore.getState().addAccount(bob));
    expect(question()).toBeNull();
    expect(signOut).not.toHaveBeenCalled();
  });

  it("begins anew for the next account: nothing typed for one is there for another", async () => {
    render(<AccountDialogs />);
    ask(alice);
    fireEvent.click(
      await screen.findByRole("button", { name: "…and delete this Account's archive" }),
    );
    fireEvent.change(screen.getByRole("textbox"), { target: { value: alice.userId } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(question()).toBeNull());
    ask(bob);
    expect(
      await screen.findByRole("heading", { name: "Sign out, keep local archive" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("hears no second click of two, neither as it opens nor when its red button becomes the other one", async () => {
    render(<AccountDialogs />);
    const red = (name: string) => screen.getByRole("button", { name });
    const keep = "Sign out, keep local archive";
    const ripe = () => act(() => new Promise((done) => setTimeout(done, 520)));
    ask(alice);
    await screen.findByRole("alertdialog");
    // By a pointer: a click counts from one, a key's has none.
    fireEvent.click(red(keep), { detail: 2 });
    expect(question()).toBeInTheDocument();

    await ripe();
    fireEvent.click(red("…and delete this Account's archive"), { detail: 1 });
    // What stands there now would turn it back.
    fireEvent.click(red("Keep archive instead"), { detail: 2 });
    fireEvent.change(screen.getByRole("textbox"), { target: { value: alice.userId } });
    fireEvent.click(red("Sign out and delete archive"), { detail: 2 });
    await ripe();
    fireEvent.click(red("Keep archive instead"), { detail: 1 });
    fireEvent.click(red("…and delete this Account's archive"), { detail: 2 });
    fireEvent.click(red(keep), { detail: 2 });
    expect(signOut).not.toHaveBeenCalled();
  });

  it("counts a click from when it was made, and lets a person answer whatever else lies on the screen", async () => {
    render(<AccountDialogs />);
    const red = () => screen.getByRole("button", { name: "Sign out, keep local archive" });
    const after = (ms: number) => act(() => new Promise((done) => setTimeout(done, ms)));
    fireEvent.pointerDown(document.body, { pointerId: 7 });
    ask(alice);
    await screen.findByRole("alertdialog");
    await after(620);
    // The second of two, made as the question came and heard only now.
    lateClick(red(), 500);
    expect(signOut).not.toHaveBeenCalled();
    // A palm lies there since before the question, or a release was never heard of.
    lateClick(red(), 0, 1);
    await waitFor(() => expect(signOut).toHaveBeenCalledExactlyOnceWith(alice.accountId));
    fireEvent.pointerUp(document.body, { pointerId: 7 });
  });

  it("is gone with the shell, and waits for nobody", async () => {
    const shell = render(<AccountDialogs />);
    ask(alice);
    await screen.findByRole("alertdialog");
    shell.unmount();
    render(<AccountDialogs />);
    expect(question()).toBeNull();
  });
});

describe("what else the menu's foot held", () => {
  it("opens Settings as a dialog for whoever asks the store", async () => {
    render(<AccountDialogs />);
    act(() => settingsUiStore.getState().setSettingsOpen(true));
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
  });

  it("shows what keeper can sync of a Beeper account, and of no other", async () => {
    accountsStore.getState().hydrateAll([alice, carol]);
    render(<AccountDialogs />);
    act(() => accountDialogsStore.getState().ask({ what: "coverage", accountId: alice.accountId }));
    expect(screen.queryByRole("dialog")).toBeNull();
    act(() => accountDialogsStore.getState().close());
    act(() => accountDialogsStore.getState().ask({ what: "coverage", accountId: carol.accountId }));
    expect(await screen.findByRole("dialog", { name: "Beeper coverage" })).toBeInTheDocument();
  });
});
