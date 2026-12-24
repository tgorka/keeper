/**
 * A person makes a topic and moves a page into it (graph-modules 8.3, D-71), over the real River and
 * the two drives of `studyRiver` (`dev/river-fixture.ts`).
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { enter, goHome, opened, rig, river } from "@/test/river-map-rig";
import { growRiver, studyRiver, TOPIC_DRIVES } from "../../../dev/river-fixture";
import type { RiverTransport, RiverTransportOptions } from "../../../dev/river-transport";
import { nextNumber, PLAIN_TAG } from "./topics";

vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

beforeEach(() => studyRiver());
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const OLD = "Topics need version 3 of the graph's profile, and this drive has version 2.";
const MOVE = "Move to another topic…";
const listOf = (name: string) => screen.getByRole("list", { name: `${name} entries` });

/** On from here to where the names lead, page by page of the bank. */
async function walk(...names: string[]) {
  for (const name of names) {
    const bank = () => [...document.querySelectorAll('[data-place="right"] .journey-title-text')];
    while (!bank().some((title) => title.textContent === name)) {
      const before = bank()[0];
      fireEvent.click(screen.getByRole("button", { name: "Next collections" }));
      await waitFor(() => expect(bank()[0]).not.toBe(before));
    }
    await enter(name);
  }
}
/** The map, walked to where the names lead. */
async function map(names: string[], options: RiverTransportOptions = {}) {
  const transport = rig({ domains: TOPIC_DRIVES, keep: true, ...options });
  await opened();
  await walk(...names);
  return transport;
}
/** The menu of the current stone, or of the row or stone `title`. */
async function menuOf(title?: string) {
  const shown = () => screen.getAllByText(title ?? "", { selector: SHOWN })[0];
  const on = title === undefined ? river() : await waitFor(shown);
  fireEvent.contextMenu(on, { clientX: 200, clientY: 180 });
  return within(await screen.findByRole("menu"));
}
const SHOWN = ".journey-face-name, .journey-title-text";
/** What a menu has of topics once its drives were asked. */
const topicItem = (menu: ReturnType<typeof within>, name: string) =>
  menu.findByRole("menuitem", { name });
const dialog = async () => within(await screen.findByRole("dialog"));
const field = (it: ReturnType<typeof within>, name: string) =>
  it.getByRole("textbox", { name }) as HTMLInputElement;
const type = (input: HTMLInputElement, value: string) =>
  fireEvent.change(input, { target: { value } });
/** Every edit asked for, with the drive it went to. */
const edits = ({ calls }: RiverTransport) =>
  calls
    .filter(({ operation }) => operation === "graph.edit")
    .map(({ input }) => input as { target: { domain: string }; edit: Record<string, unknown> })
    .map(({ target, edit }) => ({ in: target.domain, ...edit }));
/** The server took what waits: the map is read again. */
const accept = (transport: RiverTransport) => act(async () => void transport.accept());
const done = () => screen.findByTestId("journey-topic-done");

