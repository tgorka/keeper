/**
 * The map says more as somebody comes closer (D-72): a stone its sentence, an opened stone its
 * overview, each marked when a model wrote it. The real River over the fixture's drives of modules
 * (`shapeRiver`), whose folders have texts of every kind and state.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import type { GraphNodeTextVm } from "@/lib/core/gen/operations";
import { enter, pressStone, rig, river, shellWith } from "@/test/river-map-rig";
import {
  growRiver,
  MODULE_IDS,
  RIVER_DOMAIN,
  shapeRiver,
  TEAM_DOMAIN,
} from "../../../dev/river-fixture";
import type { RiverTransportOptions } from "../../../dev/river-transport";
import { STONE_OVERVIEW } from "./pressed";
import RiverView from "./river-view";
import { markOf } from "./said";

vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

/** What a text's box would measure: jsdom lays nothing out. */
function measured(whole: number, seen: number) {
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(whole);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(seen);
}

beforeEach(() => shapeRiver());
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const both = { domains: [RIVER_DOMAIN, TEAM_DOMAIN], keep: true };
const mine = { domains: [RIVER_DOMAIN], keep: true };

async function map(options: RiverTransportOptions = both, ...names: string[]) {
  const transport = rig(options);
  const view = render(<RiverView shell={shellWith(undefined)} />);
  await screen.findByRole("list", { name: / entries$/ });
  for (const name of names) await enter(name);
  return { transport, view };
}
const stone = (title: string) => {
  const found = [...document.querySelectorAll<HTMLElement>(".journey-stone")].find(
    (one) => one.querySelector(".journey-title-text")?.textContent === title,
  );
  if (found === undefined) throw new Error(`no stone ${title}`);
  return found;
};
const said = (at: HTMLElement) => at.querySelector<HTMLElement>(".journey-said");
/** The text of `at` a person sees, without what only a screen reader is told. */
const seen = (at: HTMLElement | null) => {
  const copy = at?.cloneNode(true) as HTMLElement | undefined;
  for (const hidden of copy?.querySelectorAll(".sr-only") ?? []) hidden.remove();
  return copy?.textContent;
};
const more = () => screen.queryByRole("button", { name: "Whole overview" });

describe("a stone's sentence", () => {
  it("stands in place of the names of what it holds, and a stone without one is as it was", async () => {
    await map();
    const inbox = stone("inbox");
    expect(seen(said(inbox))).toBe("What came in and waits for its place.");
    expect(inbox.querySelector(".journey-names, .journey-counts")).toBeNull();
    cleanup();
    growRiver.say("m-inbox", { description: undefined });
    await map(mine);
    expect(said(stone("inbox"))).toBeNull();
    expect(stone("inbox").querySelector(".journey-names, .journey-counts")).not.toBeNull();
  });

  it("is cut after two lines, whole on hover, and told with the stone's name", async () => {
    await map();
    const tasks = stone("tasks");
    const text = said(tasks) as HTMLElement;
    expect(text.style.webkitLineClamp).toBe("2");
    expect(text.title).toMatch(/^Everything that waits for somebody.*end of the month\.$/);
    expect(within(tasks).getByRole("button")).toHaveAccessibleDescription(
      /^Written by a model\.\s*Everything that waits/,
    );
  });

  it("is the first drive's that has one, as the stone's name is", async () => {
    await map();
    expect(seen(said(stone("wiki")))).toBe("What I know and want to find again.");
    cleanup();
    growRiver.say(MODULE_IDS.wiki, { description: undefined });
    await map();
    expect(seen(said(stone("wiki")))).toBe("How the team works.");
  });

  it("stands beside the row of a stone that lists records", async () => {
    growRiver.say(MODULE_IDS.wiki, { view: { mode: "records", rows: 2 } });
    await map(mine);
    const wiki = stone("wiki");
    expect(said(wiki)).not.toBeNull();
    expect(within(wiki).getByRole("link")).toHaveTextContent("Harbor notes");
  });

  it("is said by the stone somebody came from too", async () => {
    await map(mine, "wiki", "journal");
    const parent = stone("wiki");
    expect(parent.dataset.place).toBe("parent");
    expect(seen(said(parent))).toBe("What I know and want to find again.");
    expect(parent).toHaveTextContent("3 items");
  });

  it("changes with its drive", async () => {
    const { transport } = await map();
    growRiver.say("m-inbox", { description: "Sorted every evening." });
    act(() => transport.emit(["m-inbox"]));
    await waitFor(() => expect(seen(said(stone("inbox")))).toBe("Sorted every evening."));
  });
});

