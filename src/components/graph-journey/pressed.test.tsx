/**
 * What only a press opens comes with that press (`pressed.ts`), over the real River: the map as it is
 * until the part is here, the focus where it lands when it was here already, a press taken back, and
 * a part that does not come.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { itsTurn } from "@/test/letter-turn";
import {
  answer,
  crumbs,
  enter,
  flags,
  goTo,
  opened,
  rig,
  river,
  settle,
} from "@/test/river-map-rig";
import { docFixture } from "../../../dev/river-places-fixture";
import {
  ACTION_DIALOG,
  came,
  FACE_FILTER,
  FEATURE_STONE,
  FOLDER_TEXTS_PANEL,
  type PressedPart,
  pressedPart,
  RELATION_NOTE,
  RIVER_MENU,
  SAVED_INSPECTOR,
  SEARCH_ANSWER,
  TOPIC_LIST,
  WATER_INSPECTOR,
} from "./pressed";

// What they press in it is what these tests are about: it is here, but where it is late on purpose.
beforeAll(() => RIVER_MENU.load());

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

/** `part` as on a slow day: not here until it is told to come, or to fail. */
function slow(part: PressedPart<unknown>) {
  const { get, load } = part;
  let here = false;
  const heard = new Set<() => void>();
  let asked: { came(): void; failed(raw: unknown): void }[] = [];
  vi.spyOn(part, "get").mockImplementation(() => (here ? get() : null));
  vi.spyOn(part, "subscribe").mockImplementation((changed) => {
    heard.add(changed);
    return () => heard.delete(changed);
  });
  const loads = vi.spyOn(part, "load").mockImplementation(
    () =>
      new Promise<void>((came, failed) => {
        asked.push({ came, failed });
      }),
  );
  const settled = (how: (one: (typeof asked)[number]) => void) =>
    act(async () => {
      const all = asked;
      asked = [];
      for (const one of all) how(one);
    });
  return {
    loads,
    async come() {
      await load();
      here = true;
      await settled((one) => one.came());
      await act(async () => {
        for (const changed of heard) changed();
      });
      await settle();
    },
    fail: () => settled((one) => one.failed(new Error("no such file"))),
  };
}

const panel = () => screen.queryByRole("complementary", { name: "Inspector" });
const option = (name: string | RegExp) => {
  fireEvent.click(screen.getByRole("button", { name: "Options" }));
  fireEvent.click(within(screen.getByRole("menu")).getByText(name).closest("button") as Element);
};
const pressEscape = () =>
  fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
const name = () => screen.getByRole("button", { name: "All drives contains Notes" });
const flag = (slot: number) =>
  document.querySelector<HTMLElement>(`.place-flag[data-slot="${slot}"]`) as HTMLElement;

describe("a part", () => {
  it("is asked for once, kept, and asked for again only when it did not come", async () => {
    let fails = true;
    const ask = vi.fn(async () => {
      if (fails) throw new Error("offline");
      return "the part";
    });
    const part = pressedPart("it", ask);
    const heard = vi.fn();
    part.subscribe(heard);
    await expect(Promise.all([part.load(), part.load()])).rejects.toThrow("offline");
    expect(ask).toHaveBeenCalledOnce();
    expect(part.get()).toBeNull();
    fails = false;
    await Promise.all([part.load(), part.load()]);
    await part.load();
    expect(ask).toHaveBeenCalledTimes(2);
    expect(part.get()).toBe("the part");
    expect(heard).toHaveBeenCalledOnce();
  });

  it("says that it did not come to a press that goes somewhere", async () => {
    const refuse = vi.fn();
    const part = pressedPart("this feature", () => Promise.reject(new Error("offline")));
    expect(await came(part, refuse)).toBe(false);
    expect(refuse).toHaveBeenCalledExactlyOnceWith(
      "keeper could not open this feature. Try again.",
    );
  });
});

it("loads no part as the river opens, nor as it is walked", async () => {
  const parts = [
    WATER_INSPECTOR,
    SAVED_INSPECTOR,
    ACTION_DIALOG,
    RELATION_NOTE,
    FEATURE_STONE,
    FOLDER_TEXTS_PANEL,
    RIVER_MENU,
    SEARCH_ANSWER,
    TOPIC_LIST,
  ];
  const loads = parts.map((part) => vi.spyOn(part, "load"));
  rig();
  await opened();
  await enter("Notes");
  await settle(300);
  for (const load of loads) expect(load).not.toHaveBeenCalled();
});