describe("a new topic", () => {
  it("is asked for in the wiki and made in one change, in the drive chosen", async () => {
    const transport = await map(["wiki"]);
    fireEvent.click(await topicItem(await menuOf(), "New topic in wiki…"));
    const it = await dialog();
    await waitFor(() => expect(field(it, "Name")).toHaveFocus());
    expect(it.getByRole("radio", { name: "alpha" })).toBeChecked();
    // The next ten after the last of the drive's own, where one has a number.
    await waitFor(() => expect(field(it, "Priority")).toHaveValue("40"));
    const make = it.getByRole("button", { name: "Make topic" });
    expect(make).toBeDisabled();
    type(field(it, "Name"), "Life at Home");
    expect(field(it, "Tag")).toHaveValue("life-at-home");
    type(field(it, "In one sentence, what it is about"), "Rooms, repairs and bills.");
    fireEvent.click(it.getByRole("radio", { name: "beta" }));
    await waitFor(() => expect(field(it, "Priority")).toHaveValue(""));
    type(field(it, "Priority"), "120");
    expect(make).toBeDisabled();
    type(field(it, "Priority"), "05");
    fireEvent.click(make);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(edits(transport)).toEqual([
      {
        in: "beta",
        kind: "add_topic",
        parent: "b-wiki",
        title: "Life at Home",
        tag: "life-at-home",
        description: "Rooms, repairs and bills.",
        priority: 5,
      },
    ]);
    expect(await done()).toHaveTextContent("New topic “Life at Home” in handbook");
    await accept(transport);
    // By its number, before the others.
    await waitFor(() =>
      expect(document.querySelector('[data-place="right"] .journey-title-text')).toHaveTextContent(
        "Life at Home",
      ),
    );
  });

  it("stands in a topic of one level, with that topic's tag before its own", async () => {
    const transport = await map(["wiki", "Study"]);
    fireEvent.click(await topicItem(await menuOf(), "New topic in Study…"));
    const it = await dialog();
    // Only alpha has it: no drive is asked for.
    expect(it.queryByRole("radio")).toBeNull();
    type(field(it, "Name"), "AI/ML");
    expect(field(it, "Tag")).toHaveValue("study/ai-ml");
    type(field(it, "Tag"), "study/machines");
    type(field(it, "Name"), "AI");
    expect(field(it, "Tag")).toHaveValue("study/machines");
    fireEvent.submit(field(it, "Name"));
    await waitFor(() => expect(edits(transport)).toHaveLength(1));
    // No sentence and no number is neither.
    expect(edits(transport)[0]).toEqual({
      in: "alpha",
      kind: "add_topic",
      parent: "a-study",
      title: "AI",
      tag: "study/machines",
    });
  });

  it("is refused at a third level, which is a plain tag", async () => {
    await map(["wiki", "Study"]);
    const off = await topicItem(await menuOf("Languages"), "New topic in Languages…");
    expect(off).toHaveAttribute("aria-disabled", "true");
    expect(off).toHaveAccessibleDescription(PLAIN_TAG);
    fireEvent.click(off);
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.keyDown(window, { key: "Escape" });

    fireEvent.click(await topicItem(await menuOf(), "New topic in Study…"));
    const it = await dialog();
    type(field(it, "Name"), "Polish");
    type(field(it, "Tag"), "study/languages/polish");
    fireEvent.click(it.getByRole("button", { name: "Make topic" }));
    expect(await it.findByRole("alert")).toHaveTextContent(PLAIN_TAG);
    // What was typed is still there.
    expect(field(it, "Name")).toHaveValue("Polish");
  });

  it("says which topic has its tag already", async () => {
    await map(["wiki"]);
    fireEvent.click(await topicItem(await menuOf(), "New topic in wiki…"));
    const it = await dialog();
    type(field(it, "Name"), "study");
    fireEvent.click(it.getByRole("button", { name: "Make topic" }));
    expect(await it.findByRole("alert")).toHaveTextContent("“Study” has the tag “study” already.");
  });

  it("past the tenth is advised against, and made", async () => {
    for (let i = 0; i < 7; i += 1)
      growRiver.folder(`a-t${i}`, `T${i}`, "a-wiki", { topic: `t${i}` });
    const transport = await map(["wiki"]);
    fireEvent.click(await topicItem(await menuOf(), "New topic in wiki…"));
    const it = await dialog();
    expect(await it.findByRole("note")).toHaveTextContent("alpha has 10 topics already.");
    type(field(it, "Name"), "Eleventh");
    fireEvent.click(it.getByRole("button", { name: "Make topic" }));
    await waitFor(() => expect(edits(transport)).toHaveLength(1));
  });

  it("is taken back by one press, waiting or not", async () => {
    const transport = await map(["wiki", "Study"]);
    const make = async () => {
      fireEvent.click(await topicItem(await menuOf(), "New topic in Study…"));
      const it = await dialog();
      type(field(it, "Name"), "Maths");
      fireEvent.click(it.getByRole("button", { name: "Make topic" }));
      return within(await done());
    };
    fireEvent.click((await make()).getByRole("button", { name: "Undo" }));
    await waitFor(async () =>
      expect(await done()).toHaveTextContent(
        /“Maths” is taken back.*Taken back before it was sent\./,
      ),
    );
    const line = await make();
    await accept(transport);
    await waitFor(() => expect(screen.getAllByText("Maths").length).toBeGreaterThan(0));
    fireEvent.click(line.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(edits(transport)).toHaveLength(4));
    await accept(transport);
    await waitFor(() => expect(screen.queryByText("Maths", { selector: SHOWN })).toBeNull());
  });
});

