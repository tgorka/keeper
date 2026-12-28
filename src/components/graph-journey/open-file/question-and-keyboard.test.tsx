/**
 * A question about words that would be lost has the keyboard, whatever covered the file when it was put; and whoever stays goes on
 * where they were. In the shell's real ground, with the focus as a browser gives it: to nothing that is `inert`.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { filesReadonlyGet, filesReadonlyText, journeyHoldClose } from "@/lib/ipc/client";
import { openOnRiver, requestRiverPlace } from "@/lib/places/requested-place";
import { chooseRoomSize } from "@/lib/room/rooms";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { lateClick } from "@/test/late-click";
import { list, onAWideMap, openList, press, row, standsOn } from "@/test/places-list-rig";
import { goToView, inTheShell, roomBox } from "@/test/river-in-the-shell-rig";
import { flags, gate, rig, river, settle, shellWith } from "@/test/river-map-rig";
import { RIVER_IDS, riverLeafText } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { LeafViewer } from "../leaf-viewer";
import RiverView from "../river-view";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  journeyHoldClose: vi.fn(async () => {}),
  settingsPublication: vi.fn(async () => null),
}));

onAWideMap();
beforeEach(() => {
  vi.mocked(filesReadonlyGet).mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText).mockImplementation(async (_domain, entry) => ({
    text: riverLeafText(entry) ?? "Sample text",
    truncated: false,
  }));
});
afterEach(() => {
  resetLeafDraftsForTest();
  vi.unstubAllGlobals();
});

const box = () => document.querySelector<HTMLElement>(".journey-file-box");
const text = () => box()?.querySelector<HTMLElement>(".cm-content") as HTMLElement;
const words = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Words" });
const found = () => [...document.querySelectorAll<HTMLElement>("[data-search-answer] [data-row]")];
const flag = (name: string) =>
  within(flags()).getByRole("button", { name: new RegExp(`^Go to ${name}`) });
const parent = () =>
  document.querySelector<HTMLElement>('[data-place="parent"] [data-stone-button]') as HTMLElement;
const question = () => screen.queryByRole("alertdialog", { name: "Unsaved changes" });
const choice = () =>
  within(question() as HTMLElement).getByRole("button", { name: "Save & continue" });

const listed = (id: string) =>
  waitFor(() => {
    const el = document.querySelector<HTMLElement>(`.journey-face [data-row="${id}"]`);
    if (el === null) throw new Error("not listed yet");
    return el;
  });
const toYear = async () => {
  for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
    fireEvent.click(await listed(id));
    await waitFor(() => expect(river().dataset.stone).toBe(id));
  }
};
/** Opens a file from the list and writes in it, with the cursor there. */
const write = async () => {
  const file = await listed(RIVER_IDS.harborWalk);
  fireEvent.click(file);
  fireEvent.doubleClick(file);
  await waitFor(() => expect(text()).toBeInstanceOf(HTMLElement));
  act(() => text().focus());
  const view = EditorView.findFromDOM(text());
  act(() => view?.dispatch({ changes: { from: 0, insert: "Mine. " } }));
};
const inTheFile = async (panes = {}, more = {}) => {
  await inTheShell({ more: { LeafViewer }, panes, ...more });
  await toYear();
  await write();
};
/** The same in a node's own window, and what the system calls as it is to be closed. */
const inAWindow = async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  rig();
  const port = placesPort(placesFixture(0), docFixture(0));
  const closeWindow = vi.fn(async () => {});
  render(<RiverView shell={{ ...shellWith(port), LeafViewer, closeWindow }} detached />);
  await screen.findByRole("list", { name: "All drives entries" });
  await toYear();
  await write();
  const close = async () => {
    await waitFor(() => expect(journeyHoldClose).toHaveBeenCalledWith(expect.any(Function)));
    act(() => (vi.mocked(journeyHoldClose).mock.lastCall?.[0] as () => void)());
  };
  return { close, closeWindow };
};
/** An answer over the file, with the second of its rows in the person's hand. */
const underAnAnswer = async () => {
  const bar = screen.getByRole("searchbox");
  act(() => bar.focus());
  fireEvent.change(bar, { target: { value: "Winter" } });
  await waitFor(() => expect(found().length).toBeGreaterThan(1));
  fireEvent.keyDown(bar, { key: "ArrowDown" });
  await waitFor(() => expect(box()).toHaveAttribute("inert"));
  act(() => found()[1].focus());
  expect(found()[1]).toHaveFocus();
};

