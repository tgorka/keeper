/**
 * What lies behind and ahead, and the kept history, on the real map (MW/AD-5): the lists under the two
 * arrows, what a walk writes, and the stone `History`, over a history port in memory.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import * as crash from "@/lib/crash-report";
import { nodeLink } from "@/lib/links/keeper-link";
import { walked } from "@/lib/places/history";
import {
  altLeft,
  answer,
  back,
  crumbs,
  enter,
  forward,
  goHome,
  goTo,
  NOTES,
  opened,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import { OUTSIDE, RIVER_DOMAIN, RIVER_IDS, sourceRiver } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { FEATURE_STONE, RIVER_MENU, WAYS_BACK } from "../pressed";
import RiverView from "../river-view";
import { NO_QUESTION } from "../search-question";
import type { HistoryChange, HistoryDoc, HistoryVisit } from "./contract";
import { VISIT_LIST } from "./ways-back";

// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() =>
  Promise.all([RIVER_MENU.load(), VISIT_LIST.load(), FEATURE_STONE.load(), WAYS_BACK.load()]),
);

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

/** The history as keeper keeps it, and what was sent to it. */
function historyPort(first: HistoryDoc | null = { off: false, visits: [] }) {
  let doc = first;
  let refused: string | null = null;
  const heard = new Set<() => void>();
  const sent: HistoryChange[] = [];
  return {
    sent,
    /** What was written down, in the order it came. */
    written: () => sent.flatMap((change) => (change.kind === "visit" ? [change.visit.title] : [])),
    refuse(message: string | null) {
      refused = message;
    },
    now: () => doc,
    port: {
      doc: {
        get: () => doc,
        subscribe(changed: () => void) {
          heard.add(changed);
          return () => heard.delete(changed);
        },
      },
      async change(change: HistoryChange) {
        sent.push(change);
        if (refused !== null) throw { code: "internal", message: refused, retriable: false };
        if (doc !== null) doc = walked(doc, change);
        for (const one of heard) one();
      },
    },
  };
}

/** The map with a history, over the fixture's places. */
async function walking(first?: HistoryDoc | null, places = placesFixture(0)) {
  const history = historyPort(first);
  const port = { ...placesPort(places, docFixture(0)), history: history.port };
  await opened({ port });
  return { ...history, publish: port.publish };
}

const heading = (name: string) => screen.findByRole("heading", { name });
const to = async (name: string) => {
  goTo(name);
  await heading(name);
};
const behind = () => screen.getByRole("button", { name: "Places behind" });
const ahead = () => screen.getByRole("button", { name: "Places ahead" });
const items = () => within(screen.getByRole("menu")).getAllByRole("menuitem");
const listed = (control: HTMLElement) => {
  fireEvent.click(control);
  const names = items().map((item) => item.querySelector(".journey-context-label")?.textContent);
  fireEvent.keyDown(window, { key: "Escape" });
  return names;
};
const choose = (control: HTMLElement, at: number) => {
  fireEvent.click(control);
  fireEvent.click(items()[at]);
};
const type = (text: string) => {
  const field = document.querySelector(".journey-search-input") as HTMLElement;
  field.focus();
  fireEvent.change(field, { target: { value: text } });
};
const whole = async () => {
  fireEvent.click(behind());
  fireEvent.click(screen.getByRole("menuitem", { name: "Whole history" }));
  await heading("History");
};
const rows = () =>
  [...river().querySelectorAll<HTMLElement>("[data-place-row]")].map(
    (row) => row.querySelector(".journey-face-name")?.textContent,
  );
const pressRow = (title: string) =>
  fireEvent.click(within(river()).getByRole("button", { name: new RegExp(`^Open ${title},`) }));

