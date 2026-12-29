/**
 * `Agent surfaces` on the map (D-125, *On the River*), with the real feed, opener, stone and bar over a store
 * without Rust: what an agent opens moves nobody, and one surface stands in one place.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode, useMemo, useRef, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";

const told = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: Object.assign(told, { error: told, dismiss: vi.fn() }) }));
const shell = vi.hoisted(() => ({
  drive: null as null | import("@/lib/stores/a2ui/memory-drive").MemoryDrive["shell"],
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => shell.drive?.filesReadonlyRoots() ?? [],
  filesReadonlyGet: async (domain: string, id: string) => shell.drive?.filesReadonlyGet(domain, id),
  filesReadonlyText: async (domain: string, id: string) =>
    shell.drive?.filesReadonlyText(domain, id),
}));
const asked = vi.hoisted(() => vi.fn());
const usable = vi.hoisted(() => ({ now: true }));
vi.mock("@/lib/contributions/journey-companion-desktop", () => ({
  desktopConversation: { canChat: () => usable.now, ask: asked },
}));

import { UNSENT_SENTENCE } from "@/components/a2ui/saved/panel-bar";
import { COMING_SENTENCE, GONE_SENTENCE, sayBeside } from "@/components/a2ui/saved/say";
import { forgetFollowUpsForTest } from "@/components/a2ui/saved/use-panel-states";
import { LIST_LEAD, NONE_OPEN } from "@/components/a2ui/stone-body";
import { resetAskAboutForTest } from "@/components/graph-journey/ask-about";
import type { ThreadAt } from "@/components/graph-journey/places/contract";
import { type KeptPlace, PlaceStone } from "@/components/graph-journey/places/place-stone";
import { PanelStrip } from "@/components/layout/panel-strip";
import { writeCookie } from "@/components/ui/cookie-writer";
import { resetCoreClientForTest } from "@/lib/core";
import { principalNow } from "@/lib/keeperbook/session/principal";
import { createMemoryDrive } from "@/lib/stores/a2ui/memory-drive";
import { createMemoryGraph, setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { forgetQueuedNodesForTest } from "@/lib/stores/a2ui/panel-nodes";
import { forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import { forgetSavesForTest } from "@/lib/stores/a2ui/saves-on-their-way";
import { forgetSaidForTest } from "@/lib/stores/a2ui/state-said";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import {
  a2uiStoneStore,
  broughtBack,
  isComing,
  openSurface,
  resetA2uiStoneForTest,
  showOnStone,
  tellSubject,
} from "@/lib/stores/a2ui-stone";
import { panelsStore } from "@/lib/stores/panels";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { askEveryWriter } from "@/lib/work-at-close";
import registry from "../../../catalogue/shell-registry.json";
import { HARBOR } from "../../../dev/a2ui-saved-fixture";
import { AgentSurfacesPlace } from "./agent-surfaces";
import { LateSurfacesPlace } from "./feeds";
import { publishedStore, showPlaces } from "./published";
import {
  requestedPlaceStore,
  resetRequestedPlaceForTest,
  useRequestedPlace,
} from "./requested-place";

const SECRET = "Egrets at the north hide";
const field = (label = "Field note") => ({
  id: "note",
  component: "TextField",
  label,
  value: { "@path": "/draft/note" },
});
const drawing = (label?: string) => [
  { id: "root", component: "Column", children: ["note", "send"] },
  field(label),
  {
    id: "send",
    component: "Button",
    label: "Send it",
    action: { event: { name: "send", context: { note: { "@path": "/draft/note" } } } },
  },
];

let store: ReturnType<typeof createMemoryA2uiTransport>;
const draws = (id: string, title: string | undefined = id, slot?: string) =>
  act(async () => {
    store.agent.upsert(id, { title, components: drawing(), slot });
  });
const takes = (id: string) => act(async () => store.agent.remove(id));

const place = () => publishedStore.getState().places.find(({ id }) => id === "agent-surfaces");
const kept = { now: null as KeptPlace | null };

function Stone({ back }: { back?: ThreadAt }) {
  const shown = useStore(publishedStore, ({ places }) =>
    places.find(({ id }) => id === "agent-surfaces"),
  );
  const at = useRef(back);
  if (shown === undefined) return <p>The map</p>;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: it stands for the map, which hears every key
    <div onKeyDown={(event) => mapKeys(event.key)}>
      <ul>
        <PlaceStone
          place={shown}
          bounds={{ left: 400, top: 160, width: 880, height: 620 }}
          cutout="outcrop-water"
          onlyFresh={false}
          onOnlyFresh={() => {}}
          pin={<button type="button">Pin</button>}
          returnedTo={null}
          onRow={() => {}}
          onTarget={() => {}}
          driveOf={() => undefined}
          kept={at.current === undefined ? null : { row: null, top: 0, at: at.current }}
          onKept={(now) => {
            kept.now = now;
          }}
        />
      </ul>
    </div>
  );
}
const mapKeys = vi.fn();

/** The feed beside a map on which nobody stands at the place; `stand` has them come there. */
function onTheMap(extra?: React.ReactNode) {
  const view = render(
    <StrictMode>
      <AgentSurfacesPlace />
      {extra}
    </StrictMode>,
  );
  return {
    ...view,
    stand: async (back?: ThreadAt) => {
      await act(async () => {
        view.rerender(
          <StrictMode>
            <AgentSurfacesPlace />
            {extra}
            <Stone back={back} />
          </StrictMode>,
        );
        await import("@/components/a2ui/stone-body");
      });
      await waitFor(() => expect(document.querySelector("[data-agent-surfaces]")).not.toBeNull());
    },
    leave: () =>
      act(async () => {
        view.rerender(
          <StrictMode>
            <AgentSurfacesPlace />
            {extra}
          </StrictMode>,
        );
      }),
  };
}
const row = (name: RegExp) => screen.getByRole("button", { name });
const press = (name: RegExp) =>
  act(async () => {
    row(name).focus();
    fireEvent.click(row(name));
  });
/** What came in the place of something that went may be pressed again. */
const ripe = () => act(async () => new Promise((resolve) => setTimeout(resolve, 520)));
const noteField = () => screen.findByLabelText<HTMLInputElement>("Field note");
const view = (id: string) => act(async () => primaryViewStore.setState({ view: id as never }));
/** The words a notice was given last, and its button. */
const notice = () => {
  const [head, more] = told.mock.calls[told.mock.calls.length - 1] ?? [];
  return { head, ...(more as { description?: string; action?: React.ReactElement }) };
};

