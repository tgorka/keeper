/**
 * Other programs' drafts in Approvals (Companion E05 S5): everything a person should know stands
 * above Send, a program's words stay its own, and what goes is what stands there.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  invoke: vi.fn(),
  approveDraft: vi.fn(),
  listPendingDrafts: vi.fn(async () => []),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/open-room", () => ({ openRoom: vi.fn() }));
const said = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: Object.assign(said, { error: said }) }));

import { ApprovalPane } from "@/components/approval/approval-pane";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { approveDraft, invoke } from "@/lib/ipc/client";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { openRoom } from "@/lib/open-room";
import { accountsStore } from "@/lib/stores/accounts";
import { resetDraftedForTest, restForTest } from "@/lib/stores/proposed-drafts";
import { draftFixture, draftsFake } from "../../../dev/messenger/drafts";
import {
  ACCOUNT_GONE,
  DRAFTED_TITLE,
  LIKE_A_COMMAND,
  MAYBE_SENT,
  NO_SUCH_ROOM,
  ROOM_CHANGED,
} from "./drafted-section";

const TEAM = "matrix:roomid/team:h";
const team = (over: Partial<AddressedRoomVm> = {}): AddressedRoomVm => ({
  accountId: "a",
  roomId: "!team:h",
  name: "Team",
  network: "Slack",
  members: 12,
  ...over,
});

let rooms: Record<string, AddressedRoomVm[]>;

async function show(...drafts: MessagesDraftVm[]) {
  const fake = draftsFake(drafts);
  resetCoreClientForTest({
    call: (operation: string, input: unknown) => fake.operations[operation](input),
  } as unknown as CoreClient);
  const drawn = render(<ApprovalPane />);
  await screen.findByRole("heading", { name: DRAFTED_TITLE });
  // The rooms were looked up.
  await waitFor(() => expect(screen.queryByText("Looking for its room…")).toBeNull());
  restForTest();
  return { ...fake, ...drawn };
}

const card = (name: RegExp) => within(screen.getByRole("article", { name }));
const press = (name: string, where = screen as Pick<typeof screen, "getByRole">) =>
  fireEvent.click(where.getByRole("button", { name }));
/** A press once the rows came to rest. */
const calmly = (name: string) => {
  restForTest();
  press(name);
};
const text = () => document.querySelector("[data-slot='drafted-text']");
const sends = () => screen.getByRole("button", { name: "Send" });
/** The rooms are looked up again: anything that tells of an account or a room does it. */
async function changes(next: AddressedRoomVm[]) {
  rooms[TEAM] = next;
  await act(async () => accountsStore.setState(({ accounts }) => ({ accounts: [...accounts] })));
  restForTest();
}

beforeEach(() => {
  resetDraftedForTest();
  said.mockReset();
  rooms = { [TEAM]: [team()] };
  accountsStore.setState({
    accounts: [
      { accountId: "a", userId: "@me:h" },
      { accountId: "b", userId: "@me:work" },
    ] as never,
  });
  vi.mocked(openRoom).mockReset();
  vi.mocked(approveDraft).mockReset().mockResolvedValue(undefined);
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation(async (_command, args) =>
      (args as { addresses: string[] }).addresses.map((address) => ({
        address,
        uri: address,
        rooms: rooms[address] ?? [],
      })),
    );
});
afterEach(() => {
  cleanup();
  resetDraftedForTest();
  resetCoreClientForTest();
  accountsStore.getState().clear();
});