describe("the lists under the arrows", () => {
  it("hold what lies each way, nearest first, with what each is (E02-REQ-16)", async () => {
    rig();
    await walking();
    await enter("Notes");
    for (const name of ["Messages", "Settings", "Notifications", "Recordings"]) await to(name);
    for (const name of ["Messages", "Settings", "Notifications", "Recordings", "Messages"])
      await to(name);
    for (const name of ["Recordings", "Notifications", "Settings"]) {
      fireEvent.click(back());
      await heading(name);
    }
    expect(listed(behind())).toEqual([
      "Messages",
      "Recordings",
      "Notifications",
      "Settings",
      "Messages",
      "Notes",
      "All drives",
      "Whole history",
    ]);
    expect(listed(ahead())).toEqual(["Notifications", "Recordings", "Messages", "Whole history"]);
    fireEvent.click(behind());
    const notes = items()[5];
    expect(notes).toHaveAccessibleName(/^Notes, Folder, in tgdrive/);
    expect(within(notes).getByTitle("Folder")).toBeInTheDocument();
    expect(items()[0]).toHaveAccessibleName("Messages, Feature");
  });

  it("lead straight there, as it was left, with those between the other way (E02-REQ-17)", async () => {
    rig();
    await walking();
    await enter("Notes");
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(await screen.findByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "jour" },
    });
    const results = await screen.findByRole("list", { name: "Notes filter results" });
    fireEvent.click(await within(results).findByRole("link", { name: /^Journal/ }));
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes", "Journal"]));
    await to("Messages");
    await to("Settings");
    choose(behind(), 2);
    expect(await screen.findByRole("textbox", { name: "Filter Notes" })).toHaveValue("jour");
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    const again = await screen.findByRole("list", { name: "Notes filter results" });
    const row = await within(again).findByRole("link", { name: /^Journal/ });
    expect(row.closest(".journey-face-row")).toHaveClass("journey-face-returned");
    expect(listed(behind())).toEqual(["All drives", "Whole history"]);
    expect(listed(ahead())).toEqual(["Journal", "Messages", "Settings", "Whole history"]);
  });

  it("pass over a chosen place that is gone, said once, to the next one farther", async () => {
    let gone = false;
    rig({
      answer: (operation, input) => {
        const { focus } = input as { focus?: string };
        if (gone && operation === "graph.river" && focus === RIVER_IDS.work) {
          throw { code: "NOT_FOUND", reason: "unknown_node", message: "gone", retryable: false };
        }
        return undefined;
      },
    });
    await walking();
    await enter("Notes");
    await enter("Work");
    await goHome();
    await to("Messages");
    await to("Settings");
    gone = true;
    choose(behind(), 2);
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Work is gone."));
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes"]));
    expect(listed(ahead())).toEqual(["All drives", "Messages", "Settings", "Whole history"]);
  });

  it("open by every way in, and give the focus back (E02-REQ-18)", async () => {
    rig();
    await walking();
    await enter("Notes");
    const opens = [
      () => fireEvent.click(behind()),
      () => fireEvent.keyDown(back(), { key: "ArrowDown" }),
      () => fireEvent.contextMenu(back()),
    ];
    for (const open of opens) {
      open();
      expect(screen.getByRole("menu", { name: "Places behind" })).toBeInTheDocument();
      expect(behind()).toHaveAttribute("aria-expanded", "true");
      expect(items()[0]).toHaveFocus();
      fireEvent.keyDown(items()[0], { key: "ArrowDown" });
      expect(items()[1]).toHaveFocus();
      fireEvent.keyDown(items()[1], { key: "Escape" });
      expect(screen.queryByRole("menu")).toBeNull();
      expect(behind()).toHaveFocus();
    }
    // Nothing was stepped to.
    expect(crumbs()).toEqual(["All drives", "Notes"]);
  });

  it("unfold where nothing is kept, without the whole history", async () => {
    rig();
    render(<RiverView />);
    await screen.findByRole("list", { name: "All drives entries" });
    expect(behind()).toBeDisabled();
    await enter("Notes");
    expect(ahead()).toBeDisabled();
    expect(listed(behind())).toEqual(["All drives"]);
    choose(behind(), 0);
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("offer no stone of a history that is not kept", async () => {
    rig();
    await opened();
    await enter("Notes");
    expect(listed(behind())).toEqual(["All drives"]);
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    expect(screen.queryByRole("menuitem", { name: "History" })).toBeNull();
  });
});

