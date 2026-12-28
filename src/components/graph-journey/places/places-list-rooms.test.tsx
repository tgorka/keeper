/** The list of all places over a view of keeper's, and what is left of it in Options. */

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { ComponentType } from "react";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { followSlot } from "@/components/agents-inside/slot";
import type { CompanionInsideRect } from "@/lib/ipc/companion-inside";
import { chooseRoomSize } from "@/lib/room/rooms";
import { primaryViewStore } from "@/lib/stores/primary-view";
import {
  button,
  list,
  onAWideMap,
  openList,
  ownBack,
  press,
  row,
  standsOn,
} from "@/test/places-list-rig";
import { goToView, inTheShell, mayLeave, roomBox } from "@/test/river-in-the-shell-rig";
import { back, gate, opened, rig, river, settle } from "@/test/river-map-rig";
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
    expect(ownBack()).toHaveTextContent("Back to Files");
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

describe("the first press, from a stone or before there is one", () => {
  const onStone = () => river().querySelector<HTMLElement>("[data-stone-button]") as HTMLElement;

  it.each<[string, (fail: () => Promise<void>) => unknown]>([
    ["it is taken back", () => press("Escape")],
    ["the list does not come", (fail) => fail()],
  ])("gives the focus back to the stone where %s", async (_, ends) => {
    let fail = (_: Error) => {};
    const placesList = () => new Promise<never>((_, not) => (fail = not));
    await inTheShell({ more: { placesList, say: vi.fn() } });
    act(() => onStone().focus());
    fireEvent.click(button());
    await settle();
    // What a browser does with the focus in what goes out of reach.
    expect(onStone().closest("[inert]")).not.toBeNull();
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    await ends(() => act(async () => fail(new Error("offline"))));
    await waitFor(() => expect(onStone()).toHaveFocus());
    expect(onStone().closest("[inert]")).toBeNull();
  });

  it("covers also a map that is drawn only after it", async () => {
    const drives = gate(() => true);
    drives.shut();
    const going = inTheShell({ gate: drives });
    await waitFor(() => button());
    expect(document.querySelector(".journey-plane")).toBeNull();
    fireEvent.click(button());
    await settle();
    await drives.open();
    await act(async () => void (await going));
    const stone = await waitFor(() => {
      const el = document.querySelector('[data-place="river"]');
      if (el === null) throw new Error("not drawn yet");
      return el;
    });
    await screen.findByRole("list", { name: "Places" });
    expect(stone).toHaveAttribute("inert");
    press("Escape");
    await waitFor(() => expect(list()).toBeNull());
    expect(stone).not.toHaveAttribute("inert");
  });
});

describe("what gives way to the list", () => {
  /** The app's own styles, and a control that animates all of itself, as keeper's buttons, badges and switches do. */
  const dressed = (...files: string[]) => {
    const sheet = document.createElement("style");
    sheet.textContent = [
      ".transition-all { transition: all 150ms; }",
      ...files.map((file) => readFileSync(resolve(__dirname, file), "utf8")),
    ].join("\n");
    document.head.append(sheet);
    onTestFinished(() => sheet.remove());
  };
  const control = (into: Element) => {
    const button = document.createElement("button");
    button.className = "transition-all";
    into.append(button);
    return () => {
      const { visibility, transition } = getComputedStyle(button);
      return { visibility, transition };
    };
  };
  const GONE = { visibility: "hidden", transition: "none" };
  const never = () => new Promise<never>(() => {});

  // jsdom runs no transition: that none is begun is what the computed style says, and that the eye sees none is for a browser.
  it("takes a view away whole and at once, and out of reach in the same drawing", async () => {
    dressed("../../room/room.css");
    await inTheShell({ more: { placesList: never } });
    await inRoom("files");
    const box = roomBox() as HTMLElement;
    const looks = control(box);
    expect(looks()).toEqual({ visibility: "visible", transition: "all 150ms" });
    const seen: { hidden: boolean; inert: boolean }[] = [];
    const drawn = new MutationObserver(() =>
      seen.push({ hidden: box.hasAttribute("data-hidden"), inert: box.hasAttribute("inert") }),
    );
    drawn.observe(box, { attributes: true });
    await pressPlaces(false);
    // The list is not there, nor will it be: this is what stands while it is waited for.
    expect(list()).toBeNull();
    expect(looks()).toEqual(GONE);
    await settle();
    expect(seen.length).toBeGreaterThan(0);
    for (const one of seen) expect(one).toEqual({ hidden: true, inert: true });
    press("Escape");
    expect(box).not.toHaveAttribute("inert");
    expect(looks().visibility).toBe("visible");
    drawn.disconnect();
  });

  it("takes the stone under it away the same way, and says that the list is coming", async () => {
    dressed("../river-controls.css");
    await inTheShell({ more: { placesList: never } });
    const looks = control(river().querySelector(".journey-face") as Element);
    expect(looks().visibility).toBe("visible");
    fireEvent.click(button());
    expect(looks()).toEqual(GONE);
    const says = screen.getByText("Opening Places…");
    expect(says).toHaveAttribute("role", "status");
    // Not before 300 ms: what comes in a moment does not flicker before it.
    expect(getComputedStyle(says).animation).toContain("300ms");
    press("Escape");
    expect(screen.queryByText("Opening Places…")).toBeNull();
    expect(looks().visibility).toBe("visible");
  });

  it.each([
    [
      "an open file",
      "../open-file/open-file.css",
      '<div class="journey-file-box" data-hidden=""></div>',
    ],
    [
      "the stone under a view",
      "../river-controls.css",
      '<div class="journey-plane" data-roomed=""><ul><li data-place="river"></li></ul></div>',
    ],
    [
      "the stone under a file",
      "../river-controls.css",
      '<div class="journey-plane" data-filed=""><ul><li data-place="river"></li></ul></div>',
    ],
  ])("lets nothing linger of %s", (_, file, html) => {
    dressed(file);
    const page = document.createElement("div");
    page.innerHTML = html;
    document.body.append(page);
    onTestFinished(() => page.remove());
    const looks = control(page.querySelector("li") ?? (page.firstElementChild as Element));
    expect(looks().transition).toBe("none");
  });
});

describe("over a stone with a native view", () => {
  it.each([
    ["while it stands there", false],
    ["from the press on, while it is on its way", true],
  ])("hides that view %s, and gives it back", async (_, waits) => {
    const boxes = new Map<Element, DOMRect>();
    const measured = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this.matches("[data-places-list], .places-waits")) return new DOMRect(300, 120, 700, 660);
      return boxes.get(this) ?? measured.call(this);
    });
    const { view } = await inTheShell(
      waits ? { more: { placesList: () => new Promise(() => {}) } } : {},
    );
    view.container.id = "root";
    const slot = document.createElement("section");
    boxes.set(slot, new DOMRect(350, 230, 640, 503));
    river().append(slot);
    const said: CompanionInsideRect[] = [];
    const follower = followSlot(slot, (place) => said.push(place));
    follower.wants(true);
    const shown = () => said[said.length - 1]?.shown;
    await waitFor(() => expect(shown()).toBe(true));
    if (waits) fireEvent.click(button());
    else await openList();
    await waitFor(() => expect(shown()).toBe(false));
    // The stone it may stand on is out of reach as well.
    const stone = document.querySelector('[data-place="river"]');
    expect(stone).toHaveAttribute("inert");
    press("Escape");
    await waitFor(() => expect(shown()).toBe(true));
    expect(stone).not.toHaveAttribute("inert");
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