beforeEach(async () => {
  vi.stubGlobal("CSS", { ...globalThis.CSS, escape: (text: string) => text });
  shellRegistryStore.setState({ registry: registry as never, failed: false });
  primaryViewStore.setState({ view: RIVER_VIEW });
  usable.now = true;
  store = createMemoryA2uiTransport();
  resetA2uiAppForTest(store.transport);
  resetA2uiStoneForTest();
  resetRequestedPlaceForTest();
  panelsStore.setState(panelsStore.getInitialState(), true);
  kept.now = null;
  shell.drive = null;
});
afterEach(() => {
  cleanup();
  resetA2uiAppForTest();
  resetA2uiStoneForTest();
  resetCoreClientForTest();
  forgetFoldersForTest();
  resetAskAboutForTest();
  publishedStore.setState({ places: [] });
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the place", () => {
  it("is there while a surface is open, with their number, and goes with the last", async () => {
    startA2uiSurfaces();
    onTheMap();
    expect(place()).toBeUndefined();
    await draws("birds", SECRET);
    await draws("tides");
    expect(place()?.reading.text).toBe("2 new");
    await takes("birds");
    expect(place()?.reading.text).toBe("1 new");
    await takes("tides");
    expect(place()).toBeUndefined();
  });

  it("does not count what stands in a slot of the map", async () => {
    startA2uiSurfaces();
    onTheMap();
    await draws("found", "Found", JOURNEY_FINDER_AGENT_SLOT);
    expect(place()).toBeUndefined();
  });

  it("calls new what came since the person stood there, and nothing that was there before", async () => {
    store.agent.upsert("older", { components: drawing() });
    startA2uiSurfaces();
    const map = onTheMap();
    await waitFor(() => expect(place()?.reading).toMatchObject({ tone: "quiet", text: "1 open" }));
    await draws("birds");
    expect(place()?.reading).toMatchObject({ tone: "fresh", text: "1 new" });
    await map.stand();
    expect(place()?.reading.text).toBe("2 open");
    await draws("tides");
    expect(place()?.reading.text).toBe("3 open");
    await map.leave();
    expect(place()?.reading).toMatchObject({ tone: "quiet", text: "3 open" });
  });

  it("says no title, has no pin, no row and no line for the kept history", async () => {
    startA2uiSurfaces();
    onTheMap();
    await draws("birds", SECRET);
    const vm = place();
    expect(JSON.stringify(vm)).not.toContain(SECRET);
    // What the map asks before it pins or writes a visit down (`river-view.tsx`, `ways-back.tsx`).
    expect(vm?.face.draw).toBeTypeOf("function");
    expect(vm?.face.rows).toEqual([]);
  });

  it("comes with the feeds of the map, and says nothing while it loads", async () => {
    startA2uiSurfaces();
    const said = vi.fn();
    const off = publishedStore.subscribe(({ places }) => said(places.map(({ id }) => id)));
    render(<LateSurfacesPlace />);
    act(() => showPlaces([]));
    await act(async () => void (await import("./agent-surfaces")));
    expect(said.mock.calls.flat(2)).not.toContain("agent-surfaces");
    await draws("birds");
    await waitFor(() => expect(place()).toBeDefined());
    off();
  });
});

describe("an agent moves nobody", () => {
  it("leaves the caret of an open draft alone, and asks the map for nothing", async () => {
    startA2uiSurfaces();
    onTheMap(<textarea aria-label="Draft" defaultValue="half a word" />);
    const draft = screen.getByLabelText<HTMLTextAreaElement>("Draft");
    draft.focus();
    draft.setSelectionRange(4, 6);
    const moved = vi.fn();
    document.addEventListener("focusin", moved);
    await draws("birds");
    await draws("tides");
    await act(async () => store.agent.upsert("birds", { components: drawing("Another") }));
    await takes("tides");
    document.removeEventListener("focusin", moved);
    expect(draft).toHaveFocus();
    expect([draft.selectionStart, draft.selectionEnd]).toEqual([4, 6]);
    expect(moved).not.toHaveBeenCalled();
    expect(requestedPlaceStore.getState()).toMatchObject({ placeId: null, seq: 0 });
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(a2uiStoneStore.getState().open).toBeNull();
    expect(told).not.toHaveBeenCalled();
  });

  it("opens nothing under a person who reads the list, though it is the only one", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    await press(/All surfaces/);
    await takes("birds");
    expect(screen.getByText(NONE_OPEN)).toBeInTheDocument();
    await draws("tides");
    expect(screen.getByText(LIST_LEAD)).toBeInTheDocument();
    expect(row(/^tides\s*New/)).toBeInTheDocument();
    expect(document.querySelector("[data-a2ui-drawing]")).toBeNull();
  });

  it("leaves the surface they write in where it is when another comes", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    const note = await noteField();
    note.focus();
    fireEvent.change(note, { target: { value: "four" } });
    await draws("tides");
    await draws("found", "Found", JOURNEY_FINDER_AGENT_SLOT);
    expect(await noteField()).toBe(note);
    expect(note).toHaveFocus();
    // The one sign of it here, and the same at the place, until the list was seen.
    expect(row(/All surfaces/)).toHaveTextContent(/^All surfaces\s*1 new$/);
    expect(place()?.reading.text).toBe("1 new");
    expect(screen.getByRole("heading", { name: "birds" })).toBeInTheDocument();
  });
});

describe("on the stone", () => {
  it("lists what is open, the newest first: its title, who drew it and how old it is", async () => {
    store.agent.upsert("older", { components: drawing() });
    startA2uiSurfaces();
    const map = onTheMap();
    await act(async () => {});
    await act(async () => {
      store.agent.upsert("birds", {
        title: `${SECRET}\u202e\n`,
        components: drawing(),
        origin: { told_by: "agent", agent: "Sedge" },
      });
    });
    await map.stand();
    const rows = within(screen.getByRole("list", { name: "Agent surfaces" })).getAllByRole(
      "button",
    );
    expect(rows.map((one) => one.textContent)).toEqual([
      `${SECRET}NewThe agent says it is “Sedge” · Opened just now`,
      "olderNot known who drew it · Opened earlier",
    ]);
  });

  it("opens one at the press, and leads back to its row", async () => {
    startA2uiSurfaces();
    await draws("birds");
    await draws("tides");
    const map = onTheMap();
    await map.stand();
    expect(document.querySelector("[data-a2ui-drawing]")).toBeNull();
    await press(/^birds/);
    expect(await noteField()).toBeInTheDocument();
    expect(row(/All surfaces/)).toHaveFocus();
    expect(screen.getAllByRole("button", { name: "Save state" })).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Dismiss surface" })).toHaveLength(1);
    await press(/All surfaces/);
    expect(row(/^birds/)).toHaveFocus();
  });

  it("opens the only one at once, and a step back brings the one that stood there", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    expect(await noteField()).toBeInTheDocument();
    expect(kept.now?.at).toEqual({ environmentId: null, threadId: "birds" });
    await draws("tides");
    await map.leave();
    expect(a2uiStoneStore.getState().open).toBeNull();
    // A step back brings `birds`, and what else is new stays so.
    await map.stand({ environmentId: null, threadId: "birds" });
    expect(place()?.reading.text).toBe("1 new");
    await map.leave();
    await map.stand();
    expect(screen.getByText(LIST_LEAD)).toBeInTheDocument();
    await map.leave();
    await map.stand({ environmentId: null, threadId: "birds" });
    expect(screen.getByRole("heading", { name: "birds" })).toBeInTheDocument();
  });

  it("keeps the map's keys from the panel, and Escape undoes one step at a time", async () => {
    startA2uiSurfaces();
    await draws("birds");
    await draws("tides");
    const map = onTheMap();
    await map.stand();
    await press(/^birds/);
    const note = await noteField();
    note.focus();
    fireEvent.keyDown(note, { key: "p" });
    fireEvent.keyDown(note, { key: "ArrowLeft" });
    fireEvent.keyDown(note, { key: "Escape", isComposing: true });
    expect(note).toHaveFocus();
    mapKeys.mockClear();
    fireEvent.keyDown(note, { key: "Escape" });
    expect(screen.getByRole("heading", { name: "birds" })).toHaveFocus();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(row(/^birds/)).toHaveFocus();
    fireEvent.keyDown(row(/^birds/), { key: "p" });
    expect(mapKeys).not.toHaveBeenCalled();
    // Out of the list it is the map's: that leads off the stone.
    fireEvent.keyDown(row(/^birds/), { key: "Escape" });
    fireEvent.keyDown(row(/^birds/), { key: "1", altKey: true });
    expect(mapKeys.mock.calls.flat()).toEqual(["Escape", "1"]);
  });

  it("moves no row while it stands: what comes is the last, until the list is opened anew", async () => {
    startA2uiSurfaces();
    await draws("one");
    await draws("two");
    const map = onTheMap();
    await map.stand();
    const listed = () =>
      [...document.querySelectorAll<HTMLElement>("[data-surface-row]")].map(
        (one) => one.dataset.surfaceRow,
      );
    const before = listed();
    await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
    await draws("three");
    await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
    await draws("four");
    expect(listed()).toEqual([...before, "three", "four"]);
    await press(/^four/);
    await press(/All surfaces/);
    expect(listed().slice(0, 2)).toEqual(["four", "three"]);
  });

  it("walks the rows by the arrows", async () => {
    startA2uiSurfaces();
    for (const id of ["one", "two", "three"]) await draws(id);
    const map = onTheMap();
    await map.stand();
    const at = () => document.activeElement?.getAttribute("data-surface-row");
    const all = screen.getAllByRole("button").map((one) => one.dataset.surfaceRow);
    row(/^one/).focus();
    fireEvent.keyDown(row(/^one/), { key: "Home" });
    expect(at()).toBe(all[0]);
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(at()).toBe(all[1]);
    fireEvent.keyDown(document.activeElement as Element, { key: "End" });
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(at()).toBe(all[2]);
  });
});