describe("a page moved", () => {
  const start = async (page: string) => {
    fireEvent.click(await topicItem(await menuOf(page), MOVE));
    return dialog();
  };

  it("leaves one stone, stands on the other, keeps its path and comes back by one press", async () => {
    const transport = await map(["wiki", "Study"]);
    const it = await start("Words to learn");
    // What it is in cannot be chosen, and stays above what is in that.
    const offered = await it.findAllByRole<HTMLInputElement>("radio");
    expect(offered.map((one) => [one.closest("label")?.textContent, one.disabled])).toEqual([
      ["Eventsevents", false],
      ["Hackathonsevents/hackathons", false],
      ["Study, where it isstudy", true],
      ["Languagesstudy/languages", false],
      ["Workwork", false],
    ]);
    const move = it.getByRole("button", { name: "Move" });
    expect(move).toBeDisabled();
    fireEvent.click(it.getByRole("radio", { name: /^Work/ }));
    fireEvent.click(move);
    const line = await done();
    expect(line).toHaveTextContent("“Words to learn” goes from Study to Work");
    // What its own text says of its tags is said once.
    expect(line).toHaveTextContent(
      "The file stays where it is. If it names its tags itself, it still says “study”.",
    );
    expect(line).toHaveFocus();
    await accept(transport);
    await waitFor(() => expect(within(listOf("Study")).queryByText("Words to learn")).toBeNull());
    await goHome();
    await walk("wiki", "Work");
    await within(listOf("Work")).findByText("Words to learn");
    await goHome();
    await walk("wiki", "guides");
    await within(listOf("guides")).findByText("Words to learn");

    fireEvent.click(within(await done()).getByRole("button", { name: "Undo" }));
    await waitFor(async () =>
      expect(await done()).toHaveTextContent("“Words to learn” is back in Study"),
    );
    await accept(transport);
    await goHome();
    await walk("wiki", "Study");
    await within(listOf("Study")).findByText("Words to learn");
    expect(edits(transport)).toEqual([
      { in: "alpha", kind: "move_topic", node_id: "af-words", from: "study", to: "work" },
      { in: "alpha", kind: "move_topic", node_id: "af-words", from: "work", to: "study" },
    ]);
    // INV-2: nothing was asked of a drive's files.
    expect(transport.calls.filter(({ operation }) => operation.startsWith("files."))).toEqual([]);
  });

  it("is taken back before it was sent, and nothing is left to send", async () => {
    const transport = await map(["wiki", "Study"]);
    const it = await start("Words to learn");
    fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    fireEvent.click(within(await done()).getByRole("button", { name: "Undo" }));
    await waitFor(async () =>
      expect(await done()).toHaveTextContent("Taken back before it was sent."),
    );
    expect(transport.accept()).toEqual(["af-words"]);
    expect(await done()).toHaveFocus();
    fireEvent.click(within(await done()).getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(screen.queryByText(/is back in Study/)).toBeNull());
    await within(listOf("Study")).findByText("Words to learn");
  });

  it("is in its new topic for the next menu too, while the move waits", async () => {
    const transport = await map(["wiki", "Study"]);
    const first = await start("Words to learn");
    fireEvent.click(await first.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(first.getByRole("button", { name: "Move" }));
    fireEvent.click(within(await done()).getByRole("button", { name: "Dismiss" }));
    const it = await start("Words to learn");
    expect(await it.findByRole("radio", { name: /^Work, where it is/ })).toBeDisabled();
    expect(it.queryByRole("group", { name: "It leaves" })).toBeNull();
    fireEvent.click(it.getByRole("radio", { name: /^Study/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    expect(await done()).toHaveTextContent("Taken back before it was sent.");
    expect(edits(transport)[1]).toMatchObject({ from: "work", to: "study" });
  });

  it("into what is in its topic says that the topic lists it still", async () => {
    await map(["wiki", "Study"]);
    const it = await start("Words to learn");
    fireEvent.click(await it.findByRole("radio", { name: /^Languages/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    expect(await done()).toHaveTextContent("Study lists it still, as all that is in it.");
  });

  it("gives the focus back to its row when nothing was done", async () => {
    await map(["wiki", "Study"]);
    const row = await within(listOf("Study")).findByRole("link", { name: /Words to learn/ });
    row.focus();
    const it = await start("Words to learn");
    await waitFor(() => expect(it.getByRole("radio", { name: /^Events/ })).toHaveFocus());
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(row).toHaveFocus());
  });

  describe("when Undo is answered late", () => {
    /** Moved, and Undo pressed: what answers it is given later. */
    const undoing = async () => {
      let give: (answer: object) => void = () => {};
      let held = false;
      await map(["wiki", "Study"], {
        answer: (operation) =>
          held && operation === "graph.edit"
            ? new Promise((given) => {
                give = given;
              })
            : undefined,
      });
      const it = await start("Words to learn");
      fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
      fireEvent.click(it.getByRole("button", { name: "Move" }));
      const line = within(await done());
      held = true;
      fireEvent.click(line.getByRole("button", { name: "Undo" }));
      return { line, answer: (given: object) => act(async () => give(given)) };
    };

    it("leaves what was asked meanwhile as it is", async () => {
      const { answer } = await undoing();
      fireEvent.click(await topicItem(await menuOf(), "New topic in Study…"));
      const it = await dialog();
      type(field(it, "Name"), "Maths");
      await answer({ ok: true, kept: false, sentence: "Taken back before it was sent." });
      expect(field(it, "Name")).toHaveValue("Maths");
    });

    it("stays dismissed, and what refused it is said all the same", async () => {
      const { line, answer } = await undoing();
      fireEvent.click(line.getByRole("button", { name: "Dismiss" }));
      await answer({ ok: false, kept: false, sentence: "It has no tag “work”." });
      expect(screen.queryByTestId("journey-topic-done")).toBeNull();
      expect(await screen.findByRole("alert")).toHaveTextContent("It has no tag “work”.");
    });
  });

  it("goes back to the tag it had, though no topic is of that name", async () => {
    const transport = await map(["wiki", "Study"]);
    const it = await start("Verbs");
    fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    fireEvent.click(within(await done()).getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(edits(transport)).toHaveLength(2));
    expect(edits(transport)[1]).toMatchObject({ from: "work", to: "study/languages/polish" });
  });

  it("in two topics says which one it leaves, and that it stays in the other", async () => {
    // Where it lies, as on the topic's stone.
    const transport = await map(["wiki", "guides"]);
    const it = await start("Course book");
    const leaves = within(it.getByRole("group", { name: "It leaves" }));
    expect(leaves.getAllByRole("radio")).toHaveLength(2);
    expect(leaves.getByRole("radio", { name: /study\/courses/ })).toBeChecked();
    fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    expect(await done()).toHaveTextContent(
      "It is in Study by “study/languages” too, and stays there.",
    );
    expect(edits(transport)[0]).toMatchObject({ from: "study/courses", to: "work" });
  });

  it("that is there by its folder alone has no tag to change, and it says so", async () => {
    await map(["wiki", "Study"]);
    const off = await topicItem(await menuOf("Timetable"), MOVE);
    expect(off).toHaveAttribute("aria-disabled", "true");
    expect(off).toHaveAccessibleDescription(/^It is in “Study” because it lies in that folder\./);
  });

  it("keeps the dialog and what was chosen when it is refused", async () => {
    await map(["wiki", "Study"], {
      answer: (operation) =>
        operation === "graph.edit"
          ? { ok: false, kept: false, sentence: "The previous change is still being sent." }
          : undefined,
    });
    const it = await start("Words to learn");
    fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    expect(await it.findByRole("alert")).toHaveTextContent("is still being sent");
    expect(it.getByRole("radio", { name: /^Work/ })).toBeChecked();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("is a proposal where the page may only propose, with nothing to take back", async () => {
    await map(["wiki", "Study"], { door: "web" });
    const it = await start("Words to learn");
    fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    const line = await done();
    expect(line).toHaveTextContent("Proposed — decide it in keeper.");
    expect(within(line).queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("where topics cannot be", () => {
  it("has both acts off in a drive of an older profile, and says why", async () => {
    studyRiver({ beta: 2 });
    growRiver.folder("b-support", "Support", "b-wiki", { topic: "support", priority: 1 });
    growRiver.file("b-support", "bf-answer", "First answer");
    await map(["wiki", "Support"]);
    const make = await topicItem(await menuOf(), "New topic in Support…");
    expect(make).toHaveAttribute("aria-disabled", "true");
    expect(make).toHaveAccessibleDescription(OLD);
    // Keys reach it, to have it read.
    fireEvent.keyDown(window, { key: "ArrowUp" });
    for (let i = 0; i < 4 && document.activeElement !== make; i += 1) {
      fireEvent.keyDown(window, { key: "ArrowUp" });
    }
    expect(make).toHaveFocus();
    fireEvent.click(make);
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.keyDown(window, { key: "Escape" });
    await goHome();
    await walk("wiki", "Work");
    const move = await topicItem(await menuOf("Shifts"), MOVE);
    expect(move).toHaveAttribute("aria-disabled", "true");
    expect(move).toHaveAccessibleDescription(OLD);
  });

  it("lists that drive with its reason where another can", async () => {
    studyRiver({ beta: 2 });
    await map(["wiki"]);
    fireEvent.click(await topicItem(await menuOf(), "New topic in wiki…"));
    const it = await dialog();
    expect(it.getByRole("radio", { name: /^alpha/ })).toBeChecked();
    const beta = it.getByRole("radio", { name: /^beta/ });
    expect(beta).toBeDisabled();
    expect(beta.closest("label")).toHaveTextContent(OLD);
  });

  const read = () =>
    act(async () => {
      await new Promise((over) => setTimeout(over, 40));
    });

  it("says of a folder that only has a topic's name that it is none", async () => {
    // One stone by its name; in beta it is a folder with some tag.
    growRiver.folder("b-study", "Study", "b-wiki", { tags: ["ideas"] });
    await map(["wiki", "Study"]);
    fireEvent.click(await topicItem(await menuOf(), "New topic in Study…"));
    const it = await dialog();
    const beta = it.getByRole("radio", { name: /^beta/ });
    expect(beta).toBeDisabled();
    expect(beta.closest("label")).toHaveTextContent("In this drive “Study” is no topic.");
  });

  it("lists a drive that could not be read, and has the act for the other", async () => {
    let fails = false;
    await map(["wiki"], {
      answer: (operation, input) => {
        const { target } = input as { target?: { domain: string } };
        if (fails && operation === "graph.view_node" && target?.domain === "beta") {
          throw new Error("it could not be read");
        }
        return undefined;
      },
    });
    fails = true;
    fireEvent.click(await topicItem(await menuOf(), "New topic in wiki…"));
    const it = await dialog();
    expect(it.getByRole("radio", { name: /^alpha/ })).toBeChecked();
    expect(it.getByRole("radio", { name: /^beta/ }).closest("label")).toHaveTextContent(
      "keeper could not read this drive now.",
    );
  });

  it("comes last in the menu, so that nothing there before it moves", async () => {
    await map(["wiki", "Study"]);
    const menu = await menuOf("Words to learn");
    const before = menu.getAllByRole("menuitem").map((one) => one.textContent);
    await topicItem(menu, MOVE);
    expect(menu.getAllByRole("menuitem").map((one) => one.textContent)).toEqual([
      ...before.filter((one) => one !== MOVE),
      MOVE,
    ]);
  });

  it("says nothing of topics on what has nothing to do with them, and asks no more of it", async () => {
    growRiver.file("a-guides", "af-plain", "Plain page", "2026-12-24", { extension: "md" });
    const transport = await map(["wiki", "guides"]);
    for (const title of [undefined, "Plain page"]) {
      transport.calls.length = 0;
      const menu = await menuOf(title);
      await read();
      expect(menu.getByRole("menuitem", { name: "Copy name" })).toBeInTheDocument();
      expect(menu.queryByRole("menuitem", { name: /topic/ })).toBeNull();
      // A stone's entry for an address asks what its drive takes (D-93), and of topics nothing.
      const asked = transport.calls.map(({ operation }) => operation);
      expect(asked.sort()).toEqual(
        title === undefined ? ["accounts.domains", "graph.view_node"] : ["graph.view_node"],
      );
      fireEvent.keyDown(window, { key: "Escape" });
    }
  });

  it("moves a folder a topic only tags, in the drive chosen", async () => {
    const transport = await map(["wiki", "Events"]);
    fireEvent.click(await topicItem(await menuOf("Posters"), MOVE));
    const it = await dialog();
    expect(it.getByRole("radio", { name: "alpha" })).toBeChecked();
    await waitFor(() => expect(it.getByRole("radio", { name: /^Hackathons/ })).toHaveFocus());
    const beta = it.getByRole("radio", { name: "beta" });
    beta.focus();
    fireEvent.click(beta);
    // The other drive's topics, not those of the first; the focus stays where the drive was chosen.
    await waitFor(() => expect(it.queryByRole("radio", { name: /^Study/ })).toBeNull());
    await it.findByRole("radio", { name: /^Work/ });
    expect(beta).toHaveFocus();
    fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
    fireEvent.click(it.getByRole("button", { name: "Move" }));
    expect(await done()).toHaveTextContent("The folder stays where it is.");
    expect(edits(transport)).toEqual([
      { in: "beta", kind: "move_topic", node_id: "b-posters", from: "events", to: "work" },
    ]);
  });
});

it("has dialogs and a line that a screen reader can use", async () => {
  await map(["wiki", "Study"]);
  const check = async (node: Element) => {
    const { violations } = await axe.run(node, { rules: { "color-contrast": { enabled: false } } });
    expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);
  };
  const menu = await menuOf("Words to learn");
  await topicItem(menu, MOVE);
  await check(screen.getByRole("menu"));
  fireEvent.click(menu.getByRole("menuitem", { name: MOVE }));
  const it = await dialog();
  fireEvent.click(await it.findByRole("radio", { name: /^Work/ }));
  await check(screen.getByRole("dialog"));
  fireEvent.click(it.getByRole("button", { name: "Move" }));
  await check(await done());
  fireEvent.click(await topicItem(await menuOf(), "New topic in Study…"));
  await check(await screen.findByRole("dialog"));
});

it("offers the next ten after the last number, and none where nothing has one", () => {
  const of = (number: number | null) => ({ tag: "t", title: "T", number });
  expect(nextNumber([of(10), of(35), of(null)])).toBe(40);
  expect(nextNumber([of(0)])).toBe(10);
  expect(nextNumber([of(95)])).toBe(99);
  expect(nextNumber([of(null)])).toBeNull();
  expect(nextNumber([])).toBeNull();
});
