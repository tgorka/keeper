/** The list of all places over a view of keeper's, and what is left of it in Options. */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { ComponentType } from "react";
import { describe, expect, it, vi } from "vitest";
import { followSlot } from "@/components/agents-inside/slot";
import type { CompanionInsideRect } from "@/lib/ipc/companion-inside";
import { chooseRoomSize } from "@/lib/room/rooms";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { button, list, onAWideMap, openList, press, row, standsOn } from "@/test/places-list-rig";
import { goToView, inTheShell, mayLeave, roomBox } from "@/test/river-in-the-shell-rig";
import { back, opened, rig, river, settle } from "@/test/river-map-rig";
import { PlacesList, type PlacesListProps } from "./places-list";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

onAWideMap();

const words = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Words" });
const inRoom = async (view: string, full = false) => {
  if (full) act(() => chooseRoomSize(view as "files", true));
  goToView(view);
  const box = await screen.findByRole("textbox", { name: "Words" });
  box.focus();
  words().setSelectionRange(11, 11);
};
/** In full screen the map's own button is covered: there is one in the room's bar. */
const pressPlaces = async (full: boolean) =>
  fireEvent.click(
    full
      ? await within(roomBox() as HTMLElement).findByRole("button", { name: /^Places/ })
      : button(),
  );
const letGo = () => act(() => (document.activeElement as HTMLElement).blur());

describe("from a room", () => {
  it("stands over it while it makes way, and gives the cursor back", async () => {
    await inTheShell();
    await inRoom("files");
    const box = words();
    await openList();
    expect(roomBox()).toHaveAttribute("data-hidden");
    expect(screen.getByRole("button", { name: "Back to Files" })).toBeInTheDocument();
    expect(row("Files")).toHaveAttribute("aria-current", "page");
    press("Escape");
    expect(list()).toBeNull();
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    await waitFor(() => expect(box).toHaveFocus());
    expect(box.selectionStart).toBe(11);
  });

  it("leads to another room in the place of this one, and Back to the one before", async () => {
    await inTheShell();
    await inRoom("files");
    await openList();
    fireEvent.click(row("Agents"));
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("agents"));
    await settle();
    expect(document.querySelectorAll(".room")).toHaveLength(1);
    fireEvent.click(back());
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
  });

  it.each([
    ["another room", /^Agents/],
    ["a stone", /^Sync/],
  ])("with unsaved work asks before it leads to %s, and all stays when the person stays", async (_, to) => {
    let answer = (_: boolean) => {};
    mayLeave.answer = () => new Promise((done) => (answer = done));
    await inTheShell();
    await inRoom("files");
    const box = words();
    fireEvent.change(box, { target: { value: "a sentence that goes on" } });
    box.setSelectionRange(9, 9);
    await openList();
    fireEvent.click(row(to));
    expect(list()).toBeNull();
    await act(async () => answer(false));
    await settle();
    expect(primaryViewStore.getState().view).toBe("files");
    expect(words()).toBe(box);
    expect(box).toHaveValue("a sentence that goes on");
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    expect(box).toHaveFocus();
    expect(box.selectionStart).toBe(9);
    expect(standsOn()).toBeNull();
  });
});

describe.each([
  ["on the stone", false],
  ["in full screen", true],
])("with the focus nowhere, over a room %s", (_, full) => {
  const stands = { room: "files", size: full ? "full" : "stone" };
  it("is closed by Escape, and the room is not left nor made smaller", async () => {
    await inTheShell();
    await inRoom("files", full);
    fireEvent.pointerMove(words());
    await pressPlaces(full);
    await screen.findByRole("list", { name: "Places" });
    // What pressing its title or the empty space in it does.
    letGo();
    expect(document.body).toHaveFocus();
    press("Escape");
    expect(list()).toBeNull();
    await waitFor(() => expect(words()).toHaveFocus());
    expect(words().selectionStart).toBe(11);
    expect(roomBox()?.dataset).toMatchObject(stands);
  });

  it("has the map's step Back on Alt and the left arrow, as from one of its rows", async () => {
    await inTheShell();
    for (const nowhere of [false, true]) {
      await inRoom("files", full);
      fireEvent.pointerMove(words());
      await pressPlaces(full);
      await screen.findByRole("list", { name: "Places" });
      if (nowhere) letGo();
      press("ArrowLeft", { altKey: true });
      await waitFor(() => expect(roomBox()).toBeNull());
      expect(list()).toBeNull();
      expect(primaryViewStore.getState().view).toBe("journey");
    }
  });
});

describe("the first press, while the list is still on its way", () => {
  const late = async (full: boolean, say = vi.fn()) => {
    let come = (_: ComponentType<PlacesListProps>) => {};
    let fail = (_: Error) => {};
    const placesList = () =>
      new Promise<ComponentType<PlacesListProps>>((done, not) => {
        come = done;
        fail = not;
      });
    await inTheShell({ more: { placesList, say } });
    await inRoom("files", full);
    await pressPlaces(full);
    await settle(120);
    return {
      say,
      come: () => act(async () => come(PlacesList)),
      fail: () => act(async () => fail(new Error("offline"))),
    };
  };

  it.each([
    ["on the stone", false],
    ["in full screen", true],
  ])("holds the way over a room %s, and then has the keyboard", async (_, full) => {
    const { come } = await late(full);
    expect(roomBox()).toHaveAttribute("data-hidden");
    expect(document.querySelector("[data-covered]")).toBeNull();
    await come();
    await waitFor(() => expect(list()?.contains(document.activeElement)).toBe(true));
    press("Escape");
    await waitFor(() => expect(words()).toHaveFocus());
    expect(words().selectionStart).toBe(11);
  });

  it("says where the person is that it did not come, and the view and its cursor are back", async () => {
    const { fail, say } = await late(true);
    await fail();
    expect(say).toHaveBeenCalledExactlyOnceWith("keeper could not open the places. Try again.");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    await waitFor(() => expect(words()).toHaveFocus());
  });
});

describe("over a stone with a native view", () => {
  it("hides that view while it stands there, and gives it back", async () => {
    const boxes = new Map<Element, DOMRect>();
    const measured = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this.matches("[data-places-list]")) return new DOMRect(300, 120, 700, 660);
      return boxes.get(this) ?? measured.call(this);
    });
    const { view } = await inTheShell();
    view.container.id = "root";
    const slot = document.createElement("section");
    boxes.set(slot, new DOMRect(350, 230, 640, 503));
    river().append(slot);
    const said: CompanionInsideRect[] = [];
    const follower = followSlot(slot, (place) => said.push(place));
    follower.wants(true);
    const shown = () => said[said.length - 1]?.shown;
    await waitFor(() => expect(shown()).toBe(true));
    await openList();
    await waitFor(() => expect(shown()).toBe(false));
    press("Escape");
    await waitFor(() => expect(shown()).toBe(true));
    follower.stop();
  });
});

describe("Options", () => {
  const entries = async () => {
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    const menu = await screen.findByRole("menu");
    return within(menu)
      .getAllByRole("menuitem")
      .map((item) => item.textContent);
  };

  it("lists no place where the bar has the button", async () => {
    await inTheShell();
    expect(await entries()).not.toContain("Recordings");
  });

  it("goes on listing them where it has none: a node's window, a phone, a tablet", async () => {
    rig();
    await opened();
    expect(screen.queryByRole("button", { name: /^Places(?! (behind|ahead))/ })).toBeNull();
    expect(await entries()).toContain("Recordings");
  });
});