describe("a surface that goes", () => {
  const three = async () => {
    startA2uiSurfaces();
    for (const id of ["one", "two", "three"]) await draws(id);
    const map = onTheMap();
    await map.stand();
    const ids = screen.getAllByRole("button").map((one) => one.dataset.surfaceRow ?? "");
    return { map, ids };
  };

  it("leaves the list with the focus on the next row, and its agent is named with the way back", async () => {
    const { ids } = await three();
    await press(new RegExp(`^${ids[1]}`));
    (await noteField()).focus();
    await takes(ids[1] ?? "");
    expect(document.activeElement).toHaveAttribute("data-surface-row", ids[2]);
    await waitFor(() => expect(told).toHaveBeenCalled());
    expect(notice().head).toBe("Its agent took this panel away.");
    expect(notice().description).toBe("Kept on this device for up to 30 days.");
    const { container } = render(notice().action ?? null);
    await act(async () => fireEvent.click(within(container).getByText("Undo")));
    await waitFor(() => expect(document.querySelector("[data-a2ui-drawing]")).not.toBeNull());
    expect(place()?.reading.text).toBe("3 open");
  });

  it("gives the focus to the next one that is still there, though two go at once", async () => {
    const { ids } = await three();
    await press(new RegExp(`^${ids[0]}`));
    (await noteField()).focus();
    await act(async () => {
      store.agent.remove(ids[0] ?? "");
      store.agent.remove(ids[1] ?? "");
    });
    expect(document.activeElement).toHaveAttribute("data-surface-row", ids[2]);
  });

  it("gives it to the next row as well where a row that had it goes, else to the title", async () => {
    const { ids } = await three();
    const at = () => document.activeElement?.getAttribute("data-surface-row") ?? null;
    act(() => row(new RegExp(`^${ids[1]}`)).focus());
    await takes(ids[1] ?? "");
    expect(at()).toBe(ids[2]);
    await takes(ids[2] ?? "");
    expect(at()).toBe(ids[0]);
    await takes(ids[0] ?? "");
    expect(screen.getByRole("heading", { name: "Agent surfaces" })).toHaveFocus();
  });

  it("presses nothing for a person who writes on, until they have stopped", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { ids } = await three();
      await press(new RegExp(`^${ids[0]}`));
      (await noteField()).focus();
      await takes(ids[0] ?? "");
      const next = row(new RegExp(`^${ids[1]}`));
      expect(next).toHaveFocus();
      const types = (key: string) => {
        fireEvent.keyDown(next, { key });
        if (key === " ") fireEvent.click(next, { detail: 0 });
        fireEvent.keyUp(next, { key });
      };
      for (const key of "ets on the mud") {
        await act(async () => void (await vi.advanceTimersByTimeAsync(300)));
        types(key);
      }
      expect(document.querySelector("[data-a2ui-drawing]")).toBeNull();
      await act(async () => void (await vi.advanceTimersByTimeAsync(1_200)));
      act(() => types(" "));
      expect(screen.getByRole("heading", { name: ids[1] })).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  /** By the pointer, and without one as the keyboard, a voice or a screen reader does it. */
  const clicks = (one: HTMLElement, detail: 0 | 1) =>
    act(async () => void fireEvent.click(one, { detail }));
  const isOpen = () => document.querySelector("[data-a2ui-drawing]") !== null;
  const waits = (ms: number) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));

  it.each([
    ["the pointer", 1],
    ["no pointer", 0],
  ] as const)("hears each press by %s on a row that did not move, while an agent opens and closes another", async (_, detail) => {
    startA2uiSurfaces();
    await draws("birds");
    await draws("tides");
    const map = onTheMap();
    await map.stand();
    for (let round = 0; round < 4; round += 1) {
      await draws("third");
      await waits(150);
      await takes("third");
      await clicks(row(round % 2 === 0 ? /^birds/ : /^tides/), detail);
      expect(isOpen(), `round ${round}`).toBe(true);
      await press(/All surfaces/);
      await waits(150);
    }
  });

  it.each([
    ["the pointer", 1],
    ["no pointer", 0],
  ] as const)("takes no press by %s for a row that only came there: it was meant for the one that went", async (_, detail) => {
    const { ids } = await three();
    await takes(ids[1] ?? "");
    await clicks(row(new RegExp(`^${ids[2]}`)), detail);
    expect(isOpen()).toBe(false);
    // The one above it stood there all the while.
    await clicks(row(new RegExp(`^${ids[0]}`)), detail);
    expect(isOpen()).toBe(true);
    await press(/All surfaces/);
    await ripe();
    await clicks(row(new RegExp(`^${ids[2]}`)), detail);
    expect(isOpen()).toBe(true);
    // A whole panel stood under the hand: no row was there before.
    await takes(ids[2] ?? "");
    expect(isOpen()).toBe(false);
    await clicks(row(new RegExp(`^${ids[0]}`)), detail);
    expect(isOpen()).toBe(false);
    await ripe();
    await clicks(row(new RegExp(`^${ids[0]}`)), detail);
    expect(isOpen()).toBe(true);
  });

  it("holds a row for a moment that got the focus from one that went, though it did not move", async () => {
    const { ids } = await three();
    act(() => row(new RegExp(`^${ids[2]}`)).focus());
    await takes(ids[2] ?? "");
    expect(document.activeElement).toHaveAttribute("data-surface-row", ids[1]);
    await clicks(document.activeElement as HTMLElement, 0);
    expect(isOpen()).toBe(false);
    await clicks(row(new RegExp(`^${ids[0]}`)), 0);
    expect(isOpen()).toBe(true);
  });

  it("holds a new row that lands in a vacated place within the half second, without holding rows above it", async () => {
    startA2uiSurfaces();
    await draws("birds");
    await draws("tides");
    const map = onTheMap();
    await map.stand();
    const ids = screen.getAllByRole("button").map((one) => one.dataset.surfaceRow ?? "");
    await takes(ids[1] ?? "");
    await draws("other");
    await clicks(row(/^other/), 1);
    expect(isOpen()).toBe(false);
    await clicks(row(/^other/), 0);
    expect(isOpen()).toBe(false);
    // The row above it stood still and still opens at once.
    await clicks(row(new RegExp(`^${ids[0]}`)), 1);
    expect(isOpen()).toBe(true);
    await press(/All surfaces/);
    // A row landing in a place vacated more than half a second ago opens at once.
    await takes("other");
    await ripe();
    await draws("later");
    await clicks(row(/^later/), 1);
    expect(isOpen()).toBe(true);
  });

  it("clears held rows when the list is opened anew", async () => {
    const { ids } = await three();
    await takes(ids[1] ?? "");
    await clicks(row(new RegExp(`^${ids[2]}`)), 1);
    expect(isOpen()).toBe(false);
    await clicks(row(new RegExp(`^${ids[0]}`)), 1);
    expect(isOpen()).toBe(true);
    await press(/All surfaces/);
    await clicks(row(new RegExp(`^${ids[2]}`)), 1);
    expect(isOpen()).toBe(true);
  });

  it("is read out to nobody: an agent may open and close one all day", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    await press(/All surfaces/);
    expect(screen.getByText("1 open")).toBeInTheDocument();
    const live = () =>
      document.querySelectorAll(
        "[data-agent-surfaces] :is(output, [role=status], [role=alert], [role=log], [aria-live])",
      );
    expect(live()).toHaveLength(0);
    await takes("birds");
    expect(screen.getByText(NONE_OPEN)).toBeInTheDocument();
    expect(live()).toHaveLength(0);
  });

  it("says nothing of one that moved to a slot, or went under a view", async () => {
    const { ids } = await three();
    await press(new RegExp(`^${ids[0]}`));
    await draws(ids[0] ?? "", "Found", JOURNEY_FINDER_AGENT_SLOT);
    expect(row(new RegExp(`^${ids[1]}`))).toHaveFocus();
    await ripe();
    await press(new RegExp(`^${ids[1]}`));
    await view("chats");
    await takes(ids[1] ?? "");
    await view(RIVER_VIEW);
    expect(screen.getByText(LIST_LEAD)).toBeInTheDocument();
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(told).not.toHaveBeenCalled();
  });

  it("takes the focus from nobody who is elsewhere", async () => {
    const { ids } = await three();
    await press(new RegExp(`^${ids[0]}`));
    const elsewhere = document.body.appendChild(document.createElement("input"));
    elsewhere.focus();
    await takes(ids[0] ?? "");
    expect(elsewhere).toHaveFocus();
    elsewhere.remove();
  });

  it("says of a dismissal what the strip says, once, and leaves the focus on the next row", async () => {
    const { ids } = await three();
    await press(new RegExp(`^${ids[0]}`));
    const dismiss = await screen.findByRole("button", { name: "Dismiss surface" });
    dismiss.focus();
    await act(async () => fireEvent.click(dismiss, { detail: 0 }));
    await waitFor(() => expect(told).toHaveBeenCalled());
    await act(async () => {});
    expect(new Set(told.mock.calls.map(([head]) => head))).toEqual(
      new Set(["Kept on this device for up to 30 days"]),
    );
    expect(document.activeElement).toHaveAttribute("data-surface-row", ids[1]);
    render(notice().action ?? null);
    expect(document.activeElement).toHaveAttribute("data-surface-row", ids[1]);
  });

  it("gives the focus to Undo where the keyboard dismissed the last one, and stays the place", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    const dismiss = await screen.findByRole("button", { name: "Dismiss surface" });
    dismiss.focus();
    await act(async () => fireEvent.click(dismiss, { detail: 0 }));
    await waitFor(() => expect(told).toHaveBeenCalled());
    expect(screen.getByText(NONE_OPEN)).toBeInTheDocument();
    render(notice().action ?? null);
    expect(screen.getByRole("button", { name: "Undo" })).toHaveFocus();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Undo" })));
    expect(await noteField()).toBeInTheDocument();
    await waitFor(() => expect(row(/^Saved states/)).toHaveFocus());
    await map.leave();
    expect(place()).toBeDefined();
  });
});

