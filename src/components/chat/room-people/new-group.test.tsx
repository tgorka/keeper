import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NewChatDialog } from "@/components/chat/new-chat-dialog";
import { NotInvited } from "@/components/chat/room-people/new-group";
import type { AccountVm } from "@/lib/ipc/client";
import { accountsStore } from "@/lib/stores/accounts";
import { composerStore } from "@/lib/stores/composer";
import { newChatStore } from "@/lib/stores/new-chat";
import { roomsStore } from "@/lib/stores/rooms";

const rust = vi.hoisted(() => ({ roomCreate: vi.fn(), roomInvite: vi.fn() }));
vi.mock("@/lib/ipc/messenger/rooms", () => ({ roomCreate: rust.roomCreate }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  roomInvite: rust.roomInvite,
}));
const report = vi.hoisted(() => vi.fn());
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: report }));
vi.mock("@/hooks/use-bridge-catalog", () => ({
  useBridgeCatalog: () => ({ catalog: [], loading: false, error: null }),
}));

const ACCOUNT: AccountVm = {
  accountId: "acct",
  userId: "@ana:h",
  homeserverUrl: "https://h",
  hueIndex: 0,
  provider: "password",
};
const MADE = { accountId: "acct", roomId: "!made:h" };
const button = (name: string) => screen.getByRole("button", { name });

/** The dialog in its second mode, by the keyboard as a person without a mouse reaches it. */
async function openGroup() {
  render(<NewChatDialog />);
  fireEvent.keyDown(screen.getByRole("tab", { name: "One person" }), { key: "ArrowRight" });
  const tab = screen.getByRole("tab", { name: "Group" });
  fireEvent.focus(tab);
  await screen.findByLabelText("Group name");
}
function fill(name: string, people: string) {
  fireEvent.change(screen.getByLabelText("Group name"), { target: { value: name } });
  fireEvent.change(screen.getByLabelText("People"), { target: { value: people } });
}

beforeEach(() => {
  rust.roomCreate.mockReset();
  rust.roomInvite.mockReset().mockResolvedValue(undefined);
  accountsStore.getState().hydrateAll([ACCOUNT]);
  roomsStore.getState().selectRoom(null);
  composerStore.setState({ focusWhenReady: null });
  newChatStore.setState({ isOpen: true, busy: false, lastAccountId: null, lastNetworkId: null });
});

