import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { timelineStore } from "@/lib/stores/timeline";
import { COPY_FAILED } from "./person-row";
import { bridgedSentence, RoomPeople, shownSentence, TOPIC_FAILED } from "./room-people";

const rust = vi.hoisted(() => ({
  roomPeople: vi.fn(),
  roomPersonRemove: vi.fn(),
  roomRename: vi.fn(),
  roomInvite: vi.fn(),
  roomSetTopic: vi.fn(),
}));
vi.mock("@/lib/ipc/messenger/rooms", () => rust);
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  roomInvite: rust.roomInvite,
  roomSetTopic: rust.roomSetTopic,
}));

function person(userId: string, name: string, more: Partial<RoomPersonVm> = {}): RoomPersonVm {
  const handle = `matrix:u/${userId.slice(1)}`;
  const vm = { userId, name, handle, invited: false, own: false, removable: true };
  return { ...vm, role: "member", ...more };
}
const ANA = person("@ana:h", "Ana", { role: "admin", own: true, removable: false });
const BEN = person("@ben:h", "Ben");
const CY = person("@cy:h", "Cy", { invited: true });

const ROOM: RoomPeopleVm = {
  people: [ANA, BEN, CY],
  total: 3,
  found: 3,
  complete: true,
  network: null,
  name: "Trip",
  topic: "Plans",
  canInvite: true,
  canRename: true,
  canSetTopic: true,
};
const locked = (room: RoomPeopleVm): RoomPeopleVm => ({
  ...room,
  people: room.people.map((one) => ({ ...one, removable: false })),
  canInvite: false,
  canRename: false,
  canSetTopic: false,
});

async function open(room: RoomPeopleVm) {
  rust.roomPeople.mockResolvedValue(room);
  const drawn = render(<RoomPeople accountId="a" roomId="!r:h" />);
  await screen.findByRole("heading", { name: `People ${room.total}` });
  await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(2));
  return drawn;
}
const button = (name: string) => screen.getByRole("button", { name });
const refusal = (message: string) => ({ code: "sendFailed", message, accountId: null });

beforeEach(() => {
  for (const command of Object.values(rust)) command.mockReset().mockResolvedValue(undefined);
  timelineStore.getState().clear();
});

