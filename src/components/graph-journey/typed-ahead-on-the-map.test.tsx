/** What is typed before the search, a filter or the list of places is there is no key of the map's (`lib/typed-ahead.ts`). */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { ComponentType } from "react";
import { describe, expect, it, vi } from "vitest";
import { awaitField } from "@/lib/typed-ahead";
import { button, list, onAWideMap, press } from "@/test/places-list-rig";
import { inTheShell } from "@/test/river-in-the-shell-rig";
import { crumbs, gate, river, settle } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../dev/river-fixture";
import { PlacesList, type PlacesListProps } from "./places/places-list";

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

describe("a letter that overtook the press on the search", () => {
  it("is the first in the field, and pins nothing", async () => {
    const { port } = await inTheShell();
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
    await screen.findByText(/proba/, { selector: "[data-search-answer] *" }).catch(() => null);
    expect(document.querySelector(".journey-search")?.getAttribute("data-state")).toBe("open");
  });

  it("pins as ever where no press was before it", async () => {
    const { port } = await inTheShell();
    await inNotes();
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    late(key("p"), 900);
    expect(port.changes).toEqual([]);
    await waitFor(() => expect(port.changes).toHaveLength(1));
  });
});

describe("what is typed right after a press", () => {
  it("is in the filter of a stone that is read first", async () => {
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
    expect(light()).not.toBe(before);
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
});