describe("the inspector that comes late", () => {
  it("takes the focus it was asked for with, and the flags stand over it", async () => {
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.matches(".journey-water-inspector") ? 206 : 0;
    });
    rig();
    await opened();
    const late = slow(WATER_INSPECTOR);
    option("Inspector");
    await settle();
    // The map is as it was, and may be walked.
    expect(panel()).toBeNull();
    expect(flag(2)).toHaveAttribute("data-form", "full");
    await late.come();
    expect(panel()).toBeInTheDocument();
    expect(document.activeElement).toBe(
      within(panel() as HTMLElement).getByRole("button", { name: "Close inspector" }),
    );
    expect(flag(2)).toHaveAttribute("data-form", "compact");
    const { top, height } = flag(2).style;
    expect(Number.parseFloat(top) + Number.parseFloat(height)).toBeLessThanOrEqual(941 - 206);
    // From now on it is there with the press.
    fireEvent.click(screen.getByRole("button", { name: "Close inspector" }));
    expect(panel()).toBeNull();
    fireEvent.keyDown(document.activeElement as Element, { key: "i" });
    await itsTurn();
    expect(panel()).toBeInTheDocument();
    expect(late.loads).toHaveBeenCalledOnce();
  });

  it("does not come when it was closed before, by its key or by Escape", async () => {
    rig();
    await opened();
    const late = slow(WATER_INSPECTOR);
    const stone = river().querySelector<HTMLElement>("[data-stone-button]") as HTMLElement;
    stone.focus();
    fireEvent.keyDown(stone, { key: "i" });
    fireEvent.keyDown(stone, { key: "i" });
    await itsTurn();
    option("Inspector");
    expect(document.body).toHaveFocus();
    pressEscape();
    // Where closing it leaves the focus.
    expect(river()).toContainElement(document.activeElement as HTMLElement);
    await late.come();
    expect(panel()).toBeNull();
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });

  it("leaves the focus to a person who went on to write", async () => {
    rig();
    await opened();
    const late = slow(WATER_INSPECTOR);
    option("Inspector");
    const field = screen.getByRole("searchbox", { name: /Search/ });
    act(() => field.focus());
    await late.come();
    expect(panel()).toBeInTheDocument();
    expect(field).toHaveFocus();
  });

  it("says that it did not come, and the next press asks again", async () => {
    rig();
    await opened();
    const late = slow(WATER_INSPECTOR);
    option("Inspector");
    await late.fail();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the inspector.");
    expect(river()).toContainElement(document.activeElement as HTMLElement);
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    expect(screen.getByRole("menuitemcheckbox", { name: /^Inspector/ })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /^Inspector/ }));
    expect(screen.queryByRole("alert")).toBeNull();
    await late.come();
    expect(panel()).toBeInTheDocument();
    expect(late.loads).toHaveBeenCalledTimes(2);
  });

  it("says nothing of one that nobody waits for any more", async () => {
    rig();
    await opened();
    const late = slow(WATER_INSPECTOR);
    option("Inspector");
    pressEscape();
    await late.fail();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("the inspector of a saved thing that comes late", () => {
  const saved = () => ({ ...docFixture(0), commands: { "place:messages": "messages" } });
  const heading = () => screen.getByRole("heading", { name: "Messages" });
  const onMessages = async () => {
    rig();
    await opened({ doc: saved() });
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
  };

  it("comes with its press, has the focus from a menu, and Escape before it takes it back", async () => {
    await onMessages();
    const late = slow(SAVED_INSPECTOR);
    fireEvent.keyDown(heading(), { key: "i" });
    await itsTurn();
    expect(panel()).toBeNull();
    pressEscape();
    // The first Escape was the inspector's: the feature's stone stands.
    expect(crumbs()).toEqual(["All drives", "Messages"]);
    option("Inspector");
    await late.come();
    expect(late.loads).toHaveBeenCalled();
    expect(
      within(panel() as HTMLElement).getByRole("button", { name: "Close inspector" }),
    ).toHaveFocus();
  });

  it("says that it did not come", async () => {
    await onMessages();
    const late = slow(SAVED_INSPECTOR);
    fireEvent.keyDown(heading(), { key: "i" });
    await itsTurn();
    await late.fail();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the inspector.");
    expect(panel()).toBeNull();
  });

  it("is not loaded when a press on the search arrives within the wait", async () => {
    await onMessages();
    const late = slow(SAVED_INSPECTOR);
    const search = screen.getByRole<HTMLInputElement>("searchbox");
    const letter = new KeyboardEvent("keydown", { key: "i", bubbles: true, cancelable: true });
    Object.defineProperty(letter, "timeStamp", { value: performance.now() - 10 });
    act(() => void heading().dispatchEvent(letter));
    expect(late.loads).not.toHaveBeenCalled();
    const down = new MouseEvent("pointerdown", { bubbles: true });
    Object.defineProperty(down, "timeStamp", { value: performance.now() - 100 });
    act(() => void search.dispatchEvent(down));
    act(() => search.focus());
    fireEvent.click(search);
    await waitFor(() => expect(search).toHaveValue("i"));
    await itsTurn();
    expect(late.loads).not.toHaveBeenCalled();
    expect(panel()).toBeNull();
  });
});

describe("the filter whose chips come late", () => {
  const field = () => screen.queryByRole("textbox", { name: "Filter Notes" });
  const magnifier = () => river().querySelector("[data-filter-toggle]") as HTMLElement;
  const chips = () => screen.queryByRole("group", { name: "Filters" });
  const light = () => document.querySelector(".journey-view")?.getAttribute("data-light");

  it.each([
    "the first press",
    "a later one",
  ])("has its field and the focus at once, so that no letter is a key of the map: %s", async (when) => {
    rig();
    await opened();
    await enter("Notes");
    const late = when === "the first press" ? slow(FACE_FILTER) : null;
    if (late === null) await FACE_FILTER.load();
    const was = light();
    act(() => magnifier().focus());
    fireEvent.click(magnifier());
    expect(field()).toHaveFocus();
    fireEvent.keyDown(field() as HTMLElement, { key: "l" });
    fireEvent.change(field() as HTMLElement, { target: { value: "l" } });
    await itsTurn();
    expect(light()).toBe(was);
    expect(chips() === null).toBe(late !== null);
    await late?.come();
    expect(chips()).toBeInTheDocument();
    expect(field()).toHaveValue("l");
    expect(field()).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(field()).toBeNull();
    await waitFor(() => expect(magnifier()).toHaveFocus());
  });

  it("filters by words when the chips do not come, and says so", async () => {
    rig();
    await opened();
    await enter("Notes");
    const late = slow(FACE_FILTER);
    fireEvent.click(magnifier());
    await late.fail();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the filters.");
    expect(field()).toHaveFocus();
    pressEscape();
    expect(field()).toBeNull();
    expect(magnifier()).toHaveAttribute("aria-expanded", "false");
  });
});

describe("the dialog that comes late", () => {
  const dialog = () => screen.queryByTestId("journey-action-dialog");
  const body = () => document.querySelector(".journey-body");

  it("has the focus in its field, and gives it back when it closes", async () => {
    rig();
    await opened();
    await enter("Notes");
    const late = slow(ACTION_DIALOG);
    option(/^New folder in Notes/);
    await settle();
    // Nothing covers the map yet, so nothing is kept from being pressed.
    expect(dialog()).toBeNull();
    expect(body()).not.toHaveAttribute("inert");
    await late.come();
    expect(dialog()).toBeInTheDocument();
    expect(body()).toHaveAttribute("inert");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "Folder name" })).toHaveFocus());
    pressEscape();
    expect(dialog()).toBeNull();
    expect(body()).not.toHaveAttribute("inert");
    await waitFor(() => expect(river()).toContainElement(document.activeElement as HTMLElement));
  });

  it("gives the focus back to the control that asked for it", async () => {
    rig();
    await opened();
    await enter("Notes");
    fireEvent.keyDown(river().querySelector("[data-stone-button]") as Element, { key: "i" });
    const rename = await screen.findByRole("button", { name: "Rename" });
    const late = slow(ACTION_DIALOG);
    rename.focus();
    fireEvent.click(rename);
    await late.come();
    await waitFor(() => expect(screen.getByRole("textbox", { name: "New name" })).toHaveFocus());
    pressEscape();
    await waitFor(() => expect(rename).toHaveFocus());
  });

  it("shows on what was pressed that it was heard, until it is there or taken back", async () => {
    rig();
    await opened();
    await enter("Notes");
    const late = slow(ACTION_DIALOG);
    const going = () => [...document.querySelectorAll("[data-going]")];
    const press = screen.getByRole("button", { name: "New file in Notes" });
    fireEvent.pointerDown(press);
    fireEvent.click(press);
    expect(going()).toEqual([press]);
    pressEscape();
    expect(going()).toEqual([]);

    // Pressed in a menu, which goes with the press: the name of the stone they are on says it.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    const entry = within(screen.getByRole("menu")).getByText(/^New folder in Notes/);
    fireEvent.pointerDown(entry);
    fireEvent.click(entry.closest("button") as Element);
    expect(going()).toEqual([river().querySelector("h3")]);
    await late.come();
    expect(dialog()).not.toBeNull();
    expect(going()).toEqual([]);
  });

  it("does not come over what the person went on to", async () => {
    rig();
    await opened();
    await enter("Notes");
    const late = slow(ACTION_DIALOG);
    option(/^New folder in Notes/);
    pressEscape();
    option(/^New folder in Notes/);
    fireEvent.pointerDown(river());
    option(/^New folder in Notes/);
    act(() => screen.getByRole("searchbox", { name: /Search/ }).focus());
    await late.come();
    expect(dialog()).toBeNull();
  });

  it("says that it did not come", async () => {
    rig();
    await opened();
    await enter("Notes");
    const late = slow(ACTION_DIALOG);
    option(/^New folder in Notes/);
    await late.fail();
    expect(dialog()).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the dialog.");
  });
});