describe("whose a text is", () => {
  const text = (over: Partial<GraphNodeTextVm>): GraphNodeTextVm => ({
    text: "The pier.",
    state: "current",
    generated: true,
    conversation: false,
    ...over,
  });

  it("is said of a model's, with how it stands and where it is from, and not of a person's", () => {
    expect(markOf(text({ generated: false }))).toBeNull();
    expect(markOf(text({}))).toBe("Written by a model.");
    expect(markOf(text({ conversation: true }))).toBe("Written by a model from a conversation.");
    expect(markOf(text({ state: "stale" }))).toBe(
      "Written by a model. Out of date: what it was made from has changed since.",
    );
    expect(markOf(text({ state: "unchecked" }))).toBe(
      "Written by a model. Whether it still fits is not known here.",
    );
  });

  it("stands before the text on the stone, and one out of date says so in words", async () => {
    await map(both, "wiki");
    const [study, journal] = [stone("study"), stone("journal")];
    expect(seen(said(study))).toBe("Out of dateCourses and languages.");
    expect(study.querySelector(".journey-said-mark svg")).not.toBeNull();
    expect(seen(said(journal))).toMatch(/^A page for every day/);
    expect(journal.querySelector(".journey-said-mark")).toHaveTextContent("Written by a model.");
    expect(said(river())?.querySelector(".journey-said-mark")).toBeNull();
  });
});

describe("an opened stone", () => {
  it("says its overview under its name, and a module, told by its members, its sentence", async () => {
    growRiver.say(MODULE_IDS.wiki, { overview: "Never read: a module is told by its members." });
    await map(mine, "wiki");
    expect(seen(said(river()))).toBe("What I know and want to find again.");
    await enter("study");
    expect(seen(said(river()))).toBe("Out of dateNotes of two courses, on tides and on knots.");
    expect(river()).not.toHaveTextContent("Courses and languages.");
  });

  it("has no place for a text nobody wrote", async () => {
    growRiver.say("m-study", { description: undefined, overview: undefined });
    await map(mine, "wiki", "study");
    expect(river().querySelector(".journey-overview")).toBeNull();
  });

  it("says the overview of a folder that is empty", async () => {
    growRiver.folder("m-quay", "quay", MODULE_IDS.wiki);
    growRiver.say("m-quay", { overview: "Where the ferry will land." });
    await map(mine, "wiki");
    pressStone("quay");
    await waitFor(() => expect(river().dataset.stone).toBe("m-quay"));
    expect(seen(said(river()))).toBe("Where the ferry will land.");
    expect(river()).toHaveTextContent("Nothing here yet.");
  });

  it("gives the room to what its filter finds", async () => {
    await map(mine, "wiki", "journal");
    expect(said(river())).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Filter in journal" }));
    expect(said(river())).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Close filters" }));
    expect(said(river())).not.toBeNull();
  });
});

