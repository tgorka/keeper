/** What is typed before the search, a filter or the list of places is there is no key of the map's (`lib/typed-ahead.ts`). */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { type ComponentType, useLayoutEffect, useSyncExternalStore } from "react";
import { describe, expect, it, vi } from "vitest";
import { chooseRoomSize } from "@/lib/room/rooms";
import { awaitField, OPENS_MS, OVERTAKEN_MS } from "@/lib/typed-ahead";
import { freeFor, itsTurn } from "@/test/letter-turn";
import { button, list, onAWideMap, press, standsOn } from "@/test/places-list-rig";
import { goToView, inTheShell, leaveRoom, roomBox } from "@/test/river-in-the-shell-rig";
import { answer, crumbs, gate, rig, river, settle, shellWith } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";
import { PlacesList, type PlacesListProps } from "./places/places-list";
import { WATER_INSPECTOR } from "./pressed";
import RiverView from "./river-view";
import { Mounted } from "./search-bar";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

onAWideMap();

const inNotes = async () => {
  fireEvent.click(document.querySelector(`[data-row="${RIVER_IDS.notes}"]`) as HTMLElement);
  await screen.findByRole("list", { name: "Notes entries" });
};
const bar = () => screen.getByRole<HTMLInputElement>("searchbox");
/** The hand made it `ago` ms before the page hears it. */
const late = (event: Event, ago: number, on: Element = document.activeElement ?? document.body) => {
  Object.defineProperty(event, "timeStamp", { value: performance.now() - ago });
  act(() => void on.dispatchEvent(event));
};
const key = (which: string) =>
  new KeyboardEvent("keydown", { key: which, bubbles: true, cancelable: true });

/** Longer than a late letter waits, for its press and for what that opens. */
const itsTime = () => freeFor(OVERTAKEN_MS + OPENS_MS);

const nowhere = () => act(() => (document.activeElement as HTMLElement | null)?.blur());

