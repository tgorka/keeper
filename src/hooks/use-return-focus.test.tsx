/** The keyboard goes back to where it was once a dialog that a key opened is gone (E04 S6). */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  cheatSheetSections: () => Promise.resolve([]),
  paletteQuery: () => Promise.resolve({ contacts: [], chats: [], actions: [] }),
  bridgeCatalog: () => Promise.resolve([]),
}));
vi.mock("@/components/auth/login-screen", () => ({
  LoginScreen: ({ onDone }: { onDone: () => void }) => (
    <>
      <input aria-label="Homeserver" />
      <button type="button" onClick={onDone}>
        Cancel
      </button>
    </>
  ),
}));

import { AddAccountOverlay } from "@/components/auth/add-account-overlay";
import { NewChatDialog } from "@/components/chat/new-chat-dialog";
import { CheatSheetOverlay } from "@/components/cheat-sheet/cheat-sheet-overlay";
import { CommandPalette } from "@/components/command-palette/command-palette";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { addAccountStore } from "@/lib/stores/add-account";
import { cheatSheetStore } from "@/lib/stores/cheat-sheet";
import { commandPaletteStore } from "@/lib/stores/command-palette";
import { newChatStore } from "@/lib/stores/new-chat";

const shut = () =>
  act(() => {
    cheatSheetStore.getState().close();
    commandPaletteStore.getState().close();
    newChatStore.getState().close();
    addAccountStore.getState().closeAddAccount();
  });
beforeEach(shut);
afterEach(shut);

const here = () => screen.getByRole("button", { name: "Here", hidden: true });

it.each([
  ["the shortcut sheet", cheatSheetStore, CheatSheetOverlay],
  ["the palette", commandPaletteStore, CommandPalette],
  ["New chat", newChatStore, NewChatDialog],
])("gives it back after %s, each time", async (_, store, Overlay) => {
  render(
    <>
      <button type="button">Here</button>
      <Overlay />
    </>,
  );
  for (let time = 0; time < 2; time += 1) {
    here().focus();
    act(() => store.getState().open());
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
    fireEvent.keyDown(document.activeElement ?? dialog, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(here()).toHaveFocus());
  }
});

it("leaves it to the chat that was made", async () => {
  render(
    <>
      <button type="button">Here</button>
      <NewChatDialog />
    </>,
  );
  here().focus();
  act(() => newChatStore.getState().open());
  await screen.findByRole("dialog");
  act(() => newChatStore.getState().close());
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await act(() => new Promise((done) => setTimeout(done, 20)));
  expect(here()).not.toHaveFocus();
});

it("gives it back to the menu's button after Add account", async () => {
  render(
    <>
      <DropdownMenu>
        <DropdownMenuTrigger>Add</DropdownMenuTrigger>
        <DropdownMenuContent>
          <DropdownMenuItem onSelect={() => addAccountStore.getState().openAddAccount()}>
            Matrix account…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <AddAccountOverlay />
    </>,
  );
  screen.getByRole("button", { name: "Add" }).focus();
  fireEvent.keyDown(screen.getByRole("button", { name: "Add" }), { key: "Enter" });
  fireEvent.click(await screen.findByRole("menuitem"));
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  screen.getByRole("textbox", { name: "Homeserver" }).focus();
  screen.getByRole("button", { name: "Cancel" }).focus();
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByRole("button", { name: "Add" })).toHaveFocus();
});