describe("the whole overview", () => {
  it("is unfolded in place by a control that is there only when something is cut", async () => {
    await map(mine, "wiki", "study");
    await act(() => STONE_OVERVIEW.load());
    expect(more()).toBeNull();
    cleanup();

    measured(200, 60);
    await map(mine, "wiki", "journal");
    await waitFor(() => expect(more()).not.toBeNull());
    expect(more()).toHaveAttribute("aria-expanded", "false");
    expect(said(river())).not.toHaveAttribute("title");
    fireEvent.click(more() as HTMLElement);
    const whole = screen.getByRole("region", { name: "Overview" });
    expect(whole).toHaveTextContent(/moved to tasks\.$/);
    expect(said(whole)?.style.webkitLineClamp ?? "").toBe("");
    expect(more()).toHaveAttribute("aria-expanded", "true");
    // The arrows scroll it, and leave the map's stones alone (not prevented: the browser scrolls).
    whole.focus();
    expect(fireEvent.keyDown(whole, { key: "ArrowDown" })).toBe(true);
    expect(whole).toHaveFocus();
    fireEvent.click(more() as HTMLElement);
    expect(screen.queryByRole("region", { name: "Overview" })).toBeNull();
    expect(said(river())?.style.webkitLineClamp).toBe("3");
  });

  it("is each drive's own under its name, the first of them where it is folded", async () => {
    await map(both, "wiki", "journal");
    const folded = said(river()) as HTMLElement;
    expect(folded.querySelector("[data-drive]")).toHaveAttribute("data-drive", "tgdrive");
    expect(folded).toHaveTextContent(/tgdrive: ?Written by a model/);
    fireEvent.click(await screen.findByRole("button", { name: "Whole overview" }));
    const whole = screen.getByRole("region", { name: "Overview" });
    const drives = within(whole).getAllByRole("heading");
    expect(
      drives.map((one) => one.querySelector("[data-drive]")?.getAttribute("data-drive")),
    ).toEqual(["tgdrive", "neuradrive"]);
    const texts = [...whole.querySelectorAll<HTMLElement>(".journey-said")].map(seen);
    expect(texts[0]).toMatch(/^The journal has a page for most days/);
    expect(texts[1]).toBe("Out of dateWhat the team did each week, and what it decided.");
  });

  it("leaves out a drive that is off the map", async () => {
    await map(both, "wiki", "journal");
    fireEvent.click(
      within(screen.getByRole("group", { name: "Drives" })).getByRole("button", {
        name: "tgdrive",
      }),
    );
    await waitFor(() => expect(seen(said(river()))).toMatch(/What the team did each week/));
    expect(river()).not.toHaveTextContent("The journal has a page");
  });

  it("moves nothing when what unfolds it comes later", async () => {
    measured(200, 60);
    await STONE_OVERVIEW.load();
    const part = STONE_OVERVIEW.get();
    expect(part).not.toBeNull();
    const get = vi.spyOn(STONE_OVERVIEW, "get").mockReturnValue(null);
    vi.spyOn(STONE_OVERVIEW, "load").mockReturnValue(new Promise(() => {}));
    const { transport } = await map(mine, "wiki", "journal");
    const box = () => river().querySelector(".journey-overview") as HTMLElement;
    const before = box().innerHTML;
    expect(before).toContain("The journal has a page");
    expect(more()).toBeNull();
    get.mockReturnValue(part);
    // The stone is drawn again, now with the part.
    act(() => transport.emit(["m-journal"]));
    await waitFor(() => expect(more()).not.toBeNull());
    // The same box with the same text, and the control on top of them.
    expect(box().innerHTML).toBe(before + more()?.outerHTML);
    expect(box().className).toBe("journey-overview");
  });

  it("stays folded and says so when what unfolds it does not come, and is asked for again", async () => {
    const load = vi.spyOn(STONE_OVERVIEW, "load").mockRejectedValueOnce(new Error("offline"));
    vi.spyOn(STONE_OVERVIEW, "get").mockReturnValue(null);
    await map(mine, "wiki", "journal");
    const alert = await within(river()).findByRole("alert");
    expect(alert).toHaveTextContent("keeper could not open the whole overview. Try again.");
    expect(said(river())).toHaveTextContent("The journal has a page");
    const asked = load.mock.calls.length;
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(load.mock.calls.length).toBe(asked + 1));
    expect(within(river()).queryByRole("alert")).toBeNull();
  });

  it("has no serious accessibility violation, folded and unfolded", async () => {
    measured(200, 60);
    const { view } = await map(both, "wiki", "journal");
    const serious = async () =>
      (await axe.run(view.container, { rules: { region: { enabled: false } } })).violations
        .filter(({ impact }) => impact === "serious" || impact === "critical")
        .map(({ id }) => id);
    expect(await serious()).toEqual([]);
    fireEvent.click(await screen.findByRole("button", { name: "Whole overview" }));
    expect(await serious()).toEqual([]);
  }, 60_000);
});