describe("a letter that overtook the press on the search", () => {
  it("is the first in the field, and pins nothing", async () => {
    const asked: unknown[] = [];
    const answer = (operation: string, input: unknown) => {
      if (operation === "graph.search") asked.push(input);
      return undefined;
    };
    const { port } = await inTheShell({ drives: { answer } });
    await inNotes();
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    late(key("p"), 900);
    late(new MouseEvent("pointerdown", { bubbles: true }), 1_900, bar());
    act(() => bar().focus());
    fireEvent.click(bar());
    await waitFor(() => expect(bar()).toHaveValue("p"));
    fireEvent.change(bar(), { target: { value: `${bar().value}roba` } });
    await settle(600);
    expect(bar()).toHaveValue("proba");
    expect(port.changes).toEqual([]);
    // It is asked for whole.
    await waitFor(() => expect(JSON.stringify(asked[asked.length - 1])).toContain('"proba"'));
  });

  it("is the first in the field even when it came in time, and pins nothing", async () => {
    const { port } = await inTheShell();
    await inNotes();
    nowhere();
    late(key("p"), 20);
    late(new MouseEvent("pointerdown", { bubbles: true }), 120, bar());
    act(() => bar().focus());
    fireEvent.click(bar());
    await waitFor(() => expect(bar()).toHaveValue("p"));
    await itsTurn();
    expect(port.changes).toEqual([]);
  });

  it("keeps an I typed on a search answer row out of the inspector when a press arrives within the wait", async () => {
    await WATER_INSPECTOR.load();
    await inTheShell();
    fireEvent.change(bar(), { target: { value: "harbor" } });
    const row = await waitFor(() => {
      const el = answer()?.querySelector<HTMLElement>("[data-row]") ?? null;
      if (el === null) throw new Error("no answer row yet");
      return el;
    });
    act(() => row.focus());
    late(key("i"), 10, row);
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    late(new MouseEvent("pointerdown", { bubbles: true }), 100, bar());
    act(() => bar().focus());
    fireEvent.click(bar());
    await waitFor(() => expect(bar().value).toContain("i"));
    await itsTurn();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
  });

  it("does not fire a delayed Mac Option flag when the shell covers the map or a room asks meanwhile", async () => {
    let isCovered = false;
    const listeners = new Set<() => void>();
    const setCovered = (next: boolean) => {
      isCovered = next;
      for (const fn of listeners) fn();
    };
    const useCovered = () =>
      useSyncExternalStore(
        (fn) => {
          listeners.add(fn);
          return () => listeners.delete(fn);
        },
        () => isCovered,
      );
    let roomAsks = false;
    const asks = vi.fn(() => roomAsks);
    const pressSpy = vi.fn();
    rig();
    const places = placesFixture(0).map((place) =>
      place.id === "messages"
        ? { ...place, reading: { ...place.reading, press: pressSpy } }
        : place,
    );
    const port = placesPort(places, docFixture(0));
    render(
      <RiverView
        shell={{ ...shellWith(port), useCovered }}
        rooms={{
          isHere: () => true,
          mayLeave: (commit) => commit(),
          show: () => {},
          placeOf: () => undefined,
          asks,
          connect: () => {},
        }}
      />,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    const optionTwo = () =>
      new KeyboardEvent("keydown", {
        key: "™",
        code: "Digit2",
        altKey: true,
        bubbles: true,
        cancelable: true,
      });

    late(optionTwo(), 10);
    expect(pressSpy).not.toHaveBeenCalled();
    act(() => setCovered(true));
    await itsTurn();
    expect(pressSpy).not.toHaveBeenCalled();
    act(() => setCovered(false));

    late(optionTwo(), 10);
    expect(pressSpy).not.toHaveBeenCalled();
    roomAsks = true;
    await itsTurn();
    expect(asks).toHaveBeenCalled();
    expect(pressSpy).not.toHaveBeenCalled();
    roomAsks = false;

    late(optionTwo(), 10);
    expect(pressSpy).not.toHaveBeenCalled();
    await itsTurn();
    expect(pressSpy).toHaveBeenCalledTimes(1);
  });

  it("pins as ever where no press was before it", async () => {
    const { port } = await inTheShell();
    await inNotes();
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    late(key("p"), 900);
    expect(port.changes).toEqual([]);
    await waitFor(() => expect(port.changes).toHaveLength(1));
  });

  const light = () => document.querySelector<HTMLElement>(".journey-view")?.dataset.light;

  it.each([
    ["on a stone of the map", () => river().querySelector<HTMLElement>("[data-stone-button]")],
    ["on the bar beside it", () => document.getElementById("journey-places")],
  ])("changes the light a moment later, with the focus %s, and once for each", async (_, on) => {
    await inTheShell();
    const before = light();
    act(() => on()?.focus());
    late(key("l"), 900);
    expect(light()).toBe(before);
    // The second waits with it, and then sees what the first did.
    late(key("l"), 850);
    expect(light()).toBe(before);
    const lights: (string | null | undefined)[] = [];
    const seen = new MutationObserver((all) => lights.push(...all.map((one) => one.oldValue)));
    seen.observe(document.querySelector(".journey-view") as Element, {
      attributeFilter: ["data-light"],
      attributeOldValue: true,
    });
    await waitFor(() => expect(lights).toHaveLength(2));
    await itsTime();
    seen.disconnect();
    expect(lights).toHaveLength(2);
    expect(new Set([...lights, light()]).size).toBe(3);
  });

  it("has its turn before Escape, which drops it as little as any other key", async () => {
    await inTheShell();
    await inNotes();
    act(() => river().querySelector<HTMLElement>("[data-stone-button]")?.focus());
    const before = light();
    late(key("l"), 900);
    expect(light()).toBe(before);
    late(key("Escape"), 0);
    expect(light()).not.toBe(before);
  });

  it("does nothing any more under a view that covered the map meanwhile", async () => {
    await inTheShell();
    act(() => chooseRoomSize("files", true));
    // Once before, so that its code is there and it opens within the wait.
    goToView("files");
    await waitFor(() => expect(roomBox()?.dataset.size).toBe("full"));
    await leaveRoom();
    const before = light();
    act(() => river().querySelector<HTMLElement>("[data-stone-button]")?.focus());
    late(key("l"), 900);
    expect(light()).toBe(before);
    late(new MouseEvent("pointerdown", { bubbles: true }), 1_900, document.body);
    goToView("files");
    await waitFor(() => expect(roomBox()?.dataset.size).toBe("full"));
    await itsTime();
    expect(light()).toBe(before);
  });

  it("does nothing any more where the map is gone, for a view in its place", async () => {
    const { port } = await inTheShell();
    await inNotes();
    nowhere();
    late(key("p"), 900);
    late(new MouseEvent("pointerdown", { bubbles: true }), 1_900, document.body);
    goToView("keeperbook");
    expect(document.querySelector(".journey-view")).toBeNull();
    await itsTime();
    expect(port.changes).toEqual([]);
  });

  it("does nothing in a dialog's place, and touches none of a dialog's keys", async () => {
    const { port } = await inTheShell();
    await inNotes();
    nowhere();
    late(key("p"), 900);
    late(new MouseEvent("pointerdown", { bubbles: true }), 1_900, document.body);
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    const yes = document.createElement("button");
    dialog.append(yes);
    document.body.append(dialog);
    yes.focus();
    for (const which of ["Enter", " "]) {
      const event = key(which);
      late(event, 900, yes);
      expect(event.defaultPrevented).toBe(false);
    }
    await itsTime();
    dialog.remove();
    expect(port.changes).toEqual([]);
  });
});

it("tells of a part that came late in the drawing it comes with, and not after it", () => {
  const order: string[] = [];
  const say = (what: string) => {
    order.push(what);
  };
  function Around() {
    useLayoutEffect(() => say("drawn"), []);
    return <Mounted then={() => say("told")} />;
  }
  render(<Around />);
  expect(order).toEqual(["told", "drawn"]);
});

describe("what is typed right after a press", () => {
  it.each([
    ["on the stone", () => {}],
    ["nowhere", () => nowhere()],
  ])("is in the filter of a stone that is read first, with the focus %s", async (_, put) => {
    const drives = gate(() => true);
    const { port } = await inTheShell({ gate: drives });
    const stone = await waitFor(() => {
      const el = document.querySelector('[data-place="right"] [data-stone-button]');
      if (el === null) throw new Error("no stone beside it yet");
      return el;
    });
    fireEvent.contextMenu(stone);
    const menu = await screen.findByRole("menu");
    drives.shut();
    fireEvent.click(within(menu).getByText(/^Filter inside /));
    put();
    const at = crumbs();
    for (const one of ["p", "l", "a"]) press(one);
    await settle();
    expect(crumbs()).toEqual(at);
    expect(port.changes).toEqual([]);
    await drives.open();
    const field = await waitFor(() => {
      const el = river().querySelector<HTMLInputElement>("[data-filter-field]");
      if (el === null) throw new Error("not yet");
      return el;
    });
    await waitFor(() => expect(field).toHaveFocus());
    await waitFor(() => expect(field).toHaveValue("pla"));
    expect(port.changes).toEqual([]);
  });

  it("is the map's again where that stone cannot be read, and the person is told", async () => {
    let fails = false;
    const answer = () => {
      if (fails) throw { code: "UNAVAILABLE", reason: "offline", message: "no", retryable: true };
      return undefined;
    };
    await inTheShell({ drives: { answer } });
    const stone = await waitFor(() => {
      const el = document.querySelector('[data-place="right"] [data-stone-button]');
      if (el === null) throw new Error("no stone beside it yet");
      return el;
    });
    fireEvent.contextMenu(stone);
    const menu = await screen.findByRole("menu");
    fails = true;
    fireEvent.click(within(menu).getByText(/^Filter inside /));
    await screen.findByRole("alert");
    await settle();
    const light = () => document.querySelector<HTMLElement>(".journey-view")?.dataset.light;
    const before = light();
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    river().querySelector<HTMLElement>("[data-stone-button]")?.focus();
    press("l");
    await waitFor(() => expect(light()).not.toBe(before));
  });

  it("chooses a row of the list of places, and pins nothing", async () => {
    let come = (_: ComponentType<PlacesListProps>) => {};
    // As the shell loads it (`journey-shell.tsx`).
    const placesList = () => {
      awaitField();
      return new Promise<ComponentType<PlacesListProps>>((done) => (come = done));
    };
    const { port } = await inTheShell({ more: { placesList } });
    await inNotes();
    fireEvent.click(button());
    for (const one of ["p", "i"]) press(one);
    await settle();
    expect(list()).toBeNull();
    expect(port.changes).toEqual([]);
    await act(async () => come(PlacesList));
    await waitFor(() =>
      expect((document.activeElement as HTMLElement).dataset.listed).toBe("place:pins"),
    );
    expect(port.changes).toEqual([]);
    // From here on they are the list's own.
    press("Home");
    await waitFor(() =>
      expect((document.activeElement as HTMLElement).dataset.listed).toBe("view:home"),
    );
  });

  it("opens the row of that list which it marked, where Enter came after it", async () => {
    let come = (_: ComponentType<PlacesListProps>) => {};
    const placesList = () => {
      awaitField();
      return new Promise<ComponentType<PlacesListProps>>((done) => (come = done));
    };
    await inTheShell({ more: { placesList } });
    await inNotes();
    fireEvent.click(button());
    for (const one of ["r", "e", "c", "Enter"]) press(one);
    const said = vi.spyOn(console, "error");
    await act(async () => come(PlacesList));
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    expect(list()).toBeNull();
    // Closed first and whole, and not from within its own drawing.
    expect(said).not.toHaveBeenCalled();
    said.mockRestore();
  });
});