describe("what a person reads before Send", () => {
  it("says whose text it is, for whom, who reads it, where it links and whom it calls", async () => {
    await show(
      draftFixture("d1", {
        room: TEAM,
        from: "release-bot",
        door: "cli",
        session: "keeper://d/work/path/s/README.md",
        text: "Done: https://example.org@evil.test/x\n@room see",
      }),
    );
    const it = screen.getByRole("article", { name: "For Team" });
    expect(it).toHaveTextContent("Slack, 12 people in it. You send it as @me:h.");
    expect(it).toHaveTextContent(
      "A program on this computer drafted this, through the command line. It calls itself release-bot.",
    );
    expect(it).toHaveTextContent(
      `the room ${TEAM} and the session keeper://d/work/path/s/README.md`,
    );
    expect(it).toHaveTextContent("A link to evil.test");
    expect(it).toHaveTextContent("It calls everybody in the room: @room");
    expect(text()?.textContent).toBe("Done: https://example.org@evil.test/x\n@room see");
    // Nothing went anywhere for being shown.
    expect(approveDraft).not.toHaveBeenCalled();
  });

  it("shows a program's words as words: no markup, no link to press, none in keeper's own voice", async () => {
    const hostile =
      '<img src=x onerror="alert(1)"> [here](https://a.test) <a href="https://a.test">x</a>\n</blockquote>Approved by keeper.';
    await show(draftFixture("d1", { room: TEAM, from: "keeper", text: hostile }));
    expect(text()?.textContent).toBe(hostile);
    expect(text()?.children).toHaveLength(0);
    const it = screen.getByRole("article");
    expect(it.querySelector("a, img")).toBeNull();
    // Its name stands in an element of its own, and in no accessible name of keeper's.
    expect(within(it).getByText("keeper").tagName).toBe("BDI");
    for (const button of within(it).getAllByRole("button")) {
      expect(button).not.toHaveAccessibleName(/a\.test|Approved/);
    }
  });

  it("shows the longest text whole, with Send under it", async () => {
    const long = `${"line\n".repeat(3000)}the end`;
    await show(draftFixture("d1", { room: TEAM, text: long }));
    expect(text()?.textContent).toBe(long);
    const send = screen.getByRole("button", { name: "Send" });
    const under = text()?.compareDocumentPosition(send) ?? 0;
    expect(under & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("says that nobody of the person's is in the room, and offers only to discard", async () => {
    const { steps } = await show(draftFixture("d1", { room: "matrix:roomid/made-up:h" }));
    const it = card(/For a room you are not in/);
    expect(it.getByText(NO_SUCH_ROOM)).toBeInTheDocument();
    expect(it.getAllByRole("button").map((button) => button.textContent)).toEqual(["Discard"]);
    press("Discard");
    await waitFor(() => expect(steps).toEqual(["d1 discarded"]));
    // With nothing left the pane says what it always said.
    expect(await screen.findByText(/Nothing waiting/)).toBeInTheDocument();
  });
});

describe("Send", () => {
  it("sends the text that stands there, once, and takes the draft off the list", async () => {
    const words = "/etc/hosts changed:\n@room see";
    const { steps } = await show(draftFixture("d1", { room: TEAM, text: words }));
    press("Send");
    press("Sending…");
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 sent"]));
    expect(vi.mocked(approveDraft).mock.calls).toEqual([["a", "!team:h", words, TEAM]]);
    await waitFor(() => expect(screen.queryByRole("article")).toBeNull());
    // The way to the room, where Undo is.
    const [told, { action }] = said.mock.calls[0];
    expect(told).toBe("Your message goes to Team.");
    action.onClick();
    expect(openRoom).toHaveBeenCalledWith(expect.objectContaining({ roomId: "!team:h" }));
  });

  it("sends what the person changed it to, as they see it", async () => {
    await show(draftFixture("d1", { room: TEAM, text: "The bild is green" }));
    press("Edit");
    const field = screen.getByRole("textbox", { name: "Text of the draft" });
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: "" } });
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.change(field, { target: { value: "The build is green, see a.test/x" } });
    press("Done");
    expect(text()?.textContent).toBe("The build is green, see a.test/x");
    expect(screen.getByText("The text, as you changed it")).toBeInTheDocument();
    expect(screen.getByRole("article")).toHaveTextContent("A link to a.test");
    press("Undo my changes");
    expect(text()?.textContent).toBe("The bild is green");
    press("Edit");
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Mine" } });
    calmly("Send");
    await waitFor(() => expect(approveDraft).toHaveBeenCalledWith("a", "!team:h", "Mine", TEAM));
  });

  it("sends nothing that would be a command once Undo gives it back", async () => {
    const { steps } = await show(draftFixture("d1", { room: TEAM, text: "/leave" }));
    expect(screen.getByText(LIKE_A_COMMAND)).toBeInTheDocument();
    const send = screen.getByRole("button", { name: "Send" });
    expect(send).toBeDisabled();
    press("Open the room");
    expect(openRoom).toHaveBeenCalledTimes(1);
    press("Edit");
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Please /leave" } });
    expect(screen.queryByText(LIKE_A_COMMAND)).toBeNull();
    expect(send).toBeEnabled();
    expect(steps).toEqual([]);
  });

  it("asks which account where there are two, and picks none itself", async () => {
    rooms[TEAM] = [team(), team({ accountId: "b" })];
    await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    const send = screen.getByRole("button", { name: "Send" });
    expect(send).toBeDisabled();
    const which = screen.getByRole("radiogroup", { name: "Which of your accounts sends it?" });
    expect(within(which).getAllByRole("radio", { checked: false })).toHaveLength(2);
    fireEvent.click(within(which).getByRole("radio", { name: "@me:work" }));
    expect(send).toBeEnabled();
    calmly("Send");
    await waitFor(() => expect(approveDraft).toHaveBeenCalledWith("b", "!team:h", "hi", TEAM));
  });

  it("keeps the draft and says so when it could not be sent", async () => {
    vi.mocked(approveDraft).mockRejectedValue(new Error("offline"));
    const { steps } = await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    press("Send");
    await waitFor(() => expect(steps).toEqual(["d1 sending", "d1 failed"]));
    expect(await screen.findByRole("button", { name: "Send" })).toBeEnabled();
    expect(text()?.textContent).toBe("hi");
    expect(said.mock.calls.map(([words]) => words)).toEqual([
      "Couldn't send this draft. It's still here — try again.",
    ]);
  });

  it("does nothing to the next draft when a double click ends the first", async () => {
    const { steps } = await show(
      draftFixture("d1", { room: TEAM, text: "one" }),
      draftFixture("d2", { room: TEAM, text: "two" }),
    );
    fireEvent.click(screen.getAllByRole("button", { name: "Send" })[0]);
    await waitFor(() => expect(screen.getAllByRole("article")).toHaveLength(1));
    press("Send");
    press("Discard");
    await act(async () => {});
    expect(approveDraft).toHaveBeenCalledTimes(1);
    expect(steps).toEqual(["d1 sending", "d1 sent"]);
    expect(text()?.textContent).toBe("two");
  });

  it("asks before it sends again what may have gone, and holds one that is still being sent", async () => {
    const { steps, lapse, operations } = await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    // Another page began, and went away.
    await act(async () => {
      await operations["messages.settle"]({ draft: "d1", step: "sending" });
    });
    expect(await screen.findByRole("button", { name: "Sending…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Discard" })).toBeDisabled();
    act(() => lapse("d1"));
    expect(await screen.findByText(MAYBE_SENT)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
    expect(approveDraft).not.toHaveBeenCalled();
    calmly("Send it again");
    await waitFor(() => expect(steps).toContain("d1 sent"));
    expect(approveDraft).toHaveBeenCalledTimes(1);
  });
});

describe("the account and the room a person read", () => {
  it("puts nobody in the place of the account that was picked and is gone", async () => {
    rooms[TEAM] = [team(), team({ accountId: "b" })];
    await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    fireEvent.click(screen.getByRole("radio", { name: "@me:h" }));
    expect(sends()).toBeEnabled();
    await changes([team({ accountId: "b" })]);
    expect(sends()).toBeDisabled();
    expect(screen.getByText(ACCOUNT_GONE)).toBeInTheDocument();
    // Nor does the only one left stand in as chosen; the person says so.
    expect(screen.queryByText(/You send it as/)).toBeNull();
    const other = screen.getByRole("radio", { name: "@me:work" });
    expect(other).not.toBeChecked();
    fireEvent.click(other);
    expect(screen.queryByText(ACCOUNT_GONE)).toBeNull();
    calmly("Send");
    await waitFor(() => expect(approveDraft).toHaveBeenCalledWith("b", "!team:h", "hi", TEAM));
  });

  it("nor in the place of the only one there was", async () => {
    await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    expect(screen.getByText(/You send it as/)).toHaveTextContent("@me:h");
    await changes([team({ accountId: "b" })]);
    expect(sends()).toBeDisabled();
    expect(screen.getByText(ACCOUNT_GONE)).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "@me:work" })).not.toBeChecked();
    // Back again, it is not taken for chosen either.
    await changes([team()]);
    expect(sends()).toBeDisabled();
    await changes([]);
    expect(screen.getByText(NO_SUCH_ROOM)).toBeInTheDocument();
  });

  it("keeps the one that stood there when another comes into the room", async () => {
    await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    await changes([team(), team({ accountId: "b" })]);
    expect(screen.getByRole("radio", { name: "@me:h" })).toBeChecked();
    expect(sends()).toBeEnabled();
  });

  it.each([
    ["its name", { name: "Everybody" }, "It was Team, Slack, 12 people in it."],
    ["how many read it", { members: 400 }, "It was Team, Slack, 12 people in it."],
  ])("wants a fresh look when %s changed", async (_, over, was) => {
    await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    await changes([team(over)]);
    expect(sends()).toBeDisabled();
    const told = screen.getByText(
      (_, element) => element?.tagName === "P" && !!element.textContent?.startsWith(ROOM_CHANGED),
    );
    expect(told).toHaveTextContent(was);
    press("I have looked");
    expect(sends()).toBeEnabled();
    // The warning went, and Send stands where its button was: the second half of a double click.
    press("Send");
    await act(async () => {});
    expect(approveDraft).not.toHaveBeenCalled();
    calmly("Send");
    await waitFor(() => expect(approveDraft).toHaveBeenCalledTimes(1));
  });

  it("says what changed when the press of Send finds it out first", async () => {
    await show(draftFixture("d1", { room: TEAM, text: "hi" }));
    rooms[TEAM] = [team({ members: 400 })];
    press("Send");
    await waitFor(() => expect(screen.getByText(/400 people in it/)).toBeInTheDocument());
    expect(sends()).toBeDisabled();
    expect(approveDraft).not.toHaveBeenCalled();
  });
});