describe("what a walk writes", () => {
  it("is where the person comes to: no step, no row, not the root, not the history", async () => {
    rig();
    const history = await walking();
    expect(history.sent).toEqual([]);
    await enter("Notes");
    await enter("Work");
    fireEvent.click(river().querySelector("[data-row]") as HTMLElement);
    await to("Messages");
    await goHome();
    expect(history.written()).toEqual(["Notes", "Work", "Messages"]);
    expect(history.sent[0]).toEqual({
      kind: "visit",
      visit: {
        what: { kind: "node", link: NOTES, folder: true },
        title: "Notes",
        atMs: expect.any(Number),
      },
    });
    altLeft();
    await heading("Messages");
    choose(behind(), 1);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(forward());
    await screen.findByRole("list", { name: "Work entries" });
    await whole();
    await settle();
    expect(history.sent).toHaveLength(3);
  });

  it("is a file that is opened, whichever way", async () => {
    rig();
    const history = await walking();
    await enter("Notes");
    await enter("Work");
    const file = within(river()).getByRole("link", { name: /^Pier schedule/ });
    fireEvent.doubleClick(file);
    await waitFor(() => expect(history.written()).toEqual(["Notes", "Work", "Pier schedule"]));
    expect(history.sent[2]).toMatchObject({
      visit: {
        what: { kind: "node", link: nodeLink("tgdrive", RIVER_IDS.pierSchedule), folder: false },
      },
    });
  });

  it("is a question once the bar is folded, and no words half typed", async () => {
    rig();
    const history = await walking();
    type("harb");
    await waitFor(() => expect(answer()).not.toBeNull());
    await settle(300);
    type("harbor");
    await waitFor(() => expect(answer()).toHaveTextContent("“harbor”"));
    await settle(300);
    expect(history.sent).toEqual([]);
    fireEvent.keyDown(document.querySelector(".journey-search-input") as HTMLElement, {
      key: "Escape",
    });
    await waitFor(() => expect(history.written()).toEqual(["“harbor”"]));
    // From it to a feature, and back.
    await to("Messages");
    fireEvent.click(back());
    await waitFor(() => expect(answer()).not.toBeNull());
    await settle();
    expect(history.written()).toEqual(["“harbor”", "Messages"]);
  });

  it("is the next question too, after a step that led nowhere", async () => {
    rig();
    const history = await walking();
    const ask = async (text: string) => {
      type(text);
      await waitFor(() => expect(answer()).toHaveTextContent(`“${text}”`));
      const field = document.querySelector(".journey-search-input") as HTMLElement;
      fireEvent.keyDown(field, { key: "Escape" });
      await waitFor(() => expect(history.written()).toContain(`“${text}”`));
    };
    await ask("harbor");
    await to("Messages");
    fireEvent.click(back());
    await waitFor(() => expect(answer()).not.toBeNull());
    // Messages is not here any more, and nothing lies farther.
    act(() => history.publish(placesFixture(0).filter(({ id }) => id !== "messages")));
    fireEvent.click(forward());
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("Messages is not here now."),
    );
    await ask("ferry");
    expect(history.written()).toEqual(["“harbor”", "Messages", "“ferry”"]);
  });

  it("is a page outside keeper once it opened, and none that did not", async () => {
    sourceRiver();
    rig({ keep: true, domains: [RIVER_DOMAIN] });
    const history = historyPort();
    const openAddress = vi.fn(async () => {});
    openAddress.mockRejectedValueOnce(new Error("no browser"));
    const port = { ...placesPort(placesFixture(0), docFixture(0)), history: history.port };
    render(<RiverView shell={{ ...shellWith(port), openAddress }} />);
    await screen.findByRole("list", { name: /entries$/ });
    await enter("Outside");
    const { title } = OUTSIDE[0];
    const press = () => fireEvent.click(screen.getByRole("button", { name: `Open ${title}` }));
    press();
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("could not open"));
    expect(history.written()).toEqual(["Outside"]);
    press();
    await waitFor(() => expect(history.written()).toEqual(["Outside", title]));
  });

  it("is said to nobody when it fails, and to the log without a word of it", async () => {
    const log = vi.spyOn(crash, "reportFrontendError").mockImplementation(() => {});
    rig();
    const history = await walking();
    history.refuse("Notes could not be kept");
    await enter("Notes");
    await waitFor(() => expect(log).toHaveBeenCalledOnce());
    expect(String(log.mock.calls[0])).not.toMatch(/Notes|keeper:/);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("the stone History", () => {
  const day = (back: number, hour: number) => {
    const today = new Date();
    return new Date(today.getFullYear(), today.getMonth(), today.getDate() - back, hour).getTime();
  };
  const at = (what: HistoryVisit["what"], title: string, atMs: number) => ({ what, title, atMs });
  const node = (id: string, folder = true) =>
    ({ kind: "node", link: nodeLink("tgdrive", id), folder }) as const;
  const kept = (): HistoryDoc => ({
    off: false,
    visits: [
      at(node(RIVER_IDS.notes), "Notes", day(0, 0)),
      at({ kind: "place", id: "messages" }, "Messages", day(1, 9)),
      at(node(RIVER_IDS.pierSchedule, false), "Pier schedule", day(1, 8)),
      at({ kind: "search", question: { ...NO_QUESTION, text: "harbor" } }, "“harbor”", day(5, 9)),
      at(node("n-nowhere"), "Lost folder", day(5, 8)),
      at({ kind: "place", id: "rooms" }, "Rooms", day(5, 7)),
    ],
  });
  // As tall as all its rows: a list without a layout draws the first few alone.
  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(900);
  });

  it("lists the visits by day, and stands when the whole of it is asked for (E02-REQ-19)", async () => {
    rig();
    await walking(kept());
    await whole();
    expect(crumbs()).toEqual(["All drives", "History"]);
    expect(rows()).toEqual([
      "Today",
      "Notes",
      "Yesterday",
      "Messages",
      "Pier schedule",
      expect.stringMatching(/^\w+day \d+ \w+/),
      "“harbor”",
      "Lost folder",
      "Rooms",
    ]);
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("says that it is not read yet", async () => {
    rig();
    await walking(null);
    await whole();
    expect(river()).toHaveTextContent("The history is not read yet.");
  });

  it("takes one out, is emptied by a second press and turned off (E02-REQ-20)", async () => {
    rig();
    const history = await walking(kept());
    await whole();
    fireEvent.click(within(river()).getAllByRole("button", { name: /^Remove/ })[0]);
    await waitFor(() => expect(rows()).not.toContain("Notes"));
    const empty = () =>
      fireEvent.click(within(river()).getByRole("button", { name: "Empty the history" }));
    empty();
    expect(await within(river()).findByRole("alert")).toHaveTextContent("cannot be undone");
    expect(history.now()?.visits).toHaveLength(5);
    empty();
    await waitFor(() => expect(history.now()?.visits).toEqual([]));
    fireEvent.click(within(river()).getByRole("switch", { name: "Remember where I was" }));
    await waitFor(() => expect(history.now()).toEqual({ off: true, visits: [] }));
    const { length } = history.sent;
    await to("Messages");
    await to("Settings");
    expect(history.sent).toHaveLength(length);
  });

  it("says a refusal on the stone", async () => {
    rig();
    const history = await walking(kept());
    await whole();
    history.refuse("keeper could not write this.");
    fireEvent.click(within(river()).getAllByRole("button", { name: /^Remove/ })[0]);
    expect(await within(river()).findByRole("alert")).toHaveTextContent(
      "keeper could not write this.",
    );
    expect(rows()).toContain("Notes");
  });

  it("leads to each visit, and Back to its row (E02-REQ-21)", async () => {
    rig();
    await walking(kept());
    await whole();
    pressRow("Notes");
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await heading("History");
    await waitFor(() =>
      expect(document.activeElement).toHaveAttribute(
        "data-place-row",
        expect.stringMatching(/^visit:/),
      ),
    );
    expect(document.activeElement).toHaveTextContent("Notes");
    pressRow("Messages");
    await heading("Messages");
    fireEvent.click(back());
    await heading("History");
    pressRow("Pier schedule");
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes", "Work", "Pier schedule"]));
    fireEvent.click(back());
    await heading("History");
    pressRow("“harbor”");
    await waitFor(() => expect(answer()).toHaveTextContent("“harbor”"));
  });

  it("says of what is gone or not here that it is not here now", async () => {
    rig();
    await walking(kept());
    await whole();
    pressRow("Lost folder");
    expect(await screen.findByRole("alert")).toHaveTextContent("This is gone from the drive.");
    pressRow("Rooms");
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("Rooms is not here now."),
    );
    expect(crumbs()).toEqual(["All drives", "History"]);
  });
});