describe("one place at a time", () => {
  const drawn = () => document.querySelectorAll('[data-a2ui-drawing="birds"]');

  it("is not on the stone while a view stands over it, and no word is lost on the way", async () => {
    startA2uiSurfaces();
    await draws("birds");
    function Room() {
      const over = useStore(primaryViewStore, (state) => state.view !== RIVER_VIEW);
      return over ? <PanelStrip /> : null;
    }
    const map = onTheMap(<Room />);
    await map.stand();
    const seen: number[] = [];
    const watch = new MutationObserver(() => seen.push(drawn().length));
    watch.observe(document.body, { childList: true, subtree: true });
    fireEvent.change(await noteField(), { target: { value: "four egr" } });
    await view("notes");
    expect(document.querySelector("[data-agent-surfaces] [data-a2ui-drawing]")).toBeNull();
    expect((await noteField()).value).toBe("four egr");
    fireEvent.change(await noteField(), { target: { value: "four egrets" } });
    await view(RIVER_VIEW);
    expect((await noteField()).value).toBe("four egrets");
    expect(document.querySelector("[data-agent-surfaces] [data-a2ui-drawing]")).not.toBeNull();
    watch.disconnect();
    expect(Math.max(...seen)).toBe(1);
  });

  it("hands what was typed to Rust as the person goes, by Back or a view, and as keeper closes", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    const type = async (value: string) =>
      fireEvent.change(await noteField(), { target: { value } });
    // At once: not after the pause the mirror waits for, nor after the one that every text has.
    const has = (value: string) =>
      expect(store.peekTyped("birds")).toEqual({ "/draft/note": value });
    await type("one");
    await map.leave();
    has("one");
    await map.stand();
    await type("two");
    await view("files");
    has("two");
    await view(RIVER_VIEW);
    await type("three");
    await act(async () => void (await askEveryWriter("lock")));
    has("three");
  });

  it("leads from a restore to the new panel on the stone, and calls it no news", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    await noteField();
    await draws("copy_of_birds");
    expect(row(/All surfaces/)).toHaveTextContent("1 new");
    vi.useFakeTimers();
    try {
      await act(async () => {
        const said = sayBeside("First sweep", "copy_of_birds");
        await vi.advanceTimersByTimeAsync(1_000);
        await said;
      });
    } finally {
      vi.useRealTimers();
    }
    expect(a2uiStoneStore.getState().fresh).not.toContain("copy_of_birds");
    const show = notice().action as unknown as { label: string; onClick: () => void };
    expect(show.label).toBe("Show");
    act(() => show.onClick());
    expect(screen.getByRole("heading", { name: "copy_of_birds" })).toBeInTheDocument();
    act(() => openSurface(null));
    expect(showOnStone("birds")).toBe(true);
  });
});

