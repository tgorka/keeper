/**
 * The conversations of linked machines in the agents' sidebar (AA/AD-11, A2-REQ-05..07): each with its
 * machine's name, opened there and changed by nothing, and with their age once the machine is silent.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, it } from "vitest";
import { formatRoomTimestamp } from "@/lib/format-time";
import {
  alt,
  asked,
  draw,
  inside,
  key,
  last,
  lastCall,
  list,
  press,
  ready,
  row,
} from "@/test/companion-rig";
import { companionLinked, companionThread } from "../../../dev/companion-fixture";

/** This device's conversations: one of the same id as one of birch's. */
const mine = (now: number) => [
  companionThread("t-berths", { title: "Draw the berth map", updatedAtMs: now }),
  companionThread("t-dates", { title: "Move the dates", state: "needs_you", needs: "question" }),
];

async function linked() {
  const now = Date.now();
  const others = companionLinked(now);
  await draw({ threads: mine(now), linked: others });
  await ready();
  return { now, cedar: others.machines[1] };
}

it("stand with their machine's name, in projects of their own", async () => {
  const { now, cedar } = await linked();
  expect(row(/^Orchard · birch, 2 conversations/)).toBeInTheDocument();
  expect(row(/^Orchard · cedar, 1 conversation/)).toBeInTheDocument();
  expect(row(/^Harbor plan, 2 conversations/)).toBeInTheDocument();
  expect(row(/^Graft the old pear trees, Needs you, birch, 3m/)).toBeInTheDocument();
  // cedar does not answer: how it was, and from when.
  const at = formatRoomTimestamp(cedar.heardAtMs ?? 0, now);
  const old = row(/^Mend the greenhouse roof/);
  expect(old).toHaveAccessibleName(expect.stringContaining(`Needs you, as of ${at}, cedar`));
  expect(old).toHaveClass("text-muted-foreground");
  expect(within(list()).getByText(`cedar does not answer. Its list is from ${at}.`)).toBeVisible();
  expect(within(list()).queryByText(/birch does not/)).toBeNull();
});

it("counts who needs the person now, and one of an older list beside them, never as live", async () => {
  await linked();
  const needs = within(list()).getByRole("button", { name: /^Needs you/ });
  expect(needs).toHaveAccessibleName("Needs you, 2, 1 more by an older list");
  expect(needs).toHaveTextContent("+12");
  // The menu's own badge counts what is so now.
  expect(screen.getByRole("button", { name: /^Companion/ })).toHaveAccessibleName(
    "Companion, 2 need you",
  );
  press(needs);
  const tree = screen.getByRole("tree", { name: "Needs you" });
  const rows = within(tree).getAllByRole("treeitem");
  expect(rows.map((one) => one.dataset.thread)).toEqual(["t-graft", "t-dates", "t-roof"]);
  expect(rows[2]).toHaveTextContent(/as of/);
  // Where the lists show no projects each row says its machine.
  expect(rows[0]).toHaveTextContent("birch · Orchard");
});

it("opens one with its machine, and tells two of the same id apart", async () => {
  await linked();
  press(row(/^Count the seedlings/));
  await waitFor(() =>
    expect(lastCall("open")?.input).toEqual({ threadId: "t-berths", environmentId: "env-birch" }),
  );
  act(() => inside.say({ threadId: "t-berths", environmentId: "env-birch" }));
  await waitFor(() => expect(row(/^Count the seedlings/)).toHaveAttribute("aria-current", "true"));
  expect(row(/^Draw the berth map/)).not.toHaveAttribute("aria-current");

  // This device's is opened as ever, by its id alone.
  press(row(/^Draw the berth map/));
  await waitFor(() => expect(lastCall("open")?.input).toEqual({ threadId: "t-berths" }));
  act(() => inside.say({ threadId: "t-berths", environmentId: "env-fixture" }));
  await waitFor(() => expect(row(/^Draw the berth map/)).toHaveAttribute("aria-current", "true"));
  expect(row(/^Count the seedlings/)).not.toHaveAttribute("aria-current");
});

it("offers to open one, on the stone or in the whole window, and nothing that changes it", async () => {
  await linked();
  const line = row(/^Graft the old pear trees/);
  act(() => line.focus());
  key("F10", { shiftKey: true });
  const details = await screen.findByRole("region", { name: "Graft the old pear trees" });
  const acts = within(details)
    .getAllByRole("button")
    .map((one) => one.dataset.item)
    .filter((item) => item !== "back");
  expect(acts).toContain("act:open");
  expect(acts.filter((item) => !/^act:(open|elsewhere-(stone|here))$/.test(item ?? ""))).toEqual(
    [],
  );
  expect(details).toHaveTextContent("This conversation is on birch.");
  expect(within(details).getByText("Machine").nextElementSibling).toHaveTextContent("birch");
  press(within(details).getByRole("button", { name: "Open conversation" }));
  await waitFor(() =>
    expect(lastCall("open")?.input).toEqual({ threadId: "t-graft", environmentId: "env-birch" }),
  );
  const changes = asked.filter(({ operation }) =>
    /organize|save|send|stop/.test(operation.replace("companion.", "")),
  );
  expect(changes).toEqual([]);

  // One of this device's keeps every act it had, under the same id as birch's.
  key("Escape");
  fireEvent.contextMenu(row(/^Draw the berth map/));
  press(await screen.findByRole("button", { name: "Settle" }));
  await waitFor(() =>
    expect(
      last(asked.filter(({ operation }) => operation === "companion.organize"))?.input,
    ).toEqual({ threadId: "t-berths", environmentId: "env-fixture", change: "settle" }),
  );
  await waitFor(() => expect(screen.queryByRole("treeitem", { name: /^Draw the/ })).toBeNull());
  expect(row(/^Count the seedlings/)).toBeInTheDocument();
});

it("are found by their machine's name", async () => {
  await linked();
  alt("/");
  fireEvent.change(screen.getByRole("searchbox"), { target: { value: "birch pear" } });
  const found = await screen.findByRole("tree", { name: "Conversations found" });
  const rows = within(found).getAllByRole("treeitem");
  expect(rows.map((one) => one.dataset.thread)).toEqual(["t-graft"]);
});

it("says of each machine how it stands and how many it has", async () => {
  await linked();
  press(within(list()).getByRole("button", { name: "Machines" }));
  const machines = screen.getByRole("region", { name: "Machines" });
  expect(machines).toHaveTextContent(/This device.*2 active/);
  expect(machines).toHaveTextContent(/birch2 active · Linked in T3 Code/);
  expect(machines).toHaveTextContent(
    /cedar1 active · cedar does not answer\. Its list is from .*\./,
  );
});

it("are left out until the person switches them on, and the list says so in one line", async () => {
  const now = Date.now();
  await draw({ threads: mine(now), linked: companionLinked(now), others: false });
  await ready();
  const calls = asked.filter(({ operation }) => operation === "companion.threads");
  expect(calls.some(({ input }) => input.machines === true)).toBe(true);
  expect(
    within(list()).getByText(
      "The conversations of 2 other machines are left out. You can show them in Settings › Companion.",
    ),
  ).toBeVisible();
  expect(screen.queryByRole("treeitem", { name: /birch|cedar/ })).toBeNull();
  // The list itself switches nothing on.
  expect(asked.some(({ operation }) => operation === "companion.other_machines")).toBe(false);
});

it("are not spoken of where there is none", async () => {
  await draw({ threads: mine(Date.now()) });
  await ready();
  expect(within(list()).queryByText(/left out/)).toBeNull();
});
