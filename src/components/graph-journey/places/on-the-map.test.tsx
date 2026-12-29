/**
 * Places on the real map (epic-journey-places, story 8): flags, features' own stones, Back and
 * Forward, pins, kept searches and relationships, over the fixture's three drives and a port that
 * keeps its document in memory.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { openProposedTexts } from "@/lib/open-setting";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { resetProposedTextsStoneForTest } from "@/lib/stores/proposed-texts";
import {
  back,
  crumbs,
  enter,
  flags,
  forward,
  goTo,
  NO_PINS,
  NOTES,
  opened,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import {
  growRiver,
  HOME_DOMAIN,
  HOME_IDS,
  MODULE_IDS,
  RIVER_IDS,
  shapeRiver,
  TEAM_DOMAIN,
} from "../../../../dev/river-fixture";
import { docFixture, placesFixture } from "../../../../dev/river-places-fixture";
import { FACE_FILTER, RIVER_MENU, SEARCH_ANSWER } from "../pressed";
import RiverView from "../river-view";
import type { JourneyShell } from "../shell-port";
import type { PlaceVm } from "./contract";

// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => Promise.all([RIVER_MENU, FACE_FILTER, SEARCH_ANSWER].map((part) => part.load())));

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a flag on the bank (E06-REQ-01, 02)", () => {
  it("stands whatever is in the river, and leads to its place; Back returns", async () => {
    rig();
    await opened();
    expect(back()).toBeDisabled();
    await enter("Notes");
    goTo("Messages");
    expect(await screen.findByRole("heading", { name: "Messages" })).toHaveFocus();
    expect(crumbs()).toEqual(["All drives", "Messages"]);
    expect(within(flags()).getAllByRole("button", { name: /^Go to/ })).toHaveLength(5);
    // The stone they came from waits on the left bank.
    expect(document.querySelector('[data-place="parent"]')).toHaveTextContent(/Back to.*Notes/i);
    expect(back()).toHaveAttribute("title", "Back to Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(forward()).toHaveAttribute("title", "Forward to Messages");
    // The river is where they are: nothing fell to the page.
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });

  it("opens on what is new alone from a reading that counts it", async () => {
    rig();
    await opened();
    fireEvent.click(within(flags()).getByRole("button", { name: /3 unread/ }));
    await screen.findByRole("heading", { name: "Messages" });
    expect(within(river()).queryByText("Ferry office")).toBeNull();
    fireEvent.click(within(river()).getByRole("radio", { name: /^All/ }));
    expect(within(river()).getByText("Ferry office")).toBeInTheDocument();
  });

  it("does its own press from cloth, words and key, and its menu leads to the stone", async () => {
    rig();
    const press = vi.fn();
    const places = placesFixture(0);
    const at = places.findIndex(({ title }) => title === "Messages");
    const text = "3 working · 1 needs you";
    places[at] = { ...places[at], reading: { tone: "warn", text, press } };
    await opened({ places });
    fireEvent.click(within(flags()).getByRole("button", { name: "Go to Messages" }));
    fireEvent.click(within(flags()).getByRole("button", { name: /3 working · 1 needs you/ }));
    const slot = within(flags())
      .getByRole("button", { name: "Go to Messages" })
      .getAttribute("aria-keyshortcuts")
      ?.slice(-1);
    fireEvent.keyDown(river(), { key: slot, code: `Digit${slot}`, altKey: true });
    expect(press).toHaveBeenCalledTimes(3);
    expect(crumbs()).toEqual(["All drives"]);
    fireEvent.contextMenu(within(flags()).getByRole("button", { name: "Go to Messages" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Go to Messages/ }));
    expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
    // Standing there, where most conversations are opened, one press leads back as well.
    fireEvent.click(within(flags()).getByRole("button", { name: "Go to Messages" }));
    expect(press).toHaveBeenCalledTimes(4);
  });

  it("does its act where the person is, and that is no visit (E06-REQ-07)", async () => {
    rig();
    const places = placesFixture(0);
    const pause = vi.fn(() => null);
    const act_ = places[0].reading.act;
    if (act_ === undefined) throw new Error("no act");
    places[0] = { ...places[0], reading: { ...places[0].reading, act: { ...act_, run: pause } } };
    await opened({ places });
    await enter("Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    fireEvent.click(within(flags()).getByRole("button", { name: /Pause recording/ }));
    expect(pause).toHaveBeenCalledOnce();
    expect(crumbs()).toEqual(["All drives"]);
    expect(forward()).toHaveAttribute("title", "Forward to Notes");
  });

  it("has nothing to stand on the web, where Back and Forward still work", async () => {
    rig();
    render(<RiverView />);
    await screen.findByRole("list", { name: "All drives entries" });
    expect(screen.queryByRole("group", { name: "Pinned places" })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Pin / })).toBeNull();
    await enter("Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });
});

describe("Pins on the near bank", () => {
  function wide() {
    for (const [name, size] of [
      ["clientWidth", 1416],
      ["clientHeight", 910],
    ] as const) {
      vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
        return this.classList.contains("journey-plane") ? size : 0;
      });
    }
    rig();
  }

  it("comes after the five, counts the rest too and opens Pins without a menu or shortcut", async () => {
    wide();
    await opened({ doc: { ...docFixture(0), more: [{ kind: "place", id: "searches" }] } });
    const pins = await screen.findByRole("button", { name: "Pins 6 pins" });
    const buttons = within(flags()).getAllByRole("button");
    expect(buttons.filter((button) => button.hasAttribute("aria-keyshortcuts"))).toHaveLength(5);
    expect(buttons[buttons.length - 1]).toBe(pins);
    expect(pins).not.toHaveAttribute("aria-keyshortcuts");
    fireEvent.contextMenu(pins);
    expect(screen.queryByRole("menu")).toBeNull();
    fireEvent.click(pins);
    expect(await screen.findByRole("heading", { name: "Pins" })).toHaveFocus();
    expect(pins).toHaveAttribute("aria-current", "location");
  });

  it("stands alone when empty and gives way to a numbered Pins flag", async () => {
    wide();
    const { view } = await opened({ doc: NO_PINS });
    expect(within(flags()).getByRole("button", { name: "Pins No pins" })).toBeInTheDocument();
    view.unmount();
    await opened({
      doc: { ...NO_PINS, pins: [{ kind: "place", id: "pins" }, null, null, null, null] },
    });
    expect(within(flags()).getByRole("button", { name: "Go to Pins" })).toHaveAttribute(
      "aria-keyshortcuts",
      "Alt+1",
    );
    expect(within(flags()).queryByRole("button", { name: "Pins 1 pin" })).toBeNull();
  });
});

describe("a feature on its folder's stone (E06-REQ-10)", () => {
  const inNotes = (): PlaceVm[] =>
    placesFixture(0).map((place) =>
      place.id === "recordings" ? { ...place, folders: [NOTES] } : place,
    );

  it("leads to the folder, where it says and does the same above the list", async () => {
    rig();
    await opened({ places: inNotes() });
    await act(async () => {});
    goTo("Recordings");
    await screen.findByRole("list", { name: "Notes entries" });
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(
      within(river()).getByText("Harbor call, into tgdrive › 40-media › recordings"),
    ).toBeInTheDocument();
    expect(within(river()).getByRole("button", { name: "Finish and save" })).toBeInTheDocument();
    // The whole feature is one press away, and Back returns to the folder.
    fireEvent.click(within(river()).getByRole("button", { name: /All of Recordings/ }));
    await screen.findByRole("heading", { name: "Recordings" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
  });

  it("leads to one module of two drives, whatever each calls it (D-54)", async () => {
    rig();
    shapeRiver();
    // No module, but it has the name one of them goes by.
    growRiver.folder("h-media", "media", HOME_IDS.folder);
    growRiver.folder("h-calls", "calls", "h-media");
    const folders = [
      nodeLink("tgdrive", MODULE_IDS.recordings),
      nodeLink("makidrive", "h-calls"),
      nodeLink("neuradrive", MODULE_IDS.calls),
    ];
    await opened({
      places: placesFixture(0).map((place) =>
        place.id === "recordings" ? { ...place, folders } : place,
      ),
    });
    await act(async () => {});
    goTo("Recordings");
    const list = await screen.findByRole("list", { name: "recordings entries" });
    expect(crumbs()).toEqual(["All drives", "media", "recordings"]);
    await waitFor(() =>
      expect(
        [...list.querySelectorAll(".journey-face-name")].map((name) => name.textContent),
      ).toEqual(["Harbor walk", "Weekly review"]),
    );
  });

  it("stands on a stone of its own while its folders are not at one place", async () => {
    rig();
    shapeRiver();
    const folders = [
      nodeLink("tgdrive", MODULE_IDS.recordings),
      nodeLink("neuradrive", MODULE_IDS.teamMedia),
    ];
    await opened({
      places: placesFixture(0).map((place) =>
        place.id === "recordings" ? { ...place, folders } : place,
      ),
    });
    await act(async () => {});
    goTo("Recordings");
    expect(await screen.findByRole("heading", { name: "Recordings" })).toHaveFocus();
    expect(crumbs()).toEqual(["All drives", "Recordings"]);
  });
});

describe("Back and Forward (E06-REQ-06)", () => {
  it("brings the filter, the row and its mark back", async () => {
    rig();
    await opened();
    await enter("Notes");
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(await screen.findByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "jour" },
    });
    const results = await screen.findByRole("list", { name: "Notes filter results" });
    fireEvent.click(await within(results).findByRole("link", { name: /^Journal/ }));
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes", "Journal"]));
    fireEvent.keyDown(river(), { key: "ArrowLeft", code: "ArrowLeft", altKey: true });
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes"]));
    expect(await screen.findByRole("textbox", { name: "Filter Notes" })).toHaveValue("jour");
    const again = await screen.findByRole("list", { name: "Notes filter results" });
    const row = await within(again).findByRole("link", { name: /^Journal/ });
    expect(row.closest(".journey-face-row")).toHaveClass("journey-face-returned");
  });

  it("brings a feature's stone back as it was: its row and its scroll", async () => {
    // Without a layout a list has no height, and keeps no scroll.
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(200);
    rig();
    await opened();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    const list = () => river().querySelector<HTMLElement>(".journey-face-scroller") as HTMLElement;
    const rows = () => [...river().querySelectorAll<HTMLElement>("[data-place-row]")];
    const row = rows()[1];
    const picked = () => river().querySelector('[data-place-row][aria-current="true"]');
    fireEvent.click(row);
    const id = picked()?.getAttribute("data-place-row");
    expect(id).toBe(row.dataset.placeRow);
    list().scrollTop = 48;
    fireEvent.scroll(list());
    goTo("Notifications");
    await screen.findByRole("heading", { name: "Notifications" });
    expect(picked()).toBeNull();
    fireEvent.click(back());
    await screen.findByRole("heading", { name: "Messages" });
    expect(picked()?.getAttribute("data-place-row")).toBe(id);
    await settle();
    expect(list().scrollTop).toBe(48);
    // Reached by its flag it is a new visit, which begins at its top.
    fireEvent.click(forward());
    await screen.findByRole("heading", { name: "Notifications" });
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    expect(picked()).toBeNull();
  });

  it("steps through a place, an answer and a file, and forgets what was ahead on a new way", async () => {
    rig();
    await opened();
    goTo("Notifications");
    await screen.findByRole("heading", { name: "Notifications" });
    goTo("harbor");
    await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
    fireEvent.click(back());
    expect(await screen.findByRole("heading", { name: "Notifications" })).toBeInTheDocument();
    fireEvent.click(forward());
    await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
    fireEvent.click(back());
    await screen.findByRole("heading", { name: "Notifications" });
    goTo("Settings");
    await screen.findByRole("heading", { name: "Settings" });
    expect(forward()).toBeDisabled();
  });

  it("passes over a stone that is gone, and says so", async () => {
    let gone = false;
    rig({
      answer: (operation, input) => {
        const { focus, node } = input as { focus?: string; node?: string };
        if (gone && operation === "graph.river" && focus === RIVER_IDS.notes) {
          throw { code: "NOT_FOUND", reason: "unknown_node", message: "gone", retryable: false };
        }
        void node;
        return undefined;
      },
    });
    await opened();
    await enter("Notes");
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    await screen.findByRole("heading", { name: "Notifications" });
    fireEvent.click(screen.getByRole("button", { name: "All drives" }));
    await screen.findByRole("list", { name: "All drives entries" });
    gone = true;
    fireEvent.click(back());
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("is gone."));
    await waitFor(() => expect(back()).toBeDisabled());
  });

  it("goes on where the map was left when another view of keeper took its place", async () => {
    rig();
    const { view, port } = await opened();
    await enter("Notes");
    view.unmount();
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });
});

describe("pinning (E06-REQ-03, 04)", () => {
  it("pins what stands in the river, and P takes it down where it stood", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    await enter("Notes");
    fireEvent.click(within(river()).getByRole("button", { name: /^Pin Notes/ }));
    await waitFor(() => expect(port.changes).toHaveLength(1));
    expect(port.changes[0]).toEqual({
      kind: "pin",
      slot: 0,
      pin: { kind: "node", link: NOTES, title: "Notes", folder: true },
    });
    expect(await within(flags()).findByText(/^\d+ items$/)).toBeInTheDocument();
    fireEvent.keyDown(river(), { key: "p", code: "KeyP" });
    await waitFor(() => expect(port.changes.slice(-1)[0]).toEqual({ kind: "unpin", slot: 0 }));
  });

  it("asks which flag gives its place once one is wanted while all five are up", async () => {
    rig();
    const { port } = await opened();
    await enter("Notes");
    fireEvent.click(within(river()).getByRole("button", { name: /^Pin Notes/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Give it a flag" }));
    fireEvent.click(await within(river()).findByRole("button", { name: /Settings/ }));
    await waitFor(() =>
      expect(port.changes).toEqual([
        { kind: "pinMore", pin: expect.objectContaining({ kind: "node", title: "Notes" }) },
        { kind: "pin", slot: 2, pin: expect.objectContaining({ kind: "node", title: "Notes" }) },
      ]),
    );
    // The others stand where they did.
    expect(within(flags()).getAllByRole("button", { name: /^Go to/ })).toHaveLength(5);
  });

  it("asks it of a kept search on its own stone, and of no stone they go on to", async () => {
    rig();
    await opened({
      doc: {
        ...docFixture(0),
        pins: [...docFixture(0).pins.slice(0, 4), { kind: "place", id: "sync" }],
      },
    });
    goTo("Sync");
    await screen.findByRole("heading", { name: "Sync" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
      target: { value: "harbor" },
    });
    // Asked of the whole map at every change of it: five seconds were too few on a loaded machine.
    fireEvent.click(
      await screen.findByRole("button", { name: /^Pin harbor/ }, { timeout: 10_000 }),
    );
    fireEvent.click(await screen.findByRole("button", { name: "Give it a flag" }));
    expect(await screen.findByRole("button", { name: "Replace Sync" })).toBeInTheDocument();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    expect(screen.queryByRole("button", { name: /^Replace/ })).toBeNull();
  });

  it("says where the pin went also to who presses Pin the moment it is drawn", async () => {
    rig();
    await opened({
      doc: {
        ...docFixture(0),
        pins: [...docFixture(0).pins.slice(0, 4), { kind: "place", id: "sync" }],
      },
    });
    // Before the effects of that drawing have run: a mutation is heard first.
    const pressed = new Promise<void>((resolve) => {
      const watch = new MutationObserver(() => {
        const pin = screen.queryByRole("button", { name: /^Pin harbor/ });
        if (pin === null) return;
        watch.disconnect();
        pin.click();
        resolve();
      });
      watch.observe(document.body, { childList: true, subtree: true, attributes: true });
    });
    fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
      target: { value: "harbor" },
    });
    await waitFor(() => pressed);
    expect(await screen.findByText("harbor stands in Pins without a flag.")).toBeInTheDocument();
  });

  it("says a pinned folder is not here when it is gone, and keeps its flag", async () => {
    rig({
      answer: (operation, input) => {
        if (operation === "graph.river" && (input as { focus?: string }).focus === "n-lost") {
          throw { code: "NOT_FOUND", reason: "unknown_node", message: "gone", retryable: false };
        }
        return undefined;
      },
    });
    const lost = nodeLink("tgdrive", "n-lost");
    await opened({
      doc: {
        ...NO_PINS,
        pins: [{ kind: "node", link: lost, title: "Lost", folder: true }, null, null, null, null],
      },
    });
    expect(await within(flags()).findByText("Not here now")).toBeInTheDocument();
  });
});

describe("a kept search (E06-REQ-30, 31)", () => {
  it("keeps the answer that stands under a name, then pins it", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    fireEvent.keyDown(river(), { key: "k", code: "KeyK", ctrlKey: true });
    fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
      target: { value: "harbor" },
    });
    fireEvent.click(await screen.findByRole("button", { name: "Keep this search" }));
    fireEvent.submit(
      (await within(river()).findByRole("textbox")).closest("form") as HTMLFormElement,
    );
    await waitFor(() => expect(port.changes[0]?.kind).toBe("keepSearch"));
    const [kept] = port.changes;
    if (kept.kind !== "keepSearch") throw new Error("not kept");
    expect(kept.search).toMatchObject({ name: "harbor", question: { text: "harbor" } });
    // Known once all of it was read, not only the page on the stone.
    expect(kept.search.known).toBeNull();
    fireEvent.click(await within(river()).findByRole("button", { name: /^Pin harbor/ }));
    await waitFor(() =>
      expect(port.changes.slice(-1)[0]).toEqual({
        kind: "pin",
        slot: 0,
        pin: { kind: "search", id: kept.search.id },
      }),
    );
  });
});

describe("what is new in a kept search (E06-REQ-31)", () => {
  /** `harbor`, looked at before all but its last two results were there. */
  const lookedBefore = async () => {
    rig();
    const first = await opened();
    await settle(400);
    goTo("harbor");
    await waitFor(() => expect(document.querySelector("[data-search-answer]")).not.toBeNull());
    await settle(300);
    goTo("Messages");
    await settle(300);
    const doc = first.port.doc.get();
    if (doc === null) throw new Error("nothing kept");
    const [search] = doc.searches;
    first.view.unmount();
    resetCoreClientForTest();
    return { ...doc, searches: [{ ...search, known: search.known?.slice(0, -2) ?? [] }] };
  };

  it("shows the new ones alone from the reading that counts them, marked among all", async () => {
    const doc = await lookedBefore();
    rig();
    await opened({ doc });
    const flag = () => document.querySelector<HTMLElement>('.place-flag[data-slot="4"]');
    await waitFor(() => expect(flag()).toHaveTextContent("2 new"));
    fireEvent.click(within(flag() as HTMLElement).getByRole("button", { name: /2 new/ }));
    const results = await screen.findByRole("list", { name: "Search results" });
    expect(within(results).getAllByRole("listitem")).toHaveLength(2);
    expect(within(results).getAllByText(", new")).toHaveLength(2);
    fireEvent.click(screen.getByRole("radio", { name: /^All/ }));
    await waitFor(() =>
      expect(
        within(screen.getByRole("list", { name: "Search results" })).getAllByRole("listitem")
          .length,
      ).toBeGreaterThan(2),
    );
  });

  it("calls nothing new in a search that was just kept", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
      target: { value: "harbor" },
    });
    fireEvent.click(await screen.findByRole("button", { name: "Keep this search" }));
    fireEvent.submit(
      (await screen.findByRole("textbox", { name: /name/i })).closest("form") as HTMLFormElement,
    );
    fireEvent.click(await screen.findByRole("button", { name: /^Pin harbor/ }));
    await waitFor(() => expect(port.doc.get()?.searches[0].known?.length).toBeGreaterThan(0));
    await waitFor(() => expect(flags()).toHaveTextContent(/results/));
    expect(flags()).not.toHaveTextContent(/new/);
  });
});