describe("the note on a relationship that comes late", () => {
  const note = () => screen.queryByRole("dialog");

  it("stands at the name with the focus in it, and Escape gives it back to the name", async () => {
    rig();
    await opened();
    const late = slow(RELATION_NOTE);
    name().focus();
    fireEvent.click(name());
    await settle();
    expect(note()).toBeNull();
    expect(name()).toHaveFocus();
    await late.come();
    expect(note()).toBeInTheDocument();
    expect(note()).toContainElement(document.activeElement as HTMLElement);
    pressEscape();
    expect(note()).toBeNull();
    expect(name()).toHaveFocus();
  });

  it("does not come once the name was pressed again, or the person is elsewhere", async () => {
    rig();
    await opened();
    const late = slow(RELATION_NOTE);
    const press = () => {
      act(() => name().focus());
      fireEvent.click(name());
    };
    press();
    press();
    await settle();
    press();
    act(() => river().querySelector<HTMLElement>("[data-stone-button]")?.focus());
    await settle();
    press();
    fireEvent.pointerDown(document.querySelector(".journey-stones") as Element);
    await settle();
    press();
    pressEscape();
    await late.come();
    expect(note()).toBeNull();
    expect(name()).toHaveFocus();
  });

  it("says that it did not come", async () => {
    rig();
    await opened();
    const late = slow(RELATION_NOTE);
    fireEvent.click(name());
    await late.fail();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the note");
  });
});