describe("the open room's people", () => {
  it("shows who joined and who is invited, with name, address and role", async () => {
    await open(ROOM);
    const [ana, ben, cy] = screen.getAllByRole("listitem");
    expect(ana).toHaveTextContent(/Ana.*you.*Admin.*@ana:h/);
    expect(ben).toHaveTextContent(/^Ben@ben:h$/);
    expect(cy).toHaveTextContent(/Cy.*Invited.*@cy:h/);
  });

  it("reads this device first and the server once after", async () => {
    await open(ROOM);
    expect(rust.roomPeople.mock.calls).toEqual([
      ["a", "!r:h", { named: undefined, ask: false }],
      ["a", "!r:h", { named: undefined, ask: true }],
    ]);
  });

  it("reads again when the timeline shows a change, not for a message", async () => {
    await open(ROOM);
    const add = (item: object) =>
      act(() => timelineStore.getState().applyBatch({ ops: [{ op: "pushBack", item }] } as never));
    add({ kind: "message", key: "v1-1" });
    await new Promise((resolve) => setTimeout(resolve, 250));
    expect(rust.roomPeople).toHaveBeenCalledTimes(2);
    add({ kind: "other", key: "v1-2" });
    await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(4));
  });

  it("offers a member nothing the room does not let them do", async () => {
    await open(locked(ROOM));
    expect(screen.queryByLabelText("Invite someone")).toBeNull();
    const names = screen.getAllByRole("button").map((one) => one.getAttribute("aria-label"));
    expect(names).toEqual(["Copy Ana's address", "Copy Ben's address", "Copy Cy's address"]);
  });

  it("offers the topic by its own permission", async () => {
    await open({ ...ROOM, canRename: false });
    expect(screen.queryByRole("button", { name: "Change the name" })).toBeNull();
    expect(button("Change the topic")).toBeEnabled();
  });

  it("names the network of a bridged room and offers no change", async () => {
    await open(locked({ ...ROOM, network: "Slack" }));
    expect(screen.getByText(bridgedSentence("Slack"))).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Change|Remove|Invite/ })).toBeNull();
  });

  it("asks before it removes somebody, by name and address", async () => {
    await open(ROOM);
    button("Remove Ben").focus();
    fireEvent.click(button("Remove Ben"));
    const dialog = await screen.findByRole("alertdialog", { name: "Remove Ben?" });
    expect(dialog).toHaveTextContent("@ben:h");
    expect(rust.roomPersonRemove).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await waitFor(() => expect(button("Remove Ben")).toHaveFocus());
    expect(rust.roomPersonRemove).not.toHaveBeenCalled();

    fireEvent.click(button("Remove Ben"));
    rust.roomPeople.mockResolvedValue({ ...ROOM, people: [ANA, CY], total: 2 });
    fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
    await waitFor(() => expect(screen.queryByText("@ben:h")).toBeNull());
    expect(rust.roomPersonRemove).toHaveBeenCalledWith("a", "!r:h", "@ben:h");
    expect(screen.getByText("Ben is removed.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "People 2" })).toHaveFocus();
  });

  it("says a refused removal and keeps the list", async () => {
    await open(ROOM);
    rust.roomPersonRemove.mockRejectedValue(refusal("@cy:h was not removed. No."));
    fireEvent.click(button("Take back Cy's invitation"));
    fireEvent.click(await screen.findByRole("button", { name: "Take back" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("@cy:h was not removed. No.");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(screen.getByText("@cy:h")).toBeInTheDocument();
  });

  it("changes the name for everyone, and says a refusal beside what was typed", async () => {
    await open(ROOM);
    fireEvent.click(button("Change the name"));
    const field = screen.getByRole("textbox", { name: "Name, for everyone in the room" });
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: "  " } });
    expect(button("Save")).toBeDisabled();
    fireEvent.change(field, { target: { value: " Crew " } });
    rust.roomRename.mockRejectedValueOnce(refusal("The name was not changed. No."));
    fireEvent.click(button("Save"));
    expect(await screen.findByRole("alert")).toHaveTextContent("The name was not changed. No.");
    expect(field).toHaveValue(" Crew ");
    fireEvent.click(button("Save"));
    expect(await screen.findByText("Crew")).toBeInTheDocument();
    expect(rust.roomRename).toHaveBeenLastCalledWith("a", "!r:h", "Crew");
    expect(button("Change the name")).toHaveFocus();
  });

  it("changes the topic, and Escape leaves it as it was", async () => {
    await open(ROOM);
    fireEvent.click(button("Change the topic"));
    const field = () => screen.getByRole("textbox", { name: "Topic, for everyone in the room" });
    fireEvent.change(field(), { target: { value: "New" } });
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(screen.getByText("Plans")).toBeInTheDocument();
    expect(rust.roomSetTopic).not.toHaveBeenCalled();
    fireEvent.click(button("Change the topic"));
    fireEvent.change(field(), { target: { value: "New" } });
    rust.roomSetTopic.mockRejectedValueOnce(refusal("could not send the message: 403"));
    fireEvent.click(button("Save"));
    expect(await screen.findByRole("alert")).toHaveTextContent(TOPIC_FAILED);
  });

  it("invites somebody and reads the list again, or names who was not invited", async () => {
    await open(ROOM);
    const field = screen.getByLabelText("Invite someone");
    fireEvent.change(field, { target: { value: " @dee:h " } });
    rust.roomInvite.mockRejectedValueOnce(refusal("no"));
    fireEvent.click(button("Invite"));
    expect(await screen.findByRole("alert")).toHaveTextContent("couldn't invite @dee:h");
    fireEvent.click(button("Invite"));
    expect(await screen.findByText("Invited @dee:h.")).toBeInTheDocument();
    expect(rust.roomInvite).toHaveBeenLastCalledWith("a", "!r:h", "@dee:h");
    expect(field).toHaveValue("");
    await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(4));
  });

  it("copies an address as a note's handles writes it, and says when it could not", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
    await open(ROOM);
    fireEvent.click(button("Copy Ben's address"));
    expect(await screen.findByText("Copied matrix:u/ben:h")).toBeInTheDocument();
    expect(writeText).toHaveBeenCalledWith("matrix:u/ben:h");
    writeText.mockRejectedValue(new Error("no"));
    fireEvent.click(button("Copy Cy's address"));
    expect(await screen.findByText(COPY_FAILED)).toBeInTheDocument();
    vi.unstubAllGlobals();
  });

  it("says how many a large room has and finds the others by name", async () => {
    await open({ ...ROOM, total: 500, found: 500 });
    expect(await screen.findByText(/^The first 3 of 500 people are shown/)).toBeInTheDocument();
    rust.roomPeople.mockResolvedValue({ ...ROOM, people: [], total: 500, found: 0 });
    const field = screen.getByRole("searchbox", { name: "Search people by name" });
    fireEvent.change(field, { target: { value: "zoe" } });
    expect(await screen.findByText("Nobody here has that name.")).toBeInTheDocument();
    expect(rust.roomPeople).toHaveBeenCalledWith("a", "!r:h", { named: "zoe", ask: false });
    expect(screen.getByRole("searchbox")).toHaveValue("zoe");
  });

  it("says when the server did not name everybody, and never of the device alone", async () => {
    const part = { ...ROOM, total: 40, complete: false };
    let answer: (room: RoomPeopleVm) => void = () => {};
    rust.roomPeople.mockResolvedValueOnce(part);
    rust.roomPeople.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
    render(<RoomPeople accountId="a" roomId="!r:h" />);
    await screen.findByRole("heading", { name: "People 40" });
    expect(screen.queryByText(/couldn't read everybody/)).toBeNull();
    await act(async () => answer(part));
    expect(screen.getByText(/couldn't read everybody.*3 of 40 people/)).toBeInTheDocument();
    expect(shownSentence({ ...ROOM, found: 201, total: 500 }, true)).toMatch(/3 of 201/);
    expect(shownSentence(ROOM, false)).toBeNull();
  });

  it("keeps the search typed while an invitation was on its way", async () => {
    await open({ ...ROOM, total: 500, found: 500 });
    let sent: () => void = () => {};
    rust.roomInvite.mockReturnValue(new Promise<void>((resolve) => (sent = resolve)));
    fireEvent.change(screen.getByLabelText("Invite someone"), { target: { value: "@dee:h" } });
    fireEvent.click(button("Invite"));
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "zoe" } });
    await act(async () => sent());
    await waitFor(() => expect(rust.roomPeople.mock.lastCall?.[2]).toMatchObject({ ask: true }));
    expect(rust.roomPeople.mock.lastCall?.[2]).toEqual({ named: "zoe", ask: true });
  });

  it("Escape in a field of the floating details closes the field alone", async () => {
    rust.roomPeople.mockResolvedValue(ROOM);
    render(
      <Sheet defaultOpen>
        <SheetContent>
          <SheetTitle>Details</SheetTitle>
          <RoomPeople accountId="a" roomId="!r:h" />
        </SheetContent>
      </Sheet>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Change the topic" }));
    fireEvent.keyDown(screen.getByRole("textbox", { name: /^Topic/ }), { key: "Escape" });
    expect(screen.queryByRole("textbox", { name: /^Topic/ })).toBeNull();
    expect(screen.getByRole("dialog", { name: "Details" })).toBeInTheDocument();
  });

  it("says why there is no list", async () => {
    rust.roomPeople.mockRejectedValue(refusal("room not found"));
    render(<RoomPeople accountId="a" roomId="!r:h" />);
    expect(await screen.findByRole("alert")).toHaveTextContent("room not found");
  });

  it("names everything it offers", async () => {
    const { container } = await open({ ...ROOM, total: 500, found: 500 });
    const result = await axe.run(container, { rules: { "color-contrast": { enabled: false } } });
    expect(result.violations).toEqual([]);
  });
});