describe("what the person brings back", () => {
  /** The map, with the person elsewhere on it until it leads them to the stone, as `river-view.tsx` does. */
  function Elsewhere() {
    const places = useStore(publishedStore, (state) => state.places);
    const [stands, setStands] = useState(false);
    useRequestedPlace(
      useMemo(() => new Map(places.map((one) => [one.id, one])), [places]),
      async (id) => {
        if (id !== "agent-surfaces") return false;
        setStands(true);
        return true;
      },
      false,
    );
    return stands ? <Stone /> : <p>Elsewhere</p>;
  }
  /** `copy` is said to be restored; `Show` is pressed after `meanwhile`. */
  const shows = async (copy: string, meanwhile: () => Promise<unknown> = async () => {}) => {
    vi.useFakeTimers();
    try {
      await act(async () => {
        const said = sayBeside("First sweep", copy);
        await vi.advanceTimersByTimeAsync(1_000);
        await said;
      });
    } finally {
      vi.useRealTimers();
    }
    const show = notice().action as unknown as { onClick: () => void };
    await meanwhile();
    await act(async () => show.onClick());
  };

  it("leads from `Show` to the very panel for whoever is elsewhere on the map", async () => {
    startA2uiSurfaces();
    onTheMap(<Elsewhere />);
    await draws("birds");
    await draws("copy_of_birds");
    expect(screen.getByText("Elsewhere")).toBeInTheDocument();
    await shows("copy_of_birds");
    expect(await screen.findByRole("heading", { name: "copy_of_birds" })).toBeInTheDocument();
    expect(screen.queryByText("Elsewhere")).toBeNull();
  });

  it("opens nothing for a wish that is over: the panel is gone, and another gets its id", async () => {
    startA2uiSurfaces();
    onTheMap(<Elsewhere />);
    await draws("birds");
    await draws("copy_of_birds");
    await shows("copy_of_birds", () => takes("copy_of_birds"));
    expect(notice().head).toBe(GONE_SENTENCE);
    expect(screen.getByText("Elsewhere")).toBeInTheDocument();
    act(() => openSurface("copy_of_birds"));
    expect(a2uiStoneStore.getState().open).toBeNull();
    await draws("copy_of_birds");
    expect(a2uiStoneStore.getState()).toMatchObject({
      open: null,
      fresh: expect.arrayContaining(["copy_of_birds"]),
    });
  });

  it("is no news and opens again though its batch comes after Rust's answer, and not much later", async () => {
    startA2uiSurfaces();
    await draws("tides");
    const map = onTheMap();
    await map.stand();
    await press(/All surfaces/);
    act(() => broughtBack("birds", true));
    expect(a2uiStoneStore.getState().open).toBeNull();
    await draws("birds");
    expect(screen.getByRole("heading", { name: "birds" })).toBeInTheDocument();
    expect(a2uiStoneStore.getState().fresh).toEqual([]);
    await press(/All surfaces/);
    vi.useFakeTimers({ toFake: ["Date"] });
    act(() => broughtBack("late", true));
    vi.setSystemTime(Date.now() + 3_500);
    await draws("late");
    vi.useRealTimers();
    expect(a2uiStoneStore.getState()).toMatchObject({ open: null, fresh: ["late"] });
    // Brought back without opening (`Restore beside`): a late batch is still no news.
    act(() => broughtBack("beside_copy"));
    await draws("beside_copy");
    expect(a2uiStoneStore.getState().fresh).not.toContain("beside_copy");
  });

  it("does not call a restored panel gone while its batch is still on its way", async () => {
    startA2uiSurfaces();
    onTheMap(<Elsewhere />);
    await draws("birds");
    await shows("late_copy");
    expect(notice().head).toBe(COMING_SENTENCE);
    expect(screen.getByText("Elsewhere")).toBeInTheDocument();
    const again = notice().action as unknown as { label: string; onClick: () => void };
    expect(again.label).toBe("Show");
    await draws("late_copy");
    await act(async () => again.onClick());
    expect(await screen.findByRole("heading", { name: "late_copy" })).toBeInTheDocument();
    // If a restored panel arrives and then goes within 3 s, Show says it is gone, not on its way.
    await shows("came_and_went");
    expect(notice().head).toBe(COMING_SENTENCE);
    const retry = notice().action as unknown as { onClick: () => void };
    await draws("came_and_went");
    await takes("came_and_went");
    await act(async () => retry.onClick());
    expect(notice().head).toBe(GONE_SENTENCE);
    // Once the wait is over and nothing came, Show says it is gone.
    try {
      await shows("never_came", async () => {
        vi.useFakeTimers({ toFake: ["Date"] });
        vi.setSystemTime(Date.now() + 3_500);
      });
      expect(notice().head).toBe(GONE_SENTENCE);
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears an expected restore on arrival even before the map's feed is mounted", async () => {
    startA2uiSurfaces();
    act(() => broughtBack("without_map"));
    expect(isComing("without_map")).toBe(true);
    await draws("without_map");
    await takes("without_map");
    expect(isComing("without_map")).toBe(false);
  });
});

describe("a press that failed", () => {
  it("is said at the panel until the next one, with nothing of it and nothing sent again", async () => {
    startA2uiSurfaces();
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    fireEvent.change(await noteField(), { target: { value: "a private word" } });
    const { call } = store.transport;
    const sent = vi.fn();
    const failing = vi.spyOn(store.transport, "call").mockImplementation(((
      operation: never,
      input: never,
    ) => {
      if (operation !== "a2ui.action_emit") return call(operation, input);
      sent(input);
      return Promise.reject({ code: "UNAVAILABLE", reason: "offline", message: "a private word" });
    }) as never);
    vi.spyOn(console, "error").mockImplementation(() => {});
    await act(async () => fireEvent.click(row(/^Send it/)));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "The last press here may not have reached the agent. Press again if it is still needed.",
    );
    expect(alert).not.toHaveTextContent("private");
    expect(told).not.toHaveBeenCalled();
    // Pairing changes call `invalidateAccount()` too: the sentence stays, and holds for whoever reads it.
    await act(async () => a2uiApp().invalidateAccount());
    expect(screen.getByRole("alert")).toHaveTextContent(UNSENT_SENTENCE);
    await act(async () => {});
    expect(sent).toHaveBeenCalledTimes(1);
    failing.mockRestore();
    await act(async () => fireEvent.click(row(/^Send it/)));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(store.actions).toHaveLength(1);
    vi.mocked(console.error).mockRestore();
  });
});