describe("a feature's stone that comes late", () => {
  it("leaves the person where they stand until it is here, then has the focus", async () => {
    rig();
    await opened();
    const late = slow(FEATURE_STONE);
    goTo("Messages");
    await settle();
    expect(crumbs()).toEqual(["All drives"]);
    expect(within(flags()).getByRole("button", { name: "Go to Messages" })).not.toHaveAttribute(
      "aria-current",
    );
    await late.come();
    expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
    expect(crumbs()).toEqual(["All drives", "Messages"]);
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });

  it("moves nobody who went on before it came", async () => {
    rig();
    await opened();
    const late = slow(FEATURE_STONE);
    goTo("Messages");
    await settle();
    await enter("Notes");
    await late.come();
    expect(crumbs()).toEqual(["All drives", "Notes"]);
  });

  it("says that it did not come, and they are where they were", async () => {
    rig();
    await opened();
    const late = slow(FEATURE_STONE);
    goTo("Messages");
    await settle();
    await late.fail();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open this feature.");
    expect(crumbs()).toEqual(["All drives"]);
    goTo("Messages");
    await settle();
    expect(screen.queryByRole("alert")).toBeNull();
    await late.come();
    expect(await screen.findByRole("heading", { name: "Messages" })).toBeInTheDocument();
  });
});

