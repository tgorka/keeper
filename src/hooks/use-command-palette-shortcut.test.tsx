/** keeper's search key has one meaning wherever keeper has the focus and a River stands (all-in-river E04-REQ-06). */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { dispatchPaletteAction } from "@/components/command-palette/actions";
import { OwnInBar } from "@/components/graph-journey/commands/keepers-own";
import type { JourneyCommandsShell } from "@/components/graph-journey/shell-port";
import type { PaletteActionVm } from "@/lib/ipc/client";
import type { PlatformDisclosureVm } from "@/lib/ipc/gen/PlatformDisclosureVm";
import { resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { chooseRoomSize } from "@/lib/room/rooms";
import { commandPaletteStore } from "@/lib/stores/command-palette";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { onAWideMap, standsOn } from "@/test/places-list-rig";
import { goToView, inTheShell, mayLeave, roomBox } from "@/test/river-in-the-shell-rig";
import { answer, back, river, settle } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../dev/river-fixture";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

const action = (id: string, title: string): PaletteActionVm =>
  ({
    id,
    title,
    category: "Navigation",
    keywords: [],
    shortcut: null,
    requiresOpenChat: false,
  }) as never;
const COMMANDS = [
  action("open-sync", "Open Sync"),
  action("open-files", "Open Files"),
  action("sync-now", "Sync now"),
];
const ran = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  syncNow: ran,
  paletteQuery: async (needle: string) => ({
    contacts: [],
    chats: [],
    actions: COMMANDS.filter(({ title }) => title.toLowerCase().includes(needle.toLowerCase())),
  }),
}));

onAWideMap();
afterEach(() => {
  commandPaletteStore.getState().close();
  riverFailureStore.getState().setFailed(false);
  resetLeafDraftsForTest();
  resetRequestedPlaceForTest();
  platformStore.setState({ disclosure: null });
  ran.mockClear();
});

const altK = (on: Element = document.activeElement ?? document.body) =>
  fireEvent.keyDown(on, { key: "k", code: "KeyK", altKey: true });
const bar = () => screen.getByRole<HTMLInputElement>("searchbox", { name: "Search every drive" });
const unfolded = () =>
  document.querySelector(".journey-search")?.getAttribute("data-state") === "open";
const pressEscape = () => fireEvent.keyDown(bar(), { key: "Escape", code: "Escape" });
const write = (value: string) => fireEvent.change(bar(), { target: { value } });
const words = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Words" });
const Page = () => <textarea aria-label="The page" defaultValue="a page that somebody writes" />;
const OWN: JourneyCommandsShell = {
  own: async () => OwnInBar,
  runCommand: (id) => void dispatchPaletteAction(id, null),
  openPalette: vi.fn(),
};
const open = (
  commands: JourneyCommandsShell | undefined = OWN,
  more: Parameters<typeof inTheShell>[0] = {},
) => inTheShell({ ...more, more: { commands, LeafViewer: Page } });
const inRoom = async (view = "files", full = false) => {
  if (full) act(() => chooseRoomSize(view as "files", true));
  goToView(view);
  await screen.findByRole("textbox", { name: "Words" });
  words().focus();
  words().setSelectionRange(4, 10);
};
const searches = async () => {
  await waitFor(() => expect(bar()).toHaveFocus());
  expect(unfolded()).toBe(true);
  expect(commandPaletteStore.getState().isOpen).toBe(false);
};