describe("a press that fails once the person is elsewhere", () => {
  const SAID = UNSENT_SENTENCE;
  /** `Send it` is pressed, and Rust does not answer yet. */
  async function pressed(typed = "") {
    startA2uiSurfaces();
    store.setHoldActions(true);
    await draws("birds");
    await draws("tides");
    const map = onTheMap();
    await map.stand({ environmentId: null, threadId: "birds" });
    const note = await noteField();
    if (typed !== "") fireEvent.change(note, { target: { value: typed } });
    await act(async () => fireEvent.click(row(/^Send it/)));
    return map;
  }
  const fails = async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    await act(async () => store.failActions("offline"));
    vi.mocked(console.error).mockRestore();
  };
  type Map = Awaited<ReturnType<typeof pressed>>;
  const birds = { environmentId: null, threadId: "birds" };

  it.each<[string, (map: Map) => Promise<unknown>, (map: Map) => Promise<unknown>]>([
    ["after Back", (map) => map.leave(), (map) => map.stand(birds)],
    ["from the list", () => press(/All surfaces/), () => press(/^birds/)],
    ["in another view", () => view("chats"), () => view(RIVER_VIEW)],
  ])("is said when they come back %s, until the next press", async (_, goes, returns) => {
    const map = await pressed();
    await goes(map);
    await fails();
    expect(screen.queryByText(SAID)).toBeNull();
    await returns(map);
    expect(await screen.findByRole("alert")).toHaveTextContent(SAID);
    // Seen once and left, it is still so.
    await goes(map);
    await returns(map);
    expect(await screen.findByRole("alert")).toHaveTextContent(SAID);
    store.setHoldActions(false);
    await act(async () => fireEvent.click(row(/^Send it/)));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    await goes(map);
    await returns(map);
    await noteField();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("is said of typed text that Rust did not take in ten seconds", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { call } = store.transport;
      vi.spyOn(store.transport, "call").mockImplementation(((operation: never, input: never) =>
        operation === "a2ui.typed_get" && store.actions.length === 0 && asksAgain
          ? new Promise(() => {})
          : call(operation, input)) as never);
      let asksAgain = false;
      startA2uiSurfaces();
      await draws("birds");
      const map = onTheMap();
      await map.stand();
      fireEvent.change(await noteField(), { target: { value: "a private word" } });
      asksAgain = true;
      await act(async () => fireEvent.click(row(/^Send it/)));
      await map.leave();
      vi.spyOn(console, "error").mockImplementation(() => {});
      await act(async () => void (await vi.advanceTimersByTimeAsync(9_000)));
      await map.stand();
      await noteField();
      expect(screen.queryByRole("alert")).toBeNull();
      await map.leave();
      await act(async () => void (await vi.advanceTimersByTimeAsync(1_500)));
      await map.stand();
      expect(await screen.findByRole("alert")).toHaveTextContent(SAID);
      expect((await noteField()).value).toBe("a private word");
      expect(store.actions).toEqual([]);
      vi.mocked(console.error).mockRestore();
    } finally {
      vi.useRealTimers();
    }
  });

  it("says nothing at a new panel under the same id", async () => {
    const map = await pressed();
    await map.leave();
    await takes("birds");
    await draws("birds");
    await fails();
    await map.stand(birds);
    await noteField();
    await screen.findByRole("button", { name: "Save state" });
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("a press that was not sent", () => {
  it("is said as well while keeper does not know whose the typed text is", async () => {
    startA2uiSurfaces();
    const { call } = store.transport;
    vi.spyOn(store.transport, "call").mockImplementation(((operation: never, input: never) =>
      operation === "a2ui.typed_get" ? new Promise(() => {}) : call(operation, input)) as never);
    vi.spyOn(console, "error").mockImplementation(() => {});
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    fireEvent.change(await noteField(), { target: { value: "a private word" } });
    await act(async () => fireEvent.click(row(/^Send it/)));
    const first = await screen.findByRole("alert");
    expect(first).toHaveTextContent(UNSENT_SENTENCE);
    // A second refused press in a row mounts a fresh alert node so screen readers hear it again.
    await act(async () => fireEvent.click(row(/^Send it/)));
    const second = await screen.findByRole("alert");
    expect(second).not.toBe(first);
    expect(second).toHaveTextContent(UNSENT_SENTENCE);
    expect((await noteField()).value).toBe("a private word");
    expect(store.actions).toEqual([]);
    vi.mocked(console.error).mockRestore();
  });

  it("is said when the agent redraws the panel with other components while the press waits", async () => {
    startA2uiSurfaces();
    let release!: () => void;
    const held = new Promise<void>((go) => {
      release = go;
    });
    const { call } = store.transport;
    let hold = false;
    vi.spyOn(store.transport, "call").mockImplementation(((operation: never, input: never) => {
      if (operation === "a2ui.typed_get" && hold) {
        hold = false;
        return held.then(() => call(operation, input));
      }
      return call(operation, input);
    }) as never);
    await draws("birds");
    const map = onTheMap();
    await map.stand();
    fireEvent.change(await noteField(), { target: { value: "a private word" } });
    hold = true;
    await act(async () => fireEvent.click(row(/^Send it/)));
    await act(async () => store.agent.upsert("birds", { components: drawing("Other label") }));
    await act(async () => {
      release();
      await Promise.resolve();
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(UNSENT_SENTENCE);
    expect(store.actions).toEqual([]);
  });
});

describe("Ask about this…", () => {
  const FOLDER = "files/panels/Dawn-count";
  beforeEach(() => {
    setPrincipalForTest("ann");
    forgetQueuedNodesForTest();
    forgetFollowUpsForTest();
    forgetSavesForTest();
    forgetSaidForTest();
    writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
    writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
  });
  afterEach(() => {
    setPrincipalForTest(null);
    forgetQueuedNodesForTest();
    forgetFollowUpsForTest();
    forgetSavesForTest();
    forgetSaidForTest();
    writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
    writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
  });
  /** The panel `birds`, saved once on the person's own drive; `settled`: the map already has its nodes. */
  async function saved(settled: boolean) {
    const drive = createMemoryDrive([HARBOR]);
    const graph = createMemoryGraph(drive, HARBOR.name);
    shell.drive = drive.shell;
    resetCoreClientForTest(graph.client);
    startA2uiSurfaces();
    await draws("birds", SECRET);
    const { text } = await store.transport.call("a2ui.state_export", { surface_id: "birds" });
    const stateId = drive.write("harbor", `${FOLDER}/2026-06-18-0712-First-sweep.panel.json`, text);
    const folderId = drive.idAt("harbor", FOLDER);
    let folderNodeId: string | null = null;
    if (settled) {
      folderNodeId = graph.add({
        id: "node-folder-1",
        entry: folderId,
        kind: "Collection",
        title: "Dawn count",
        properties: { "okf:integrity": "untrusted", "okf:type": "Panel" },
      }).id;
      graph.add({
        id: "node-state-1",
        entry: stateId,
        kind: "Resource",
        title: "First sweep",
        properties: { "okf:integrity": "untrusted", "okf:type": "Panel state" },
      });
      graph.settle();
    }
    const map = onTheMap();
    await map.stand();
    await screen.findByRole("button", { name: /^Saved states 1/ });
    return { drive, graph, map, folderNodeId };
  }
  const askable = () => screen.queryByRole("button", { name: "Ask about this…" });
  const openState = async (name = /^First sweep/) => {
    await press(/^Saved states/);
    const state = await screen.findByRole("button", { name });
    await act(async () => fireEvent.click(state));
    await screen.findByText("Read only");
  };

  it("hands over the name on the drive and the link of the panel, and sends nothing", async () => {
    asked.mockResolvedValue(true);
    const { folderNodeId } = await saved(true);
    fireEvent.change(await noteField(), { target: { value: "a private word" } });
    await press(/^Ask about this/);
    expect(asked).toHaveBeenCalledTimes(1);
    expect(asked.mock.calls[0]?.[0]).toEqual({
      title: "Dawn count",
      link: `keeper://d/harbor/node/${folderNodeId}`,
    });
    expect(JSON.stringify(asked.mock.calls)).not.toMatch(/private|Egrets/);
    expect(store.actions).toEqual([]);
  });

  it("asks at a saved state by its own name and link, and says there why nothing opened", async () => {
    asked.mockResolvedValue(false);
    await saved(true);
    const of = "The conversation did not open.";
    await openState();
    const state = within(document.querySelector<HTMLElement>("[data-saved-state]") as HTMLElement);
    await act(async () => fireEvent.click(state.getByRole("button", { name: "Ask about this…" })));
    const [subject] = asked.mock.calls[0] ?? [];
    expect(subject).toMatchObject({ title: "First sweep" });
    expect((await state.findByRole("alert")).textContent).toBe(of);
  });

  it("is not there without a link: never saved, saved on this device, or not on the map yet", async () => {
    // 1) Never-saved surface: no drive folder, Saved states 0, no Ask about this…
    const emptyDrive = createMemoryDrive([HARBOR]);
    const emptyGraph = createMemoryGraph(emptyDrive, HARBOR.name);
    shell.drive = emptyDrive.shell;
    resetCoreClientForTest(emptyGraph.client);
    startA2uiSurfaces();
    await draws("never_saved", "Unsaved panel");
    const firstMap = onTheMap();
    await firstMap.stand();
    await screen.findByRole("button", { name: /^Saved states 0/ });
    expect(askable()).toBeNull();
    cleanup();
    resetA2uiStoneForTest();
    resetA2uiAppForTest(store.transport);
    store.agent.remove("never_saved");

    // 2) Saved on drive without settled nodes yet, and saved on this device alone.
    const { graph } = await saved(false);
    await noteField();
    expect(askable()).toBeNull();
    await openState();
    expect(askable()).toBeNull();
    await press(/^Saved states$/);
    // 2.3's own follow-up created the nodes; settling makes them visible in files.ls.
    await waitFor(() => expect(graph.nodeAt(FOLDER)).toBeDefined());
    graph.settle();
    await act(
      async () => void (await store.transport.call("a2ui.state_keep", { surface_id: "birds" })),
    );
    await press(/^Saved states/);
    await press(/^Saved states/);
    await waitFor(() => expect(askable()).not.toBeNull());
    const kept = await screen.findByRole("button", { name: /^Saved by you/ });
    await act(async () => fireEvent.click(kept));
    await screen.findByText("Read only");
    expect(screen.getAllByRole("button", { name: "Ask about this…" })).toHaveLength(1);
  });

  it("gains Ask about this… via 2.3 follow-up on the stone and inside an already-open SavedRead without going back", async () => {
    asked.mockResolvedValue(true);
    const drive = createMemoryDrive([HARBOR]);
    const graph = createMemoryGraph(drive, HARBOR.name);
    shell.drive = drive.shell;
    let releaseEdit!: () => void;
    const editGate = new Promise<void>((resolve) => {
      releaseEdit = resolve;
    });
    let markEdit!: () => void;
    const enteredEdit = new Promise<void>((resolve) => {
      markEdit = resolve;
    });
    let gated = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "graph.edit") {
          if (!gated) {
            gated = true;
            markEdit();
            await editGate;
          }
          const res = await orig(op as never, input as never);
          // Online edits.rs settles accepted rows into kg_file_refs.
          graph.settle();
          return res;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);

    startA2uiSurfaces();
    await draws("birds", SECRET);
    const map = onTheMap();
    await map.stand();
    await noteField();

    // Save through SaveForm on the stone while graph.edit is paused: state opens in list with link: null.
    await press(/^Save state$/);
    const form = await screen.findByRole("form", { name: "Where should keeper save this state?" });
    fireEvent.change(within(form).getByLabelText("State name"), {
      target: { value: "Dawn sweep" },
    });
    await act(async () =>
      fireEvent.click(within(form).getByRole("button", { name: "Save state" })),
    );
    const rowButton = await screen.findByRole("button", { name: /^Dawn sweep/ });
    await enteredEdit;
    // Open SavedRead while panelFollows is still paused: neither stone nor open SavedRead has Ask about this… yet.
    await act(async () => fireEvent.click(rowButton));
    await screen.findByText("Read only");
    const readBox = document.querySelector<HTMLElement>("[data-saved-state]") as HTMLElement;
    expect(within(readBox).queryByRole("button", { name: "Ask about this…" })).toBeNull();
    expect(askable()).toBeNull();

    // Let panelFollows finish and trigger reload() while SavedRead stays open.
    releaseEdit();
    const stateAsk = await within(readBox).findByRole("button", { name: "Ask about this…" });
    const stateNode = graph.nodes.find((one) => one.title === "Dawn sweep");
    const folderNode = graph.nodeAt("files/panels/Egrets-at-the-north-hide");
    expect(stateNode).toBeDefined();
    expect(folderNode).toBeDefined();
    await act(async () => fireEvent.click(stateAsk));
    expect(asked.mock.calls[asked.mock.calls.length - 1]?.[0]).toEqual({
      title: "Dawn sweep",
      link: `keeper://d/harbor/node/${stateNode?.id}`,
    });

    // The stone header also gained Ask about this… for the panel folder created by 2.3 follow-up.
    const stoneHeader = document.querySelector<HTMLElement>(
      "[data-agent-surfaces] header",
    ) as HTMLElement;
    const stoneAsk = await within(stoneHeader).findByRole("button", { name: "Ask about this…" });
    await act(async () => fireEvent.click(stoneAsk));
    expect(asked.mock.calls[asked.mock.calls.length - 1]?.[0]).toEqual({
      title: "Egrets at the north hide",
      link: `keeper://d/harbor/node/${folderNode?.id}`,
    });
  });

  it("tells an in-flight save once when started in the strip and reopened on the stone", async () => {
    const drive = createMemoryDrive([HARBOR]);
    const graph = createMemoryGraph(drive, HARBOR.name);
    shell.drive = drive.shell;
    let releasePut!: () => void;
    const putGate = new Promise<void>((resolve) => {
      releasePut = resolve;
    });
    let markPut!: () => void;
    const enteredPut = new Promise<void>((resolve) => {
      markPut = resolve;
    });
    let gated = false;
    const orig = graph.client.call.bind(graph.client);
    resetCoreClientForTest({
      ...graph.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.put" && !gated) {
          gated = true;
          markPut();
          await putGate;
        }
        return orig(op as never, input as never);
      },
    } as typeof graph.client);

    function Room() {
      const over = useStore(primaryViewStore, (state) => state.view !== RIVER_VIEW);
      return over ? <PanelStrip /> : null;
    }
    primaryViewStore.setState({ view: "files" as never });
    startA2uiSurfaces();
    await draws("birds", SECRET);
    const map = onTheMap(<Room />);
    await noteField();

    // Start the save in PanelStrip while files.put is paused.
    await press(/^Save state$/);
    const form = await screen.findByRole("form", { name: "Where should keeper save this state?" });
    fireEvent.change(within(form).getByLabelText("State name"), { target: { value: "StripDawn" } });
    await act(async () =>
      fireEvent.click(within(form).getByRole("button", { name: "Save state" })),
    );
    await enteredPut;

    // Move to the River stone (unmounting PanelStrip's SaveForm) and reopen Save state there.
    await view(RIVER_VIEW);
    await map.stand();
    const stone = document.querySelector<HTMLElement>("[data-agent-surfaces]") as HTMLElement;
    await act(async () =>
      fireEvent.click(within(stone).getByRole("button", { name: "Save state" })),
    );
    await within(stone).findByText("Saving…");

    // Release files.put: told once in the stone's bar, and zero duplicate toast from the closed strip form.
    told.mockClear();
    releasePut();
    expect(await within(stone).findByText(/“StripDawn” is saved on Harbor\./)).toBeInTheDocument();
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(told).not.toHaveBeenCalled();
  });

  it("is not there where nobody can be asked", async () => {
    usable.now = false;
    await saved(true);
    expect(askable()).toBeNull();
  });

  it("never leaks one person's folder name or link into Ask about this… after leaving, switching, or direct store seeding", async () => {
    asked.mockResolvedValue(true);
    const { drive } = await saved(true);
    expect(askable()).not.toBeNull();
    const annPrincipal = principalNow();
    expect(annPrincipal).not.toBeNull();

    // 1) Ann leaves to All surfaces, signs out, and Ben signs in while Ben's drive reload is paused.
    await press(/^All surfaces/);
    expect(a2uiStoneStore.getState().subjects.birds).toBeUndefined();
    act(() => setPrincipalForTest(null));
    let releaseBen!: () => void;
    const benGate = new Promise<void>((resolve) => {
      releaseBen = resolve;
    });
    const orig = drive.client.call.bind(drive.client);
    resetCoreClientForTest({
      ...drive.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls") await benGate;
        return orig(op as never, input as never);
      },
    } as typeof drive.client);
    act(() => setPrincipalForTest("ben"));
    await press(/Egrets/);
    expect(askable()).toBeNull();

    // 2) Even if Ann's subject is seeded directly into a2uiStoneStore, OpenSurface refuses to offer it to Ben.
    act(() =>
      tellSubject(
        "birds",
        { title: "Ann private diagnosis", link: "keeper://d/harbor/node/ann-secret" },
        annPrincipal,
      ),
    );
    expect(askable()).toBeNull();
    releaseBen();
  });

  it("tears down the bar, open state and Ask about this… immediately on direct switch and sign-out on the stone", async () => {
    asked.mockResolvedValue(true);
    const { drive } = await saved(true);
    expect(askable()).not.toBeNull();
    await press(/^Saved states/);
    await act(async () =>
      fireEvent.click(await screen.findByRole("button", { name: /^First sweep/ })),
    );
    await screen.findByText("Read only");

    // Direct Ann -> Ben switch with Ben's reload gated: Ann's open SavedRead, list and Ask about this… vanish immediately.
    let releaseBen!: () => void;
    const benGate = new Promise<void>((resolve) => {
      releaseBen = resolve;
    });
    const orig = drive.client.call.bind(drive.client);
    resetCoreClientForTest({
      ...drive.client,
      call: async (op: string, input: unknown) => {
        if (op === "files.ls") await benGate;
        return orig(op as never, input as never);
      },
    } as typeof drive.client);
    act(() => setPrincipalForTest("ben"));
    expect(screen.queryByText("Read only")).toBeNull();
    expect(screen.queryByRole("button", { name: /^First sweep/ })).toBeNull();
    expect(askable()).toBeNull();
    releaseBen();
    await waitFor(() => expect(askable()).not.toBeNull());
    // Ben's bar starts closed; opening Saved states shows Ben's own list.
    expect(screen.queryByRole("button", { name: /^First sweep/ })).toBeNull();
    await press(/^Saved states/);
    expect(await screen.findByRole("button", { name: /^First sweep/ })).toBeInTheDocument();

    // Sign-out tears down the bar and clears Ask about this… too.
    act(() => setPrincipalForTest(null));
    expect(screen.queryByRole("button", { name: /^First sweep/ })).toBeNull();
    expect(askable()).toBeNull();
  });

  it("does not let an older bar unmounting wipe the subject told by a newer overlapping bar", async () => {
    const { default: PanelBar } = await import("@/components/a2ui/saved/panel-bar");
    await saved(true);
    expect(askable()).not.toBeNull();

    // Mount an older overlapping bar and wait for its drive listing to settle, then a newer bar takes over.
    const older = render(
      <PanelBar
        surfaceId="birds"
        name={SECRET}
        layout="panel"
        stage={null}
        onCover={() => undefined}
        dismiss={null}
      />,
    );
    await within(older.container).findByRole("button", { name: /^Saved states 1/ });

    const newer = render(
      <PanelBar
        surfaceId="birds"
        name={SECRET}
        layout="panel"
        stage={null}
        onCover={() => undefined}
        dismiss={null}
      />,
    );
    await within(newer.container).findByRole("button", { name: /^Saved states 1/ });

    // Unmounting the older bar after the newer bar told its subject must leave Ask about this… intact.
    older.unmount();
    expect(a2uiStoneStore.getState().subjects.birds?.subject.title).toBe("Dawn count");
    expect(askable()).not.toBeNull();
    newer.unmount();
  });
});

it("holds the typed text of the mirror alone: no title and no word in what is kept of the place", async () => {
  startA2uiSurfaces();
  await draws("birds", SECRET);
  const map = onTheMap();
  await map.stand();
  fireEvent.change(await noteField(), { target: { value: "a private word" } });
  await map.leave();
  const everywhere = JSON.stringify([
    a2uiStoneStore.getState(),
    kept.now,
    { ...localStorage },
    { ...sessionStorage },
    location.href,
    document.title,
  ]);
  expect(everywhere).not.toMatch(/Egrets|private/);
  expect(a2uiApp().draft("birds")).toEqual({ note: "a private word" });
});