describe("a menu that comes late", () => {
  const menu = () => screen.queryByRole("menu");
  const options = () => screen.getByRole("button", { name: "Options" });

  it("has the focus on its first entry, and gives it back on Escape", async () => {
    rig();
    await opened();
    const late = slow(RIVER_MENU);
    options().focus();
    fireEvent.click(options());
    await settle();
    expect(menu()).toBeNull();
    expect(options()).toHaveFocus();
    await late.come();
    expect(menu()?.querySelector("button")).toHaveFocus();
    pressEscape();
    expect(menu()).toBeNull();
    expect(options()).toHaveFocus();
  });

  it("does not come once it was taken back, and says when it could not", async () => {
    rig();
    await opened();
    const late = slow(RIVER_MENU);
    fireEvent.contextMenu(river().querySelector("[data-row]") as Element, { clientX: 5 });
    pressEscape();
    await late.come();
    expect(menu()).toBeNull();
    vi.restoreAllMocks();
    const lost = slow(RIVER_MENU);
    fireEvent.click(options());
    await lost.fail();
    expect(menu()).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the menu.");
    fireEvent.click(options());
    await lost.come();
    expect(menu()).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("the stone of an answer that comes late", () => {
  const bar = () => screen.getByRole("searchbox", { name: /Search/ }) as HTMLInputElement;
  const waits = () => document.querySelector(".journey-search-waiting");
  const ask = (text: string) => {
    fireEvent.click(bar());
    act(() => bar().focus());
    fireEvent.change(bar(), { target: { value: text } });
    fireEvent.keyDown(bar(), { key: "Enter" });
  };
  const first = () => answer()?.querySelector<HTMLElement>('[data-index="0"] [data-row-of]');

  it("leaves the map as it was and the bar searching, then is there with its first result", async () => {
    rig();
    await opened();
    const late = slow(SEARCH_ANSWER);
    ask("harbor");
    await settle(300);
    // The drives have answered: nothing says so before it can be shown.
    expect(late.loads).toHaveBeenCalledOnce();
    expect(waits()).toBeInTheDocument();
    expect(answer()).toBeNull();
    expect(screen.getByRole("list", { name: "All drives entries" })).toBeInTheDocument();
    expect(bar()).toHaveFocus();
    await late.come();
    expect(waits()).toBeNull();
    expect(answer()).toBeInTheDocument();
    // The cursor is where they write; down from there is the first result.
    expect(bar()).toHaveFocus();
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    await waitFor(() => expect(first()).toHaveFocus());
  });

  it("leaves the focus on the flag that asked", async () => {
    rig();
    const pins = [{ kind: "search" as const, id: "harbor" }, null, null, null, null];
    await opened({ doc: { ...docFixture(0), pins } });
    const late = slow(SEARCH_ANSWER);
    const kept = within(flags()).getByRole("button", { name: /^Go to harbor/ });
    act(() => kept.focus());
    fireEvent.click(kept);
    await settle(300);
    expect(answer()).toBeNull();
    await late.come();
    expect(answer()).toBeInTheDocument();
    expect(kept).toHaveFocus();
  });

  it("does not come to who ended the search before", async () => {
    rig();
    await opened();
    const late = slow(SEARCH_ANSWER);
    ask("harbor");
    await settle(300);
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    await late.come();
    expect(answer()).toBeNull();
    expect(bar().value).toBe("");
  });

  it("says that it did not come, keeps the words, and comes when they are asked again", async () => {
    rig();
    await opened();
    const late = slow(SEARCH_ANSWER);
    ask("harbor");
    await settle(300);
    await late.fail();
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("keeper could not open the answer.");
    expect(waits()).toBeNull();
    expect(bar().value).toBe("harbor");
    expect(late.loads).toHaveBeenCalledOnce();
    // The map is as it was, and may be walked.
    expect(river()).toBeInTheDocument();
    fireEvent.keyDown(bar(), { key: "Enter" });
    await settle(300);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(late.loads).toHaveBeenCalledTimes(2);
    await late.come();
    expect(answer()).toBeInTheDocument();
  });
});