describe("a new group", () => {
  it("is made with the people named, and opens with its composer ready", async () => {
    rust.roomCreate.mockResolvedValue({ ...MADE, refused: [] });
    await openGroup();
    expect(button("Make group")).toBeDisabled();
    fill(" Trip ", "@ben:h, @cy:h\n@dee:h ");
    fireEvent.click(button("Make group"));
    await waitFor(() => expect(newChatStore.getState().isOpen).toBe(false));
    expect(rust.roomCreate).toHaveBeenCalledWith("acct", "Trip", ["@ben:h", "@cy:h", "@dee:h"]);
    expect(roomsStore.getState().selected).toEqual(MADE);
    expect(composerStore.getState().focusWhenReady).toEqual(MADE);
    expect(newChatStore.getState().lastAccountId).toBe("acct");
  });

  it("says which address is wrong, keeps what was typed and opens nothing", async () => {
    const message = "“ben” is not a Matrix id like @name:server. No group was made.";
    rust.roomCreate.mockRejectedValue({ code: "unsupported", message, accountId: null });
    await openGroup();
    fill("Trip", "ben");
    fireEvent.click(button("Make group"));
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByLabelText("People")).toHaveValue("ben");
    // What was typed stays on the page: the log is given the kind alone.
    expect(JSON.stringify(report.mock.calls.map(([, error]) => error.message))).toBe(
      '["unsupported"]',
    );
    expect(roomsStore.getState().selected).toBeNull();
  });

  it("names who was not invited and tries only them again", async () => {
    const refused = [
      { userId: "@cy:h", reason: "The server refused it: no." },
      { userId: "@dee:h", reason: "The server refused it: no." },
    ];
    rust.roomCreate.mockResolvedValue({ ...MADE, refused });
    await openGroup();
    fill("Trip", "@ben:h @cy:h @dee:h");
    fireEvent.click(button("Make group"));
    const said = await screen.findByRole("alert");
    expect(said).toHaveTextContent("“Trip” is made. Not invited:@cy:hThe server refused it: no.");
    expect(roomsStore.getState().selected).toEqual(MADE);

    rust.roomInvite.mockResolvedValueOnce(undefined).mockRejectedValueOnce({
      code: "sendFailed",
      message: "@dee:h was not invited. The server refused it: still no.",
    });
    fireEvent.click(button("Try again"));
    await waitFor(() => expect(screen.queryByText("@cy:h")).toBeNull());
    expect(screen.getByText("@dee:h")).toBeInTheDocument();
    expect(screen.getByText(/still no\./)).toBeInTheDocument();
    fireEvent.click(button("Try again"));
    await waitFor(() => expect(newChatStore.getState().isOpen).toBe(false));
    expect(rust.roomInvite.mock.calls.map(([, , user]) => user)).toEqual([
      "@cy:h",
      "@dee:h",
      "@dee:h",
    ]);
    expect(rust.roomCreate).toHaveBeenCalledTimes(1);
  });

  it("stays open while the group is made: a refusal has to be read", async () => {
    let answer: (room: object) => void = () => {};
    rust.roomCreate.mockReturnValue(new Promise((resolve) => (answer = resolve)));
    await openGroup();
    fill("Trip", "@ben:h");
    fireEvent.click(button("Make group"));
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    expect(newChatStore.getState().isOpen).toBe(true);
    fireEvent.click(button("Making the group…"));
    expect(rust.roomCreate).toHaveBeenCalledTimes(1);
    answer({ ...MADE, refused: [] });
    await waitFor(() => expect(newChatStore.getState().isOpen).toBe(false));
  });

  it("makes one room, though it is asked for twice in the same tick", async () => {
    rust.roomCreate.mockReturnValue(new Promise(() => {}));
    await openGroup();
    fill("Trip", "@ben:h");
    const form = screen.getByLabelText("Group name").closest("form");
    act(() => {
      form?.requestSubmit();
      form?.requestSubmit();
    });
    expect(rust.roomCreate).toHaveBeenCalledTimes(1);
  });

  it("stays while the refused are invited again, each of them once", async () => {
    const refused = ["@cy:h", "@dee:h"].map((userId) => ({ userId, reason: "No." }));
    rust.roomCreate.mockResolvedValue({ ...MADE, refused });
    await openGroup();
    fill("Trip", "@cy:h @dee:h");
    fireEvent.click(button("Make group"));
    await screen.findByRole("alert");
    let answer: () => void = () => {};
    rust.roomInvite.mockReturnValueOnce(new Promise<void>((resolve) => (answer = resolve)));
    act(() => {
      button("Try again").click();
      button("Try again").click();
    });
    expect(rust.roomInvite).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    fireEvent.click(button("Open the group"));
    expect(newChatStore.getState().isOpen).toBe(true);
    answer();
    await waitFor(() => expect(newChatStore.getState().isOpen).toBe(false));
    expect(rust.roomInvite).toHaveBeenCalledTimes(2);
  });

  it("invites nobody more once its dialog is gone", async () => {
    const refused = ["@cy:h", "@dee:h"].map((userId) => ({ userId, reason: "No." }));
    let answer: () => void = () => {};
    rust.roomInvite.mockReturnValueOnce(new Promise<void>((resolve) => (answer = resolve)));
    newChatStore.setState({ busy: false });
    const { unmount } = render(<NotInvited name="Trip" room={{ ...MADE, refused }} />);
    fireEvent.click(button("Try again"));
    unmount();
    await act(async () => answer());
    expect(rust.roomInvite).toHaveBeenCalledTimes(1);
    expect(newChatStore.getState().busy).toBe(false);
  });

  it("names everything it offers", async () => {
    await openGroup();
    const rules = { "color-contrast": { enabled: false } };
    const result = await axe.run(screen.getByRole("dialog"), { rules });
    expect(result.violations).toEqual([]);
  });
});
