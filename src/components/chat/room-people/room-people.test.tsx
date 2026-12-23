import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { timelineStore } from "@/lib/stores/timeline";
import { COPY_FAILED } from "./person-row";
import { bridgedSentence, RoomPeople, shownSentence, TOPIC_FAILED, UNSETTLED } from "./room-people";
import { whoOf } from "./who";

const rust = vi.hoisted(() => ({
  roomPeople: vi.fn(),
  roomPersonRemove: vi.fn(),
  roomRename: vi.fn(),
  roomInvite: vi.fn(),
  roomSetTopic: vi.fn(),
}));
vi.mock("@/lib/ipc/messenger/rooms", () => rust);
const report = vi.hoisted(() => vi.fn());
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: report }));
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
  settled: true,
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
  await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(room.complete ? 1 : 2));
  return drawn;
}
const button = (name: string) => screen.getByRole("button", { name });
const refusal = (message: string) => ({ code: "sendFailed", message, accountId: null });

beforeEach(() => {
  report.mockClear();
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

  it("reads this device first and the server once after, where that does not know everybody", async () => {
    await open({ ...ROOM, total: 40, complete: false });
    expect(rust.roomPeople.mock.calls).toEqual([
      ["a", "!r:h", { named: undefined, ask: false }],
      ["a", "!r:h", { named: undefined, ask: true }],
    ]);
  });

  it("asks no server about a room this device knows, whatever its timeline shows", async () => {
    await open(ROOM);
    const add = (item: object) =>
      act(() => timelineStore.getState().applyBatch({ ops: [{ op: "pushBack", item }] } as never));
    add({ kind: "message", key: "v1-1" });
    await new Promise((resolve) => setTimeout(resolve, 250));
    expect(rust.roomPeople).toHaveBeenCalledTimes(1);
    add({ kind: "other", key: "v1-2" });
    await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(2));
    expect(rust.roomPeople.mock.calls.every(([, , { ask }]) => !ask)).toBe(true);
  });

  it("asks the server again only once somebody came or went", async () => {
    const part = { ...ROOM, total: 40, complete: false };
    await open(part);
    const servers = () => rust.roomPeople.mock.calls.filter(([, , { ask }]) => ask).length;
    const other = (key: string) =>
      act(() =>
        timelineStore
          .getState()
          .applyBatch({ ops: [{ op: "pushBack", item: { kind: "other", key } }] } as never),
      );
    other("v1-1");
    await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(3));
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(servers()).toBe(1);
    rust.roomPeople.mockResolvedValue({ ...part, total: 41 });
    other("v1-2");
    await waitFor(() => expect(servers()).toBe(2));
  });

  it("asks nothing while the window is hidden, and once when it is seen again", async () => {
    const sight = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    rust.roomPeople.mockResolvedValue({ ...ROOM, total: 40, complete: false });
    render(<RoomPeople accountId="a" roomId="!r:h" />);
    await new Promise((resolve) => setTimeout(resolve, 250));
    expect(rust.roomPeople).not.toHaveBeenCalled();
    sight.mockReturnValue("visible");
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(2));
    sight.mockRestore();
  });

  it("writes the kind of a failure to the log, and neither who nor what was said", async () => {
    await open(ROOM);
    const told = "@ben:h was not removed. The server refused it: matrix:u/ben:h is busy.";
    rust.roomPersonRemove.mockRejectedValue(refusal(told));
    rust.roomInvite.mockRejectedValue(refusal(told));
    rust.roomSetTopic.mockRejectedValue(refusal(told));
    rust.roomPeople.mockRejectedValue(refusal(told));
    fireEvent.change(screen.getByLabelText("Invite someone"), { target: { value: "@ben:h" } });
    fireEvent.click(button("Invite"));
    expect(await screen.findByRole("alert")).toHaveTextContent(told);
    fireEvent.click(button("Change the topic"));
    fireEvent.change(screen.getByRole("textbox", { name: /^Topic/ }), { target: { value: "x" } });
    fireEvent.click(button("Save"));
    await waitFor(() => expect(rust.roomSetTopic).toHaveBeenCalled());
    fireEvent.click(button("Remove Ben, @ben:h"));
    fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
    await waitFor(() => expect(report.mock.calls.length).toBeGreaterThanOrEqual(3));
    const said = report.mock.calls.map(
      ([source, error]) => `${source} ${String(error?.message ?? JSON.stringify(error))}`,
    );
    expect(said.join()).toContain("sendFailed");
    expect(said.join()).not.toMatch(/ben|matrix:|busy/);
  });

  it("offers a member nothing the room does not let them do", async () => {
    await open(locked(ROOM));
    expect(screen.queryByLabelText("Invite someone")).toBeNull();
    const names = screen.getAllByRole("button").map((one) => one.getAttribute("aria-label"));
    expect(names).toEqual([
      "Copy the address of Ana, @ana:h",
      "Copy the address of Ben, @ben:h",
      "Copy the address of Cy, @cy:h",
    ]);
  });

  it.each([
    [true, /written after you invite them, and nothing from before/],
    [false, /can also read what was written before/],
  ])("says what somebody invited can read of before: encrypted %s", async (encrypted, reads) => {
    await open({ ...ROOM, encrypted });
    expect(screen.getByLabelText("Invite someone")).toHaveAccessibleDescription(reads);
  });

  it("promises nothing about before while it is not known", async () => {
    await open(ROOM);
    expect(screen.getByLabelText("Invite someone")).not.toHaveAccessibleDescription();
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

  it("says why nothing can be changed while nobody knows whose room it is, and tries again", async () => {
    await open(locked({ ...ROOM, settled: false }));
    const said = await screen.findByRole("alert");
    expect(said).toHaveTextContent(UNSETTLED);
    rust.roomPeople.mockResolvedValue(ROOM);
    fireEvent.click(within(said).getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("button", { name: "Change the name" })).toBeInTheDocument();
    expect(screen.queryByText(UNSETTLED)).toBeNull();
  });

  it("asks the device alone, once, for each search", async () => {
    await open({ ...ROOM, total: 500, found: 500 });
    rust.roomPeople.mockClear();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "be" } });
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "ben" } });
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(rust.roomPeople.mock.calls).toEqual([["a", "!r:h", { named: "ben", ask: false }]]);
  });

  it("asks before it removes somebody, by name and address", async () => {
    await open(ROOM);
    button("Remove Ben, @ben:h").focus();
    fireEvent.click(button("Remove Ben, @ben:h"));
    const dialog = await screen.findByRole("alertdialog", { name: "Remove Ben?" });
    expect(dialog).toHaveTextContent("@ben:h");
    expect(rust.roomPersonRemove).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await waitFor(() => expect(button("Remove Ben, @ben:h")).toHaveFocus());
    expect(rust.roomPersonRemove).not.toHaveBeenCalled();

    fireEvent.click(button("Remove Ben, @ben:h"));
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
    fireEvent.click(button("Take back the invitation of Cy, @cy:h"));
    fireEvent.click(await screen.findByRole("button", { name: "Take back" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("@cy:h was not removed. No.");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    // In the question, and in the list still.
    expect(screen.getAllByText("@cy:h")).toHaveLength(2);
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
    rust.roomSetTopic.mockRejectedValueOnce({ code: "internal", message: "?" });
    fireEvent.click(button("Save"));
    expect(await screen.findByRole("alert")).toHaveTextContent(TOPIC_FAILED);
    rust.roomSetTopic.mockRejectedValueOnce(refusal("The topic was not changed. No."));
    fireEvent.click(button("Save"));
    expect(await screen.findByText("The topic was not changed. No.")).toBeInTheDocument();
  });

  it("invites somebody and reads the list again, or names who was not invited", async () => {
    await open(ROOM);
    const field = screen.getByLabelText("Invite someone");
    fireEvent.change(field, { target: { value: " @dee:h " } });
    rust.roomInvite.mockRejectedValueOnce(
      refusal("@dee:h was not invited. The server refused it."),
    );
    fireEvent.click(button("Invite"));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "@dee:h was not invited. The server refused it.",
    );
    fireEvent.click(button("Invite"));
    expect(await screen.findByText("Invited @dee:h.")).toBeInTheDocument();
    expect(rust.roomInvite).toHaveBeenLastCalledWith("a", "!r:h", "@dee:h");
    expect(field).toHaveValue("");
    await waitFor(() => expect(rust.roomPeople).toHaveBeenCalledTimes(2));
  });

  it("draws what hides in a name, and keeps it from the address beside it", async () => {
    // A name that would turn the letters after it around, and one of nothing that is seen.
    const lying = person("@eve:h", "Ben\u202e \u200b)h:nab@(");
    const blank = person("@mal:h", " \u2003 ");
    await open({ ...ROOM, people: [ANA, lying, blank] });
    const [, eve, mal] = screen.getAllByRole("listitem");
    // Another alphabet's letter is spelled by its number.
    expect(whoOf({ name: "Ben", userId: "@b\u0435n:h" })).toBe("Ben, @b\\u{435}n:h");
    expect(eve?.textContent).not.toMatch(/[\u202e\u200b]/);
    expect(within(eve as HTMLElement).getByText(/^Ben\ufffd/).tagName).toBe("BDI");
    const address = within(eve as HTMLElement).getByText("@eve:h");
    expect(address).toHaveAttribute("dir", "ltr");
    expect(address).toHaveClass("font-mono");
    expect(within(mal as HTMLElement).getAllByText("@mal:h")).toHaveLength(2);
    const remove = within(eve as HTMLElement).getByRole("button", { name: /^Remove/ });
    expect(remove.getAttribute("aria-label")).toMatch(/^Remove Ben\ufffd.*, @eve:h$/);

    rust.roomPersonRemove.mockRejectedValue(refusal("The server refused it: \u202eno."));
    fireEvent.click(remove);
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByText("@eve:h")).toHaveAttribute("dir", "ltr");
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("refused it: \ufffdno.");
    expect(dialog.textContent).not.toMatch(/[\u202e\u200b]/);
  });

  it("does an act once, though it is asked for twice in the same tick", async () => {
    await open(ROOM);
    const never = new Promise<void>(() => {});
    rust.roomRename.mockReturnValue(never);
    rust.roomInvite.mockReturnValue(never);
    rust.roomPersonRemove.mockReturnValue(never);
    const twice = (press: () => void) =>
      act(() => {
        press();
        press();
      });
    fireEvent.click(button("Change the name"));
    const name = screen.getByRole("textbox", { name: /^Name/ });
    fireEvent.change(name, { target: { value: "Crew" } });
    twice(() => name.closest("form")?.requestSubmit());
    expect(rust.roomRename).toHaveBeenCalledTimes(1);

    const invite = screen.getByLabelText("Invite someone");
    fireEvent.change(invite, { target: { value: "@dee:h" } });
    twice(() => invite.closest("form")?.requestSubmit());
    expect(rust.roomInvite).toHaveBeenCalledTimes(1);

    fireEvent.click(button("Remove Ben, @ben:h"));
    const remove = await screen.findByRole("button", { name: "Remove" });
    twice(() => remove.click());
    expect(rust.roomPersonRemove).toHaveBeenCalledTimes(1);
  });

  it("copies an address as a note's handles writes it, and says when it could not", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
    await open(ROOM);
    fireEvent.click(button("Copy the address of Ben, @ben:h"));
    expect(await screen.findByText("matrix:u/ben:h")).toBeInTheDocument();
    expect(writeText).toHaveBeenCalledWith("matrix:u/ben:h");
    writeText.mockRejectedValue(new Error("no"));
    fireEvent.click(button("Copy the address of Cy, @cy:h"));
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
    // Somebody was invited, so this device does not know everybody.
    await open({ ...ROOM, total: 500, found: 500, complete: false });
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
    // From its buttons too.
    for (const name of ["Save", "Cancel"]) {
      fireEvent.click(button("Change the topic"));
      fireEvent.keyDown(button(name), { key: "Escape" });
      expect(screen.queryByRole("textbox", { name: /^Topic/ })).toBeNull();
      expect(screen.getByRole("dialog", { name: "Details" })).toBeInTheDocument();
    }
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