/** The question stands, is to be reached and has the focus on its first choice; Escape closes it, pressed where the focus is. */
const isAnsweredByKeys = async () => {
  await waitFor(() => expect(question()).not.toBeNull());
  await waitFor(() => expect(choice()).toHaveFocus());
  expect(question()?.closest("[inert], [data-hidden]")).toBeNull();
  press("Escape");
  await waitFor(() => expect(question()).toBeNull());
};
/** Not only for a moment: nothing takes it from there again. */
const hasFocus = async (who: () => HTMLElement) => {
  await waitFor(() => expect(who()).toHaveFocus());
  await settle(120);
  expect(who()).toHaveFocus();
  expect(box()).toHaveTextContent("Mine.");
};

describe("the question about unsaved words hears only what was meant for it", () => {
  const enter = (repeat: boolean) =>
    fireEvent.keyDown(document.activeElement ?? document.body, {
      key: "Enter",
      code: "Enter",
      repeat,
    });

  const discard = () => within(question() as HTMLElement).getByRole("button", { name: "Discard" });

  it.each([
    ["as it repeats", true],
    ["by a click that comes of it", false],
  ])("not Enter held on what led to it, %s", async (_, repeat) => {
    await inTheFile();
    act(() => flag("Recordings").focus());
    enter(false);
    fireEvent.click(flag("Recordings"));
    await waitFor(() => expect(choice()).toHaveFocus());
    // `false`: the browser does not press the button by it.
    if (repeat) expect(enter(true)).toBe(false);
    // Discard, for it would show: there the question goes at once.
    else fireEvent.click(discard());
    await settle(120);
    expect(question()).not.toBeNull();
    // Let go and pressed anew it is an answer.
    fireEvent.keyUp(choice(), { key: "Enter", code: "Enter" });
    expect(enter(false)).toBe(true);
    fireEvent.click(discard());
    await waitFor(() => expect(question()).toBeNull());
  });

  it("not the second click of two on what led to it, though it falls on Discard", async () => {
    await inTheFile();
    // By when the hand made it, and not by how long this machine takes to draw the question.
    const pressed = performance.now();
    const second = () => lateClick(discard(), performance.now() - pressed);
    fireEvent.click(flag("Recordings"), { detail: 1 });
    await waitFor(() => expect(question()).not.toBeNull());
    second();
    expect(question()).not.toBeNull();
    // On a slow machine it is heard late, and is the second of two all the same.
    await settle(600);
    second();
    expect(question()).not.toBeNull();
    fireEvent.click(discard(), { detail: 1 });
    await waitFor(() => expect(question()).toBeNull());
  });

  it("but Enter at once after the press that led to it is one", async () => {
    await inTheFile();
    fireEvent.pointerDown(flag("Recordings"), { pointerId: 1 });
    fireEvent.pointerUp(flag("Recordings"), { pointerId: 1 });
    fireEvent.click(flag("Recordings"), { detail: 1 });
    await waitFor(() => expect(choice()).toHaveFocus());
    act(() => discard().focus());
    expect(enter(false)).toBe(true);
    fireEvent.click(discard());
    await waitFor(() => expect(question()).toBeNull());
  });

  it("nor is a key of it kept for the filter of the stone they want to go to", async () => {
    const drives = gate(() => true);
    await inTheFile({}, { gate: drives });
    fireEvent.contextMenu(parent());
    const menu = await screen.findByRole("menu");
    fireEvent.click(within(menu).getByText(/^Filter inside /));
    await waitFor(() => expect(choice()).toHaveFocus());
    expect(enter(false)).toBe(true);
    expect(fireEvent.keyDown(choice(), { key: " ", code: "Space" })).toBe(true);
    drives.shut();
    fireEvent.keyUp(choice(), { key: "Enter", code: "Enter" });
    fireEvent.keyUp(choice(), { key: " ", code: "Space" });
    fireEvent.click(discard());
    await waitFor(() => expect(question()).toBeNull());
    await settle();
    // Now they go, and what is typed from here on is for the field there.
    press("w");
    await drives.open();
    const field = () => river().querySelector<HTMLInputElement>("[data-filter-field]");
    await waitFor(() => expect(field()).toHaveFocus());
    await waitFor(() => expect(field()).toHaveValue("w"));
  });
});