describe("the search key", () => {
  it("has the bar on the map, and Escape gives the focus back to the row it was on", async () => {
    await open();
    const row = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.notes}"]`,
    ) as HTMLElement;
    row.focus();
    altK();
    await searches();
    pressEscape();
    expect(unfolded()).toBe(false);
    expect(row).toHaveFocus();
  });

  it("forgets where they were once they went on, and a later visit does not lead back there", async () => {
    await open();
    const row = document.querySelector<HTMLElement>(
      `[data-row="${RIVER_IDS.notes}"]`,
    ) as HTMLElement;
    row.focus();
    altK();
    await searches();
    const options = screen.getByRole("button", { name: "Options" });
    act(() => options.focus());
    expect(unfolded()).toBe(false);
    // By the mouse this time.
    fireEvent.pointerDown(bar());
    fireEvent.mouseDown(bar());
    act(() => bar().focus());
    fireEvent.click(bar());
    await searches();
    pressEscape();
    expect(unfolded()).toBe(false);
    expect(row).not.toHaveFocus();
    expect(river().contains(document.activeElement)).toBe(true);
  });

  it("has it with the focus nowhere, and from what stands beside the map", async () => {
    await open();
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    altK(document.body);
    await searches();
    pressEscape();
    // Nobody was anywhere: the stone has the focus, as ever.
    expect(river().contains(document.activeElement)).toBe(true);
  });

  it.each([
    ["on the stone", false],
    ["in full screen", true],
  ])("has it from a text field of a room %s, and Escape gives back the same cursor", async (_, full) => {
    await open();
    await inRoom("files", full);
    const field = words();
    expect(roomBox()?.dataset.size).toBe(full ? "full" : "stone");
    altK();
    await searches();
    expect(roomBox()).toHaveAttribute("data-hidden");
    expect(document.querySelector("[data-covered]")).toBeNull();
    pressEscape();
    await waitFor(() => expect(field).toHaveFocus());
    expect(words()).toBe(field);
    expect([field.selectionStart, field.selectionEnd]).toEqual([4, 10]);
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    expect(document.querySelector("[data-covered]") !== null).toBe(full);
  });

  it("has it in an open file, on the stone and in full screen, and gives back its cursor", async () => {
    await open();
    for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
      await waitFor(() =>
        expect(document.querySelector(`.journey-face [data-row="${id}"]`)).not.toBeNull(),
      );
      fireEvent.click(document.querySelector(`.journey-face [data-row="${id}"]`) as HTMLElement);
      await waitFor(() => expect(river().dataset.stone).toBe(id));
    }
    const row = await waitFor(() => {
      const el = document.querySelector<HTMLElement>(
        `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
      );
      if (el === null) throw new Error("the file is not listed yet");
      return el;
    });
    fireEvent.click(row);
    fireEvent.doubleClick(row);
    const page = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: "The page" });
    const box = () => document.querySelector<HTMLElement>(".journey-file-box");
    for (const full of [false, true]) {
      if (full) fireEvent.click(screen.getByRole("button", { name: /Full screen/ }));
      page.focus();
      page.setSelectionRange(7, 7);
      altK();
      await searches();
      expect(box()).toHaveAttribute("data-hidden");
      expect(document.querySelector(".journey-body")).not.toHaveAttribute("inert");
      pressEscape();
      await waitFor(() => expect(page).toHaveFocus());
      expect(page.selectionStart).toBe(7);
      expect(box()).not.toHaveAttribute("data-hidden");
      expect(document.querySelector(".journey-body")?.hasAttribute("inert")).toBe(full);
      // Nobody was anywhere, or what had it is gone: the file has it, and never the folded field.
      act(() => page.blur());
      altK(document.body);
      await searches();
      pressEscape();
      expect(document.activeElement?.closest(".journey-search")).toBeNull();
      await waitFor(() => expect(page).toHaveFocus());
    }
    // A question of the file's stands before all of it: the search could not take the focus from it.
    const question = document.createElement("div");
    question.setAttribute("role", "alertdialog");
    box()?.append(question);
    altK(page);
    expect(unfolded()).toBe(false);
    expect(commandPaletteStore.getState().isOpen).toBe(true);
    question.remove();
  });

  it("opens the palette without a River, in keeper's other views and under a dialog", async () => {
    await open();
    act(() => riverFailureStore.getState().setFailed(true));
    altK(document.body);
    expect(commandPaletteStore.getState().isOpen).toBe(true);
    act(() => commandPaletteStore.getState().close());
    act(() => riverFailureStore.getState().setFailed(false));

    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    altK(document.body);
    expect(commandPaletteStore.getState().isOpen).toBe(true);
    dialog.remove();
    // The same key closes it again: it is a dialog itself.
    act(() => commandPaletteStore.getState().close());

    goToView("keeperbook");
    await settle();
  });
});

describe("what is written in the bar over a view", () => {
  it("stands on the stone while they write, and Escape leads back to the view and its cursor", async () => {
    await open();
    await inRoom();
    const asked = vi.fn(async () => true);
    mayLeave.answer = asked;
    altK();
    await searches();
    write("harbor");
    await screen.findByRole("list", { name: "Search results" });
    await settle();
    // The view was not asked in the middle of a word, and is there under the answer.
    expect(asked).not.toHaveBeenCalled();
    expect(roomBox()?.dataset.room).toBe("files");
    expect(document.querySelector(".journey-plane")).not.toHaveAttribute("data-roomed");
    pressEscape();
    await waitFor(() => expect(words()).toHaveFocus());
    expect([words().selectionStart, words().selectionEnd]).toEqual([4, 10]);
    expect(answer()).toBeNull();
    expect(asked).not.toHaveBeenCalled();
    expect(back().disabled).toBe(false);
  });

  it.each([
    ["Enter and then", true],
    ["", false],
  ])("leads off the view by %s the way down to the answer, and Back leads to the view", async (_, enter) => {
    await open();
    await inRoom();
    altK();
    await searches();
    write("harbor");
    if (enter) {
      fireEvent.keyDown(bar(), { key: "Enter" });
      await waitFor(() => expect(roomBox()).toBeNull());
      // As on the map: the cursor stays in the bar.
      expect(bar()).toHaveFocus();
    }
    await screen.findByRole("list", { name: "Search results" });
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    await waitFor(() => expect(roomBox()).toBeNull());
    await waitFor(() => expect(answer()?.contains(document.activeElement)).toBe(true));
    fireEvent.click(back());
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
  });

  it("leaves a view that does not let them go where it was", async () => {
    await open();
    await inRoom();
    mayLeave.answer = async () => false;
    altK();
    await searches();
    write("harbor");
    fireEvent.keyDown(bar(), { key: "Enter" });
    await screen.findByRole("list", { name: "Search results" });
    await settle(200);
    expect(roomBox()?.dataset.room).toBe("files");
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    expect(primaryViewStore.getState().view).toBe("files");
  });
});

describe("keeper's own in the bar", () => {
  const places = () => screen.queryByRole("region", { name: "Places" });

  it("finds the places of the list by name, and a row leads where the list's does", async () => {
    await open();
    altK(river());
    await searches();
    write("mess");
    // Chats is the one whose stone is called Messages.
    await waitFor(() => expect(places()).not.toBeNull());
    const rows = within(places() as HTMLElement).getAllByRole("button");
    expect(rows[0]).toHaveAccessibleName(/^Chats/);
    write("fil");
    await waitFor(() =>
      expect(
        within(places() as HTMLElement).getByRole("button", { name: "Files" }),
      ).toBeInTheDocument(),
    );
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    const file = within(places() as HTMLElement).getByRole("button", { name: "Files" });
    expect(file).toHaveFocus();
    fireEvent.keyDown(file, { key: "ArrowUp" });
    expect(bar()).toHaveFocus();
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    fireEvent.click(file);
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
    expect(unfolded()).toBe(false);
    expect(bar()).toHaveValue("");
  });

  it("has the palette's commands behind >, asks nothing of the drives, and runs the marked one", async () => {
    await open();
    altK(river());
    await searches();
    write("> sync");
    const options = () =>
      within(screen.getByRole("listbox", { name: "Command completions" }))
        .getAllByRole("option")
        .map((one) => one.textContent);
    await waitFor(() => expect(options()).toEqual(["Open Sync", "Sync now"]));
    await settle(400);
    expect(answer()).toBeNull();
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    expect(document.querySelector('.journey-commands [aria-selected="true"]')).toHaveTextContent(
      "Sync now",
    );
    fireEvent.keyDown(bar(), { key: "ArrowUp" });
    fireEvent.keyDown(bar(), { key: "Enter" });
    // As the row of the list: to its stone.
    await waitFor(() => expect(standsOn()).toBe("sync"));
    expect(unfolded()).toBe(false);
  });

  it("runs a command over a view that stays, with the cursor where it was", async () => {
    await open();
    await inRoom();
    altK();
    await searches();
    write(">now");
    fireEvent.keyDown(bar(), { key: "Enter" });
    await waitFor(() => expect(ran).toHaveBeenCalledOnce());
    await waitFor(() => expect(words()).toHaveFocus());
    expect(roomBox()?.dataset.room).toBe("files");
    expect(words().selectionStart).toBe(4);
  });
});

describe("before there is an answer", () => {
  it("Down past the places found does nothing, over a view as on the map", async () => {
    // The drives never answer.
    const answer = (operation: string) =>
      operation === "graph.search" ? new Promise(() => {}) : undefined;
    await open(OWN, { drives: { answer } });
    await inRoom();
    altK();
    await searches();
    write("fil");
    const found = await screen.findByRole("region", { name: "Places" });
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    const place = within(found).getByRole("button", { name: "Files" });
    expect(place).toHaveFocus();
    fireEvent.keyDown(place, { key: "ArrowDown" });
    await settle();
    expect(unfolded()).toBe(true);
    expect(bar()).toHaveValue("fil");
    expect(place).toHaveFocus();
    expect(roomBox()).toHaveAttribute("data-hidden");
  });
});

describe("> where there are no commands of keeper's", () => {
  it("is searched for on a phone, as any other text", async () => {
    // Its shell brings none, and Rust says that it is one.
    platformStore.setState({ disclosure: {} as PlatformDisclosureVm });
    await inTheShell({ more: { commands: undefined } });
    altK(river());
    await searches();
    write("> harbor");
    await waitFor(() => expect(answer()).not.toBeNull());
    expect(screen.queryByText(/its own window/)).toBeNull();
  });

  it("says where they are in a node's own window, and searches for nothing", async () => {
    await open({});
    altK(river());
    await searches();
    write("> harbor");
    expect(await screen.findByText(/its own window/)).toBeInTheDocument();
    await settle(400);
    expect(answer()).toBeNull();
  });
});

describe("Places in full screen", () => {
  it("opens the list over the view that makes way, and closed it gives the cursor back", async () => {
    await open();
    await inRoom("files", true);
    const field = words();
    fireEvent.click(
      await within(roomBox() as HTMLElement).findByRole("button", { name: /^Places/ }),
    );
    const list = await screen.findByRole("list", { name: "Places" });
    expect(roomBox()).toHaveAttribute("data-hidden");
    await settle();
    expect(list.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    await waitFor(() => expect(field).toHaveFocus());
    expect(roomBox()?.dataset.size).toBe("full");
    expect(document.querySelector("[data-covered]")).not.toBeNull();
  });
});