describe("every place can be found (E06-REQ-10, 40)", () => {
  it("is in Options, pinned or not, and can be pinned on its stone", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    for (const name of ["Recordings", "Messages", "Notifications", "Sync", "Activity"]) {
      expect(screen.getByRole("menuitem", { name })).toBeInTheDocument();
    }
    fireEvent.click(screen.getByRole("menuitem", { name: "Sync" }));
    await screen.findByRole("heading", { name: "Sync" });
    fireEvent.click(within(river()).getByRole("button", { name: "Pin Sync" }));
    await waitFor(() =>
      expect(port.changes).toEqual([{ kind: "pin", slot: 0, pin: { kind: "place", id: "sync" } }]),
    );
  });

  it("is used on its folder's stone though the folder is empty", async () => {
    rig();
    const inbox = nodeLink("tgdrive", "n-inbox");
    const places = placesFixture(0).map((place) =>
      place.id === "recordings" ? { ...place, folders: [inbox] } : place,
    );
    await opened({ places });
    await settle(100);
    goTo("Recordings");
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Inbox"]));
    expect(within(river()).getByRole("button", { name: "Finish and save" })).toBeInTheDocument();
  });
});

it("says on the left bank what Back leads to, and leads there (E06-REQ-06)", async () => {
  rig();
  await opened();
  await enter("Notes");
  goTo("Recordings");
  await screen.findByRole("heading", { name: "Recordings" });
  const left = () =>
    document.querySelector<HTMLElement>('[data-place="parent"] [data-stone-button]') as HTMLElement;
  expect(left()).toHaveAccessibleName("Back to Notes, Folder in the drive");
  goTo("Messages");
  await screen.findByRole("heading", { name: "Messages" });
  expect(left()).toHaveAccessibleName("Back to Recordings");
  expect(back()).toHaveAttribute("title", "Back to Recordings");
  fireEvent.click(left());
  await screen.findByRole("heading", { name: "Recordings" });
  expect(forward()).toHaveAttribute("title", "Forward to Messages");
});