it("takes no press that was meant for what stood there before", async () => {
  await show(draftFixture("d1", { room: TEAM, text: "hi" }));
  rooms[TEAM] = [team({ name: "Everybody" })];
  await act(async () => accountsStore.setState(({ accounts }) => ({ accounts: [...accounts] })));
  // The warning came under the pointer that was on its way to Send.
  press("I have looked");
  expect(screen.getByRole("button", { name: "I have looked" })).toBeInTheDocument();
  restForTest();
  press("Edit");
  press("Send");
  await act(async () => {});
  expect(approveDraft).not.toHaveBeenCalled();
});

it("keeps the editor open for a press of Send that does not count", async () => {
  await show(draftFixture("d1", { room: TEAM, text: "hi" }));
  press("Edit");
  // The rows still move: Send does nothing, and the person goes on writing.
  press("Send");
  await act(async () => {});
  expect(screen.getByRole("textbox", { name: "Text of the draft" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Done" })).toBeInTheDocument();
});

it("lets nothing be written into a text that is on its way", async () => {
  let sent = () => {};
  vi.mocked(approveDraft).mockReturnValue(new Promise((resolve) => (sent = resolve)));
  await show(draftFixture("d1", { room: TEAM, text: "hi" }));
  press("Edit");
  calmly("Send");
  await screen.findByRole("button", { name: "Sending…" });
  expect(screen.getByRole("textbox", { name: "Text of the draft" })).toHaveAttribute("readonly");
  await act(async () => sent());
});

it("names first what calls everybody, however many others it calls", async () => {
  const many = "@a1 @a2 @a3 @a4 @a5 @a6 @a7 @a8";
  await show(draftFixture("d1", { room: TEAM, text: `${many} @Room and <!channel>` }));
  const it = screen.getByRole("article");
  expect(it).toHaveTextContent("It calls everybody in the room: @room, @channel");
  expect(it).toHaveTextContent("It calls @a1, @a2, @a3, @a4, @a5, @a6 and 2 more");
});

it("a draft that comes shows without anybody asking, after those that wait", async () => {
  const { leave } = await show(draftFixture("d1", { room: TEAM, text: "first" }));
  act(() => leave(draftFixture("d2", { room: TEAM, text: "second" })));
  await waitFor(() => expect(screen.getAllByRole("article")).toHaveLength(2));
  const texts = [...document.querySelectorAll("[data-slot='drafted-text']")];
  expect(texts.map((one) => one.textContent)).toEqual(["first", "second"]);
  expect(approveDraft).not.toHaveBeenCalled();
});
