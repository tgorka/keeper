/** The keyboard goes back to where it was once a dialog that a key opened is gone (E04 S6). */
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const paletteQuery = vi.fn(() =>
  Promise.resolve<unknown>({ contacts: [], chats: [], actions: [] }),
);
const dispatched = vi.fn();
vi.mock("@/components/command-palette/actions", () => ({
  dispatchPaletteAction: (id: string) => dispatched(id),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  cheatSheetSections: () => Promise.resolve([]),
  paletteQuery: () => paletteQuery(),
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
import { useCompanionInsideHere } from "@/hooks/use-companion-inside";
import { addAccountStore } from "@/lib/stores/add-account";
import { cheatSheetStore } from "@/lib/stores/cheat-sheet";
import { commandPaletteStore } from "@/lib/stores/command-palette";
import { onceReleased, opensHere } from "@/lib/stores/companion-inside";
import { newChatStore } from "@/lib/stores/new-chat";

const shut = () =>
  act(() => {
    cheatSheetStore.getState().close();
    commandPaletteStore.getState().close();
    newChatStore.getState().close();
    addAccountStore.getState().closeAddAccount();
  });
let stop = () => {};
beforeEach(() => {
  shut();
  mockIPC(() => null, { shouldMockEvents: true });
  // keeper's main window as on a Mac: it knows the keys that are down, though the companion cannot stand in it.
  stop = renderHook(useCompanionInsideHere).unmount;
  expect(opensHere()).toBe(false);
});
afterEach(() => {
  stop();
  shut();
  clearMocks();
});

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
    fireEvent.keyDown(document.activeElement ?? dialog, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await act(() => new Promise((done) => setTimeout(done, 20)));
    // Still down, the key would go on in what gets the focus.
    expect(here()).not.toHaveFocus();
    fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
    expect(here()).toHaveFocus();
  }
});

it.each([
  ["the shortcut sheet", cheatSheetStore, CheatSheetOverlay],
  ["New chat", newChatStore, NewChatDialog],
])("gives it back after %s that the palette opened", async (_, store, Overlay) => {
  paletteQuery.mockResolvedValue({
    contacts: [],
    chats: [],
    actions: [{ id: "opens-it", title: "Opens it", shortcut: null, requiresOpenChat: false }],
  });
  dispatched.mockImplementation(() => store.getState().open());
  render(
    <>
      <button type="button">Here</button>
      <CommandPalette />
      <Overlay />
    </>,
  );
  here().focus();
  act(() => commandPaletteStore.getState().open());
  fireEvent.click(await screen.findByText("Opens it"));
  await waitFor(() => expect(store.getState().isOpen).toBe(true));
  await waitFor(() => expect(screen.getAllByRole("dialog")).toHaveLength(1));
  await waitFor(() =>
    expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true),
  );
  fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape", code: "Escape" });
  fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
  await waitFor(() => expect(here()).toHaveFocus());
});

it("drops nothing that waits for the same key, and takes no focus somebody has", async () => {
  render(
    <>
      <button type="button">Here</button>
      <button type="button">There</button>
      <CheatSheetOverlay />
    </>,
  );
  const enters = vi.fn();
  for (const there of [false, true]) {
    here().focus();
    act(() => cheatSheetStore.getState().open());
    const dialog = await screen.findByRole("dialog");
    fireEvent.keyDown(dialog, { key: "Escape", code: "Escape" });
    onceReleased(enters);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await act(() => new Promise((done) => setTimeout(done, 20)));
    if (there) screen.getByRole("button", { name: "There" }).focus();
    fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
    expect(there ? screen.getByRole("button", { name: "There" }) : here()).toHaveFocus();
  }
  expect(enters).toHaveBeenCalledTimes(2);
});

it("leads back to the same from a second dialog, opened before the first one's key is up", async () => {
  render(
    <>
      <button type="button">Here</button>
      <CheatSheetOverlay />
      <CommandPalette />
    </>,
  );
  here().focus();
  act(() => cheatSheetStore.getState().open());
  fireEvent.keyDown(await screen.findByRole("dialog"), { key: "Escape", code: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await act(() => new Promise((done) => setTimeout(done, 20)));
  expect(document.body).toHaveFocus();
  act(() => commandPaletteStore.getState().open());
  const second = await screen.findByRole("dialog");
  await waitFor(() => expect(second.contains(document.activeElement)).toBe(true));
  fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
  expect(second.contains(document.activeElement)).toBe(true);
  fireEvent.keyDown(document.activeElement ?? second, { key: "Escape", code: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
  await waitFor(() => expect(here()).toHaveFocus());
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
  fireEvent.keyDown(screen.getByRole("button", { name: "Add" }), { key: "Enter", code: "Enter" });
  fireEvent.keyUp(document.body, { key: "Enter", code: "Enter" });
  fireEvent.click(await screen.findByRole("menuitem"));
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  screen.getByRole("textbox", { name: "Homeserver" }).focus();
  const cancel = screen.getByRole("button", { name: "Cancel" });
  cancel.focus();
  // Enter goes down on it, and stays down.
  fireEvent.keyDown(cancel, { key: "Enter", code: "Enter" });
  fireEvent.click(cancel);
  expect(screen.queryByRole("dialog")).toBeNull();
  const held = { key: "Enter", code: "Enter", repeat: true };
  for (let repeat = 0; repeat < 3; repeat += 1) {
    fireEvent.keyDown(document.activeElement ?? document.body, held);
  }
  expect(screen.queryByRole("menu")).toBeNull();
  expect(addAccountStore.getState().open).toBe(false);
  fireEvent.keyUp(document.body, { key: "Enter", code: "Enter" });
  expect(screen.getByRole("button", { name: "Add" })).toHaveFocus();
});