describe("the question about unsaved words has the keyboard, and whoever stays is where they were", () => {
  it("over the file on the stone, by a flag that had the focus and by Escape", async () => {
    await inTheFile();
    flag("Recordings").focus();
    fireEvent.click(flag("Recordings"));
    await isAnsweredByKeys();
    await hasFocus(text);
    press("Escape");
    await isAnsweredByKeys();
    await hasFocus(text);
  });

  it("over the file in full screen", async () => {
    await inTheFile();
    fireEvent.click(within(box() as HTMLElement).getByRole("button", { name: "Full screen" }));
    await waitFor(() => expect(box()?.dataset.room).toBe("full"));
    act(() => text().focus());
    act(() => requestRiverPlace("recordings"));
    await isAnsweredByKeys();
    await hasFocus(text);
  });

  it("once more when another way is pressed while it stands", async () => {
    await inTheFile();
    fireEvent.click(flag("Recordings"));
    await waitFor(() => expect(choice()).toHaveFocus());
    act(() => parent().focus());
    fireEvent.click(parent());
    await isAnsweredByKeys();
    await hasFocus(text);
  });

  it("over an answer of the search that lies on the file", async () => {
    await inTheFile();
    await underAnAnswer();
    fireEvent.click(flag("Recordings"));
    await isAnsweredByKeys();
    await hasFocus(() => found()[1]);
    expect(box()).toHaveAttribute("inert");
  });

  it("in the same step in which it closes, so that the next key is theirs", async () => {
    await inTheFile();
    await underAnAnswer();
    fireEvent.click(flag("Recordings"));
    await waitFor(() => expect(choice()).toHaveFocus());
    // The frame shows a file that is asked for longer than a moment.
    await settle(120);
    press("Escape");
    expect(found()[1]).toHaveFocus();
  });

  it("under the search bar unfolded over the stones", async () => {
    await inTheFile();
    const bar = screen.getByRole("searchbox");
    act(() => bar.focus());
    fireEvent.change(bar, { target: { value: "Winter" } });
    await waitFor(() => expect(box()).toHaveAttribute("inert"));
    act(() => requestRiverPlace("recordings"));
    await isAnsweredByKeys();
    await hasFocus(() => bar);
  });

  it("from a row of the list of places, which goes first", async () => {
    await inTheFile();
    await openList();
    fireEvent.click(row(/^Recordings/));
    expect(list()).toBeNull();
    await isAnsweredByKeys();
    await hasFocus(text);
    expect(standsOn()).toBeNull();
  });

  it("under the list of places, by a stone beside it", async () => {
    await inTheFile();
    await openList();
    await waitFor(() => expect(list()?.contains(document.activeElement)).toBe(true));
    const on = document.activeElement as HTMLElement;
    fireEvent.click(parent());
    await isAnsweredByKeys();
    await hasFocus(() => on);
    expect(list()).not.toBeNull();
  });

  it.each([
    ["on the stone", false],
    ["in full screen, by the list of places", true],
  ])("under a view %s, by a step back past the file", async (_, full) => {
    // A view with nothing to ask is left at once, while the menu the step is chosen from still has the focus.
    await inTheFile({ files: <textarea aria-label="Words" /> });
    act(() => chooseRoomSize("files", full));
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    act(() => words().focus());
    if (full) {
      // The map's own bar is covered until the list makes the view give way.
      fireEvent.click(
        await within(roomBox() as HTMLElement).findByRole("button", { name: /^Places/ }),
      );
      await waitFor(() => expect(list()?.contains(document.activeElement)).toBe(true));
    }
    const behind = () => screen.getByRole("button", { name: "Places behind" });
    await waitFor(behind);
    act(() => behind().focus());
    fireEvent.click(behind());
    const items = await screen.findAllByRole("menuitem");
    const year = items.find((el) => el.textContent?.startsWith("2026")) as HTMLElement;
    act(() => year.focus());
    fireEvent.click(year);
    await isAnsweredByKeys();
    // The menu it was chosen from gave it back to its button, and there they are.
    await hasFocus(behind);
    expect(roomBox()?.dataset.room).toBe("files");
    if (!full) expect(roomBox()).not.toHaveAttribute("inert");
  });

  it.each([
    ["on the stone", false],
    ["in full screen", true],
  ])("off a view %s, which goes first", async (_, full) => {
    await inTheFile();
    act(() => chooseRoomSize("files", full));
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    act(() => words().focus());
    act(() => void openOnRiver("recordings"));
    await isAnsweredByKeys();
    expect(roomBox()).toBeNull();
    await hasFocus(text);
  });

  it("over an answer, when a node's own window is being closed", async () => {
    const { close, closeWindow } = await inAWindow();
    await underAnAnswer();
    await close();
    await isAnsweredByKeys();
    expect(closeWindow).not.toHaveBeenCalled();
    await hasFocus(() => found()[1]);
    expect(box()).toHaveAttribute("inert");
  });

  it("when a node's own window is being closed, not where they were asked long before", async () => {
    const { close } = await inAWindow();
    const bar = screen.getByRole("searchbox");
    act(() => bar.focus());
    fireEvent.click(flag("Recordings"));
    await isAnsweredByKeys();
    await hasFocus(() => bar);
    act(() => text().focus());
    await close();
    await isAnsweredByKeys();
    await hasFocus(text);
  });
});
