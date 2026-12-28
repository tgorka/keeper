/** Signing out from a phone's drawer (all-in-river E04-REQ-03): the drawer is the menu, and its dialogs are the shell's now. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountVm } from "@/lib/ipc/client";

const signOut = vi.fn(async (_accountId: string, _options?: { deleteArchive?: boolean }) => {});
vi.mock("@/hooks/use-sign-out", () => ({ useSignOut: () => signOut }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  encryptionPosture: async () => false,
  dndGetGlobal: async () => false,
  incognitoGetAccount: async () => null,
}));

import { AppShell } from "@/components/layout/app-shell";
import { accountsStore } from "@/lib/stores/accounts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";

const account = (name: string): AccountVm => ({
  accountId: `id-${name}`,
  userId: `@${name}:beeper.com`,
  homeserverUrl: "https://matrix.beeper.com/",
  hueIndex: 0,
  provider: "beeper",
});
const [alice, bob] = [account("alice"), account("bob")];

const wide = window.matchMedia;
beforeEach(() => {
  signOut.mockClear();
  window.matchMedia = ((query: string) => ({
    ...wide(query),
    matches: /max-width/.test(query),
  })) as typeof window.matchMedia;
  // Nothing of a computer's: the stack of a phone (AD-189).
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
  accountsStore.getState().hydrateAll([alice, bob]);
});
afterEach(() => {
  act(() => leadingDrawerStore.getState().close());
  window.matchMedia = wide;
  accountsStore.getState().clear();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
});

const choose = async (name: string) => {
  act(() => leadingDrawerStore.getState().open());
  const drawer = within(await screen.findByTestId("leading-drawer-content"));
  fireEvent.pointerDown(drawer.getByRole("button", { name: `Account menu for ${bob.userId}` }));
  fireEvent.click(await screen.findByRole("menuitem", { name }));
};

describe("an account in a phone's drawer", () => {
  it("is signed out by today's question, about the account that was pressed", async () => {
    render(<AppShell />);
    expect(screen.queryByRole("navigation", { name: "Views" })).toBeNull();
    await choose("Sign out…");
    const dialog = await screen.findByRole("alertdialog", { name: "Sign out, keep local archive" });
    expect(dialog).toHaveTextContent(`You'll be signed out of ${bob.userId} on this device.`);
    // It is not the drawer's: that may go from under it.
    act(() => leadingDrawerStore.getState().close());
    expect(screen.getByRole("alertdialog")).toBe(dialog);
    expect(signOut).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Sign out, keep local archive" }));
    await waitFor(() => expect(signOut).toHaveBeenCalledExactlyOnceWith(bob.accountId));
  });

  it("stays signed in when the question is cancelled, and shows what keeper can sync of it", async () => {
    render(<AppShell />);
    await choose("Sign out…");
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(signOut).not.toHaveBeenCalled();
    await choose("Beeper coverage");
    expect(await screen.findByRole("dialog", { name: "Beeper coverage" })).toBeInTheDocument();
  });
});