describe("what is really related (E06-REQ-13, 32)", () => {
  it("draws a named edge from a flag to what it is about, and none for being pinned", async () => {
    rig();
    const places = placesFixture(0).map((place) =>
      place.id === "recordings"
        ? { ...place, ties: [{ link: NOTES, verb: "Records into" }] }
        : place,
    );
    await opened({ places });
    const tied = () => screen.queryAllByRole("button", { name: "Recordings records into Notes" });
    // At the root it is about a row, in the folder about the stone, elsewhere about nothing.
    await waitFor(() => expect(tied()).toHaveLength(1));
    await enter("Notes");
    expect(tied()).toHaveLength(1);
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    await enter("Session records");
    expect(tied()).toHaveLength(0);
    expect(document.querySelectorAll('[data-edge^="tie:"]')).toHaveLength(0);
  });

  it("says on the stone itself what a place tells of it, and leads there (D-85)", async () => {
    rig();
    const run = vi.fn();
    const says = "20 texts wait for you";
    const places = placesFixture(0).map((place) =>
      place.id === "notifications"
        ? { ...place, ties: [{ link: NOTES, verb: "Tells of", says, run }] }
        : place,
    );
    // No flag of the place has to stand: the stone says it by itself.
    await opened({ places, doc: NO_PINS });
    expect(within(river()).queryByRole("button", { name: says })).toBeNull();
    await enter("Notes");
    fireEvent.click(within(river()).getByRole("button", { name: says }));
    expect(run).toHaveBeenCalledOnce();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    expect(within(river()).queryByRole("button", { name: says })).toBeNull();
  });

  it.each([
    ["draws the waiting texts itself", { folderTexts: vi.fn() }, 0],
    ["has no panel for them", {}, 1],
  ])("tells of a folder's texts once: the map %s", async (_, shell, lines) => {
    rig();
    const says = "20 texts wait for you";
    const other = "Two things tell of it";
    const places = placesFixture(0).map((place) =>
      place.id === "notifications"
        ? {
            ...place,
            ties: [
              { link: NOTES, verb: "Tells of", kind: "texts" as const, says, run: vi.fn() },
              { link: NOTES, verb: "Tells of", says: other, run: vi.fn() },
            ],
          }
        : place,
    );
    await opened({ places, doc: NO_PINS, shell });
    await enter("Notes");
    expect(within(river()).getByRole("button", { name: other })).toBeInTheDocument();
    expect(within(river()).queryAllByRole("button", { name: says })).toHaveLength(lines);
  });

  it("opens an inline list on a folder stone for deleted-elsewhere items and runs Remove it here", async () => {
    rig();
    const says = "1 file deleted elsewhere is still on this computer";
    const reason =
      "This file was deleted on another device. keeper cannot tell on this system whether another program has it open, so it stays on this disk until you delete it here.";
    const remove = vi
      .fn<() => Promise<string | null>>()
      .mockResolvedValueOnce(
        '"notes/gone.md" is open in another program, so keeper did not remove it.',
      )
      .mockResolvedValueOnce(null);
    const places = placesFixture(0).map((place) =>
      place.id === "sync"
        ? {
            ...place,
            ties: [
              {
                link: NOTES,
                verb: "Deleted elsewhere",
                says,
                items: [
                  {
                    id: "tgdrive:main:notes/gone.md",
                    title: "notes/gone.md",
                    detail: reason,
                    actLabel: "Remove it here",
                    run: remove,
                  },
                ],
              },
            ],
          }
        : place,
    );
    await opened({ places, doc: NO_PINS });
    await enter("Notes");

    const toggle = within(river()).getByRole("button", { name: says });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    const list = within(river()).getByRole("list", { name: says });
    expect(within(list).getByText("notes/gone.md")).toBeInTheDocument();
    expect(within(list).getByText(reason)).toBeInTheDocument();

    const removeButton = within(list).getByRole("button", {
      name: "Remove it here: notes/gone.md",
    });
    fireEvent.click(removeButton);
    expect(remove).toHaveBeenCalledTimes(1);
    expect(await within(list).findByRole("alert")).toHaveTextContent(
      '"notes/gone.md" is open in another program, so keeper did not remove it.',
    );

    fireEvent.click(removeButton);
    await waitFor(() => expect(remove).toHaveBeenCalledTimes(2));
    expect(within(list).queryByRole("alert")).toBeNull();

    // Pressing Escape collapses the inline list, keeps the person on the folder
    // stone, and returns focus to the toggle button.
    removeButton.focus();
    fireEvent.keyDown(removeButton, { key: "Escape" });
    expect(within(river()).queryByRole("list", { name: says })).toBeNull();
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveFocus();
  });

  it("keeps the inline deleted-elsewhere list open across multi-item removal and clears when empty", async () => {
    rig();
    const reason =
      "This file was deleted on another device. keeper cannot tell on this system whether another program has it open, so it stays on this disk until you delete it here.";
    let remaining = ["notes/first.md", "notes/second.md"];
    let publish: (next: readonly PlaceVm[]) => void = () => {};
    const labelFor = (count: number) =>
      count === 1
        ? "1 file deleted elsewhere is still on this computer"
        : `${count} files deleted elsewhere are still on this computer`;
    const placesWith = (paths: readonly string[]): PlaceVm[] =>
      placesFixture(0).map((place) =>
        place.id === "sync"
          ? {
              ...place,
              ties:
                paths.length === 0
                  ? []
                  : [
                      {
                        link: NOTES,
                        verb: "Deleted elsewhere",
                        says: labelFor(paths.length),
                        items: paths.map((path) => ({
                          id: `tgdrive:main:${path}`,
                          title: path,
                          detail: reason,
                          actLabel: "Remove it here",
                          run: async () => {
                            remaining = remaining.filter((entry) => entry !== path);
                            publish(placesWith(remaining));
                            return null;
                          },
                        })),
                      },
                    ],
            }
          : place,
      );

    const { port } = await opened({ places: placesWith(remaining), doc: NO_PINS });
    publish = port.publish;
    await enter("Notes");

    const toggleTwo = within(river()).getByRole("button", { name: labelFor(2) });
    fireEvent.click(toggleTwo);
    expect(toggleTwo).toHaveAttribute("aria-expanded", "true");
    const listTwo = within(river()).getByRole("list", { name: labelFor(2) });
    expect(within(listTwo).getByText("notes/first.md")).toBeInTheDocument();
    expect(within(listTwo).getByText("notes/second.md")).toBeInTheDocument();

    // Removing item 1 of 2 changes the label count, yet keeps the inline list open.
    fireEvent.click(
      within(listTwo).getByRole("button", { name: "Remove it here: notes/first.md" }),
    );
    const toggleOne = await within(river()).findByRole("button", { name: labelFor(1) });
    expect(toggleOne).toHaveAttribute("aria-expanded", "true");
    const listOne = within(river()).getByRole("list", { name: labelFor(1) });
    expect(within(listOne).queryByText("notes/first.md")).toBeNull();
    expect(within(listOne).getByText("notes/second.md")).toBeInTheDocument();

    // Removing item 2 of 2 removes the strip cleanly.
    fireEvent.click(
      within(listOne).getByRole("button", { name: "Remove it here: notes/second.md" }),
    );
    await waitFor(() =>
      expect(within(river()).queryByRole("list", { name: labelFor(1) })).toBeNull(),
    );
    expect(within(river()).queryByRole("button", { name: /deleted elsewhere/ })).toBeNull();

    // A later tie with the same (link, verb) on the same stone starts collapsed.
    remaining = ["notes/third.md"];
    act(() => {
      publish(placesWith(remaining));
    });
    const toggleAgain = await within(river()).findByRole("button", { name: labelFor(1) });
    expect(toggleAgain).toHaveAttribute("aria-expanded", "false");
    expect(within(river()).queryByRole("list", { name: labelFor(1) })).toBeNull();
  });

  it("leaves a place's stone for the texts of a drive's own folder, which is the root here", async () => {
    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: RIVER_VIEW });
    rig();
    try {
      const folderTexts = async () => () => <p>The texts of the drive</p>;
      await opened({ shell: { folderTexts } });
      goTo("Messages");
      await screen.findByRole("heading", { name: "Messages" });
      act(() => {
        openProposedTexts({
          ...HOME_DOMAIN,
          folder: HOME_IDS.folder,
          link: nodeLink(HOME_DOMAIN.domain, HOME_IDS.folder),
          title: "makidrive",
        });
      });
      expect(await screen.findByText("The texts of the drive")).toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: "Messages" })).toBeNull();
      expect(crumbs()).toEqual(["All drives"]);
      // They were on that stone: Back leads to it.
      expect(back()).toHaveAttribute("title", "Back to Messages");
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
    }
  });

  it("opens the file of a row over the feature it is a row of, and goes to what is a folder (E03-REQ-01)", async () => {
    rig();
    const LeafViewer: JourneyShell["LeafViewer"] = ({ node }) => <p>{`The file ${node.id}`}</p>;
    const row = (id: string, title: string) => ({
      id,
      title,
      opens: true,
      target: { to: "file" as const, link: nodeLink("tgdrive", id) },
    });
    const rows = [row("f-notes-0", "A conflict"), row(RIVER_IDS.notes, "What became a folder")];
    const places = placesFixture(0).map((place) =>
      place.id === "messages" ? { ...place, face: { ...place.face, rows } } : place,
    );
    await opened({ places, shell: { LeafViewer } });
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    fireEvent.click(screen.getByRole("button", { name: /^Open What became a folder/ }));
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await screen.findByRole("heading", { name: "Messages" });
    fireEvent.click(screen.getByRole("button", { name: /^Open A conflict/ }));
    expect(await screen.findByText("The file f-notes-0")).toBeInTheDocument();
  });

  it("says nothing itself of a node it does not know when somebody else has the file", async () => {
    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: RIVER_VIEW });
    rig();
    try {
      await opened();
      const onMissing = vi.fn();
      act(() => {
        landOnRiverNodeNow(nodeLink("tgdrive", "f-nowhere"), { open: true, onMissing });
      });
      await waitFor(() => expect(onMissing).toHaveBeenCalledOnce());
      expect(screen.queryByRole("alert")).toBeNull();
      act(() => {
        landOnRiverNodeNow(nodeLink("tgdrive", "f-nowhere"));
      });
      expect(await screen.findByRole("alert")).toBeInTheDocument();
    } finally {
      resetRequestedPlaceForTest();
    }
  });

  it("brings a hidden drive back for a link into its own folder", async () => {
    rig();
    const places = placesFixture(0).map((place) =>
      place.id === "messages"
        ? {
            ...place,
            face: {
              ...place.face,
              rows: [
                {
                  id: "home",
                  title: "The drive of the house",
                  opens: true,
                  target: {
                    to: "node" as const,
                    link: nodeLink(HOME_DOMAIN.domain, HOME_IDS.folder),
                  },
                },
              ],
            },
          }
        : place,
    );
    await opened({ places });
    const pill = () =>
      within(screen.getByRole("group", { name: "Drives" })).getByRole("button", {
        name: HOME_DOMAIN.domain,
      });
    fireEvent.click(pill());
    await waitFor(() => expect(pill()).toHaveAttribute("aria-pressed", "false"));
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    fireEvent.click(screen.getByRole("button", { name: /^Open The drive of the house/ }));
    await screen.findByRole("list", { name: "All drives entries" });
    await waitFor(() => expect(pill()).toHaveAttribute("aria-pressed", "true"));
  });

  it("names a file in the path when its folder is one stone of several drives", async () => {
    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: RIVER_VIEW });
    rig();
    try {
      await opened();
      act(() => {
        landOnRiverNodeNow(nodeLink(TEAM_DOMAIN.domain, "tf-card"));
      });
      await waitFor(() => expect(crumbs()).toEqual(["All drives", "settings", "card.toml"]));
    } finally {
      resetRequestedPlaceForTest();
    }
  });

  it("goes to the window that shows a stone or a row, from its menu (E06-REQ-19)", async () => {
    rig();
    const run = vi.fn();
    const [first] = placesFixture(0);
    const windows: PlaceVm = {
      ...(first as PlaceVm),
      id: "windows",
      title: "Windows",
      folders: [],
      ties: [{ link: NOTES, verb: "Open in a window", run }],
    };
    await opened({ places: [...placesFixture(0), windows] });
    const row = (name: string) =>
      within(screen.getByRole("list", { name: "All drives entries" })).getByText(name);
    fireEvent.contextMenu(row("Notes"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Go to its window" }));
    expect(run).toHaveBeenCalledTimes(1);
    await enter("Notes");
    fireEvent.contextMenu(river().querySelector("[data-stone-button]") as HTMLElement);
    fireEvent.click(await screen.findByRole("menuitem", { name: "Go to its window" }));
    expect(run).toHaveBeenCalledTimes(2);
    // What no window shows has nowhere to go.
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
    fireEvent.contextMenu(row("Session records"));
    await screen.findByRole("menuitem", { name: "Inspect" });
    expect(screen.queryByRole("menuitem", { name: "Go to its window" })).toBeNull();
  });

  it("says what an edge is without moving the map, and asks a question from it", async () => {
    rig();
    await opened();
    const name = await screen.findByRole("button", { name: "All drives contains Notes" });
    fireEvent.click(name);
    const note = await screen.findByRole("dialog");
    expect(note).toHaveTextContent(/contains/);
    expect(crumbs()).toEqual(["All drives"]);
    fireEvent.keyDown(note, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(name).toHaveFocus();
  });
});

it("has no moderate, serious or critical accessibility violation on a feature's stone", async () => {
  rig();
  await opened();
  goTo("Notifications");
  await screen.findByRole("heading", { name: "Notifications" });
  const { violations } = await axe.run(document.body, {
    rules: { "color-contrast": { enabled: false }, region: { enabled: false } },
  });
  expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html.slice(0, 120)])).toEqual([]);
});
