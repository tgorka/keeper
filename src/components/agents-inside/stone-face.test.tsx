/**
 * The conversation on the map's stone (D-122): keeper's bar, its keys, the list of what the conversation
 * leads to, too little room, and a step back that brings the one that stood there. The map itself is
 * `graph-journey/places/drawn-on-the-map.test.tsx`; the client is the fixture's.
 */
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  DrawnFaceProps,
  PlaceLink,
  PlaceTarget,
  ThreadAt,
} from "@/components/graph-journey/places/contract";
import { PlaceGlyph } from "@/components/graph-journey/places/icons";
import { useCompanionInsideHere } from "@/hooks/use-companion-inside";
import { keptPlaces } from "@/lib/places/kept";
import { resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import {
  COMPANION_VIEW,
  companionInsideStore,
  openCompanion,
  resetCompanionInsideForTest,
  riverMeasured,
} from "@/lib/stores/companion-inside";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { companionStatus } from "../../../dev/companion-fixture";
import { type InsideFake, insideFake } from "../../../dev/companion-inside-fixture";
import { StoneFace } from "./stone-face";

const LINKS: PlaceLink[] = [
  {
    id: "saved",
    verb: "Saved in",
    title: "Restore map position",
    icon: "file",
    target: { to: "node", link: "keeper://d/harbor/node/n-1" },
  },
  {
    id: "session",
    verb: "Works in",
    title: "Field guide",
    detail: "2026-12-01-field-guide",
    icon: "folder",
    target: { to: "node", link: "keeper://d/harbor/node/n-2" },
  },
];

let inside: InsideFake;
let size = { width: 685, height: 503 };
let resized = () => {};
const kept: (ThreadAt | null)[] = [];
const onTarget = vi.fn<(target: PlaceTarget) => void>();

function Stone(props: Partial<DrawnFaceProps>) {
  useCompanionInsideHere();
  return (
    <>
      <nav aria-label="Views" data-river-menu="">
        <button type="button" aria-current="page">
          Atlas
        </button>
      </nav>
      <div data-testid="stone">
        <StoneFace
          title="Restore map position"
          links={LINKS}
          Glyph={PlaceGlyph}
          onTarget={onTarget}
          kept={null}
          onKept={(at) => kept.push(at)}
          {...props}
        />
      </div>
      <button type="button">A stone of the map</button>
    </>
  );
}

const calls = (command: string) => inside.calls.filter((call) => call.command === command);
const shown = () => inside.place()?.shown;
const bar = () => document.querySelector<HTMLElement>("[data-slot='stone-bar']") as HTMLElement;
const title = () => screen.getByRole("heading", { name: "Restore map position" });
const button = (name: string | RegExp) => within(bar()).getByRole("button", { name });
const press = (key: string, more: KeyboardEventInit = {}) => {
  const init = { key, code: key, ...more };
  fireEvent.keyDown(document.activeElement ?? document.body, init);
  fireEvent.keyUp(document.activeElement ?? document.body, init);
};

/** The stone, as it comes to stand for a press on conversation `t-a`. */
async function stand(props: Partial<DrawnFaceProps> = {}) {
  const root = document.createElement("div");
  root.id = "root";
  document.body.append(root);
  const view = render(<Stone {...props} />, { container: root });
  await act(async () => {});
  return view;
}
async function ready(props: Partial<DrawnFaceProps> = {}) {
  await inside.handlers.companion_inside_open({ threadId: "t-a" });
  const view = await stand(props);
  await waitFor(() => expect(shown()).toBe(true));
  return view;
}

beforeEach(() => {
  size = { width: 685, height: 503 };
  kept.length = 0;
  onTarget.mockReset();
  resetRequestedPlaceForTest();
  resetCompanionForTest(true);
  companionStore.setState({ status: companionStatus(null) });
  resetCompanionInsideForTest();
  // biome-ignore lint/suspicious/noDocumentCookie: the jar is a test's own.
  document.cookie = "keeper_companion_view=; path=/; max-age=0";
  capabilitiesStore.setState({
    hydrated: true,
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside: true },
  });
  primaryViewStore.setState({ view: RIVER_VIEW });
  riverMeasured({ width: 1368, height: 910 });
  inside = insideFake((event, payload) => void emit(event, payload));
  mockIPC(
    (command, payload) =>
      command in inside.handlers
        ? inside.handlers[command]((payload ?? {}) as Record<string, unknown>)
        : null,
    { shouldMockEvents: true },
  );
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(run: () => void) {
        resized = run;
      }
      observe() {}
      disconnect() {}
    },
  );
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    return this.matches("[data-slot='companion-inside']")
      ? new DOMRect(286, 254, size.width, size.height)
      : new DOMRect(0, 0, 0, 0);
  });
});
afterEach(() => {
  cleanup();
  document.body.innerHTML = "";
  clearMocks();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("the bar over the client", () => {
  it("names the conversation, counts its links and offers the ways off the stone", async () => {
    await ready();
    expect(title()).toHaveAttribute("data-focus-home");
    expect(title()).toHaveAccessibleDescription("Esc: map · F6: back");
    expect(within(bar()).getAllByRole("button")).toHaveLength(4);
    fireEvent.click(button("Put away"));
    expect(onTarget).toHaveBeenCalledWith({ to: "under" });
    const { violations } = await axe.run(bar(), { rules: { region: { enabled: false } } });
    expect(violations).toEqual([]);
  });

  it("has what gives way before every button: none moves when the bar gets the keyboard", async () => {
    await ready();
    const parts = [...bar().children].map((one) =>
      one.matches("button") ? "button" : one.className,
    );
    expect(parts).toEqual(["stone-title", "stone-hint", "button", "button", "button", "button"]);
  });

  it("has no count where nothing is known, never a zero", async () => {
    await ready({ links: [] });
    expect(within(bar()).queryByRole("button", { name: /link/ })).toBeNull();
  });

  it("gives the conversation the whole window, and loads nothing", async () => {
    await ready();
    fireEvent.click(button(/^Full screen/));
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
    expect(companionInsideStore.getState()).toMatchObject({ fromStone: true, enters: false });
    expect(inside.loads()).toBe(1);
  });

  it("goes with the client when the stone does: hidden at once", async () => {
    const { unmount } = await ready();
    unmount();
    await waitFor(() => expect(shown()).toBe(false));
    expect(companionInsideStore.getState().onStone).toBe(false);
  });
});

it.each([
  ["Companion", [{ kind: "place" as const, id: "companion" }]],
  ["Shift+F11", [null, { kind: "place" as const, id: "inbox" }]],
])("names %s as what brings it back, by the flags that stand", async (way, pins) => {
  vi.spyOn(keptPlaces.doc, "get").mockReturnValue({ pins, searches: [], seen: {} });
  await stand();
  expect(button("Put away").title).toBe(`Put away: the map under it. ${way} brings it back.`);
});

describe("the keyboard", () => {
  it("lands on the bar from the client, with either key, and Escape is the map's there", async () => {
    await ready();
    for (const back of [false, true]) {
      (document.activeElement as HTMLElement).blur();
      inside.leave({ back });
      await waitFor(() => expect(title()).toHaveFocus());
    }
    const heard = vi.fn();
    document.getElementById("root")?.addEventListener("keydown", heard);
    press("Escape");
    expect(heard.mock.calls[0][0].defaultPrevented).toBe(false);
  });

  it("goes round with F6: menu, bar, client; and back with Shift", async () => {
    await ready();
    const atlas = screen.getByRole("button", { name: "Atlas" });
    atlas.focus();
    press("F6");
    expect(title()).toHaveFocus();
    press("F6");
    await waitFor(() => expect(inside.focused()).toBe(true));
    title().focus();
    press("F6", { shiftKey: true });
    expect(atlas).toHaveFocus();
    // From a stone of the map the bar is next, and the menu the other way.
    const elsewhere = screen.getByRole("button", { name: "A stone of the map" });
    elsewhere.focus();
    press("F6");
    expect(title()).toHaveFocus();
    elsewhere.focus();
    press("F6", { shiftKey: true });
    expect(atlas).toHaveFocus();
  });

  it("goes into the client for a press that named a conversation", async () => {
    const view = await stand();
    await act(() => openCompanion({ threadId: "t-a" }));
    await waitFor(() => expect(inside.focused()).toBe(true));
    view.unmount();
  });

  it("stays in keeper for a step back", async () => {
    await ready({ kept: { environmentId: "env-fixture", threadId: "t-b" } });
    await waitFor(() => expect(inside.vm().threadId).toBe("t-b"));
    await act(() => new Promise((done) => setTimeout(done, 40)));
    expect(inside.focused()).toBe(false);
  });

  it("is not taken behind the unfolded search by F6", async () => {
    await ready();
    document.getElementById("root")?.setAttribute("data-sunk", "");
    const field = document.body.appendChild(document.createElement("input"));
    field.focus();
    press("F6");
    expect(field).toHaveFocus();
  });
});

describe("what the conversation leads to", () => {
  it("takes the client's place as a list, by keys alone, and gives it back", async () => {
    await ready();
    fireEvent.click(button("2 links"));
    await waitFor(() => expect(shown()).toBe(false));
    const lines = () => [...document.querySelectorAll<HTMLElement>(".stone-link")];
    expect(lines()[0]).toHaveFocus();
    expect(lines()[0]).toHaveTextContent("Back to conversation");
    press("ArrowDown");
    press("ArrowDown");
    expect(lines()[2]).toHaveFocus();
    expect(lines()[2]).toHaveAccessibleName(/Works in Field guide 2026-12-01-field-guide/);
    press("Home");
    press("ArrowUp");
    expect(lines()[0]).toHaveFocus();
    press("End");
    fireEvent.click(document.activeElement as HTMLElement);
    expect(onTarget).toHaveBeenCalledWith(LINKS[1].target);
    press("Escape");
    expect(button("2 links")).toHaveFocus();
    expect(button("2 links")).toHaveAttribute("aria-expanded", "false");
    await waitFor(() => expect(shown()).toBe(true));
  });

  it("goes when nothing is left in it", async () => {
    const { rerender } = await ready();
    fireEvent.click(button("2 links"));
    rerender(<Stone links={[]} />);
    expect(document.querySelector(".stone-links")).toBeNull();
    await waitFor(() => expect(shown()).toBe(true));
  });
});

describe("the conversation that stood there", () => {
  const opens = () => calls("open").map(({ input }) => input);

  it("is asked for once by a step back, and no draft with it", async () => {
    companionInsideStore.setState({ last: { threadId: "t-b", prompt: "Unsent" } });
    await ready({ kept: { environmentId: "env-fixture", threadId: "t-b" } });
    await waitFor(() => expect(opens()).toHaveLength(2));
    expect(opens()[1]).toEqual({ threadId: "t-b", environmentId: "env-fixture" });
    await waitFor(() => expect(kept.map((at) => at?.threadId)).toEqual(["t-b"]));
    expect(inside.focused()).toBe(false);
    expect(inside.loads()).toBe(1);
  });

  it("is not asked for when it stands, nor when a press brought another one", async () => {
    await ready({ kept: { environmentId: null, threadId: "t-a" } });
    expect(opens()).toHaveLength(1);
    cleanup();
    document.body.innerHTML = "";
    companionInsideStore.setState({ onStone: false, main: true });
    await openCompanion({ threadId: "t-c" });
    await stand({ kept: { environmentId: "env-fixture", threadId: "t-a" } });
    await waitFor(() => expect(shown()).toBe(true));
    expect(opens().map((input) => (input as ThreadAt).threadId)).toEqual(["t-a", "t-c"]);
  });

  it("is kept as T3 Code goes from one to another by itself", async () => {
    await ready();
    act(() => inside.say({ threadId: "t-d" }));
    await waitFor(() => expect(kept.map((at) => at?.threadId)).toEqual(["t-a", "t-d"]));
  });

  it("is a new one the person has just begun: coming back to it asks for no other", async () => {
    const { unmount } = await ready();
    act(() => inside.say({ threadId: null, environmentId: null }));
    await waitFor(() => expect(kept[kept.length - 1]).toBeNull());
    // An answer stood over the stone, and went.
    unmount();
    document.body.innerHTML = "";
    await stand({ kept: kept[kept.length - 1] });
    await waitFor(() => expect(shown()).toBe(true));
    expect(opens()).toHaveLength(1);
    expect(inside.vm().threadId).toBeNull();
  });

  it("is not taken out of its own window by a step back", async () => {
    await inside.handlers.companion_inside_open({ threadId: "t-w" });
    inside.say({ place: "window" });
    await stand({ kept: { environmentId: "env-fixture", threadId: "t-a" } });
    await act(() => new Promise((done) => setTimeout(done, 40)));
    expect(opens()).toHaveLength(1);
    expect(inside.vm().place).toBe("window");
  });
});

describe("when there is no client to show", () => {
  it("says that there is no room, never shows it as a phone's, and offers the whole window", async () => {
    await ready();
    size = { width: 600, height: 503 };
    act(() => resized());
    await screen.findByRole("heading", { name: "There is no room for the conversation here" });
    expect(shown()).toBe(false);
    expect(inside.place()).toMatchObject({ width: 600 });
    const says = screen.getByRole("status");
    fireEvent.click(within(says).getByRole("button", { name: "Full screen" }));
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
    // It was for want of room: no choice of the whole window for the next one.
    expect(companionInsideStore.getState()).toMatchObject({ full: false, fromStone: true });
  });

  it("gives the room back when it is there again", async () => {
    await ready();
    size = { width: 600, height: 503 };
    act(() => resized());
    await screen.findByRole("heading", { name: "There is no room for the conversation here" });
    size = { width: 685, height: 503 };
    act(() => resized());
    await waitFor(() => expect(shown()).toBe(true));
  });

  it("brings back on the stone a client that ended", async () => {
    await ready();
    act(() => inside.say({ state: "failed" }));
    fireEvent.click(await screen.findByRole("button", { name: "Bring it back" }));
    await waitFor(() => expect(shown()).toBe(true));
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });

  it("asks for none by itself: the stone stands for one that is there", async () => {
    await stand();
    await act(() => new Promise((done) => setTimeout(done, 40)));
    expect(calls("open")).toEqual([]);
  });
});
