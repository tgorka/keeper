/**
 * The conversation in the whole window without keeper's rail (all-in-river E04-REQ-05; D-120, D-122): keeper's real shell, the real River
 * under it, the real bar and the real follower of the slot, with the fixture in the place of T3 Code's view. What is asked here is what the
 * shell is told: where the view lies and whether it is seen. That it is drawn so, over the page and under nothing, only a live window shows.
 */
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

import "@/components/agents-inside/companion-view";
import { StoneFace } from "@/components/agents-inside/stone-face";
import type { PlaceLink, PlaceVm } from "@/components/graph-journey/places/contract";
import { AppToaster } from "@/components/layout/app-toaster";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { publishedStore } from "@/lib/places/published";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import {
  COMPANION_VIEW,
  companionInsideStore,
  openCompanion,
  resetCompanionInsideForTest,
  returnToCompanion,
  riverMeasured,
  showCompanion,
  shrinkCompanion,
} from "@/lib/stores/companion-inside";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { sideMenuStore } from "@/lib/stores/side-menu";
import { homeVm } from "@/test/home-vm";
import { list, onAWideMap, ownBack, press, standsOn } from "@/test/places-list-rig";
import { roomBox } from "@/test/river-in-the-shell-rig";
import { back, crumbs, NOTES, settle } from "@/test/river-map-rig";
import {
  drawShell,
  mapStands,
  menuChord,
  type ShellAsked,
  sideMenu,
  sideMenuKept,
} from "@/test/shell-on-the-river";
import { companionFake } from "../../../dev/companion-fixture";
import { type InsideFake, insideFake, manyThreads } from "../../../dev/companion-inside-fixture";
import { placesFixture } from "../../../dev/river-places-fixture";

const WIDE = 1440;
const LIST = 288;
const RAIL = 48;
const STONE = new DOMRect(300, 200, 700, 520);
let inside: InsideFake;

onAWideMap();
beforeEach(() => {
  sideMenuKept();
  resetCompanionForTest(true);
  resetCompanionInsideForTest();
  inside = insideFake((event, payload) => void emit(event, payload));
  mockIPC(
    (command, payload) =>
      command in inside.handlers
        ? inside.handlers[command]((payload ?? {}) as Record<string, unknown>)
        : command === "wire_settings_get"
          ? { companion: true, lockHolder: null }
          : null,
    { shouldMockEvents: true },
  );
  // jsdom lays nothing out: the slot has the box its place in the window gives it.
  const real = Element.prototype.getBoundingClientRect;
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    if (!this.matches("[data-slot='companion-inside']")) return real.call(this);
    if (this.closest("[data-whole]") === null) return STONE;
    const rail = sideMenu() === null ? 0 : RAIL;
    const listed = document.querySelector("[data-slot='agents-sidebar']") === null ? 0 : LIST;
    return new DOMRect(rail + listed, 40, WIDE - rail - listed, 870);
  });
});
afterEach(() => {
  toast.dismiss();
  cleanup();
  clearMocks();
  sideMenuKept();
  resetCompanionInsideForTest();
  resetCompanionForTest();
});

const SAVED: PlaceLink = {
  id: "saved",
  verb: "Saved in",
  title: "Notes",
  icon: "file",
  target: { to: "node", link: NOTES },
};
const PLACE: PlaceVm = {
  id: "conversation",
  title: "Plan the picnic",
  icon: "agent",
  cloth: "jade",
  folders: [],
  reading: { tone: "quiet", text: "Open" },
  face: { draw: async () => StoneFace, acts: [], rows: [], links: [SAVED], empty: "" },
  ties: [],
};

const threads = manyThreads(Date.now());
/** The first conversation, in the whole window or on the stone. */
async function openHere(where: "here" | "stone" = "here") {
  const { id, machine } = threads[0];
  await act(async () => {
    await openCompanion({ threadId: id, environmentId: machine.environmentId }, { where });
  });
  await waitFor(() => expect(shown()).toBe(true));
}
function drawConversing(asked: ShellAsked = {}) {
  const companion = companionFake("on", Date.now(), threads);
  drawShell({
    can: { companionInside: true },
    drives: {
      answer: (operation, input) =>
        operation.startsWith("companion.") ? companion.call(operation, input) : undefined,
    },
    ...asked,
  });
}
/** keeper with T3 Code's client loaded once, as `where` has it. */
async function converse(where: "here" | "stone" = "here", asked: ShellAsked = {}) {
  drawConversing(asked);
  if (asked.hides === undefined) await mapStands();
  await openHere(where);
}

const shown = () => inside.place()?.shown;
const placed = () => inside.calls.filter(({ command }) => command === "place").length;
/** What was said of the view's place since `from`. */
const saidSince = (from: number) =>
  inside.calls
    .filter(({ command }) => command === "place")
    .slice(from)
    .map(({ input }) => (input as { shown: boolean }).shown);
const whole = () => document.querySelector<HTMLElement>("[data-whole]") as HTMLElement;
const bar = () => within(whole().querySelector("[data-slot='companion-bar']") as HTMLElement);
const slot = () => whole().querySelector("[data-slot='companion-inside']");
const places = () => bar().findByRole("button", { name: /^Places/ });
const map = () => document.querySelector(".journey-view");
const view = () => primaryViewStore.getState().view;
const options = () => screen.getByRole("button", { name: /^Options/ });

describe("the conversation in the whole window", () => {
  it("has the width of the rail, and the line and Places in its own bar", async () => {
    const recording = placesFixture(0)[0];
    await converse();
    expect(sideMenu()).toBeNull();
    expect(inside.place()).toMatchObject({ x: LIST, width: WIDE - LIST, shown: true });
    expect(await places()).toBeVisible();
    // Nothing needs the person: nothing stands there.
    expect(bar().queryByRole("button", { name: /^Recording/ })).toBeNull();
    act(() =>
      publishedStore.setState(({ places }) => ({ places: [recording, ...places.slice(1)] })),
    );
    expect(await bar().findByRole("button", { name: /^Recording/ })).toBeVisible();
    expect(bar().getByRole("button", { name: "Stop the recording and save it" })).toBeVisible();
    const names = bar()
      .getAllByRole("button")
      .map((one) => one.getAttribute("aria-label") ?? one.textContent);
    // The way back stays in its corner, and the line and `Places` stand before it.
    expect(names.map((name) => name?.split(/[ ,]/)[0])).toEqual([
      "Conversations",
      "Recording",
      "Stop",
      "Places",
      "Shrink",
      "Separate",
    ]);
  });

  it("opens the list of places over the river, and the view gives way and comes back as it was", async () => {
    await converse();
    const [on, river] = [slot(), map()];
    (await places()).focus();
    fireEvent.click(await places());
    expect(await screen.findByRole("list", { name: "Places" })).toBeInTheDocument();
    expect(whole()).toHaveAttribute("inert");
    expect(document.querySelector("[data-covered]")).toBeNull();
    await waitFor(() => expect(shown()).toBe(false));
    expect(ownBack()).toHaveTextContent("Back to Companion");
    // Whatever moves in the page meanwhile does not bring it over the list.
    const from = placed();
    act(() => void window.dispatchEvent(new Event("resize")));
    menuChord();
    menuChord();
    await settle();
    expect(saidSince(from)).not.toContain(true);

    press("Escape");
    expect(list()).toBeNull();
    await waitFor(() => expect(shown()).toBe(true));
    expect(whole()).not.toHaveAttribute("inert");
    expect(slot()).toBe(on);
    expect(map()).toBe(river);
    expect(inside.loads()).toBe(1);
    expect(view()).toBe(COMPANION_VIEW);
    await waitFor(() => expect(whole()).toContainElement(document.activeElement as HTMLElement));
  });

  it("leads by a row to a view and to a stone, and back again without loading anything", async () => {
    await converse();
    fireEvent.click(await places());
    const rows = () => within(list() as HTMLElement);
    await screen.findByRole("list", { name: "Places" });
    fireEvent.click(rows().getByRole("button", { name: /^Files/ }));
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
    expect(list()).toBeNull();
    await waitFor(() => expect(shown()).toBe(false));
    act(() => primaryViewStore.setState({ view: COMPANION_VIEW }));
    await waitFor(() => expect(shown()).toBe(true));
    fireEvent.click(await places());
    await screen.findByRole("list", { name: "Places" });
    fireEvent.click(rows().getByRole("button", { name: /^Devices/ }));
    await waitFor(() => expect(standsOn()).toBe("devices"));
    expect(view()).toBe(RIVER_VIEW);
    expect(document.querySelector("[data-whole]")).toBeNull();
    await settle();
    expect(shown()).toBe(false);
    expect(inside.loads()).toBe(1);
  });

  it("gives the view its new width at once as the menu comes and goes, and hides it for no moment", async () => {
    await converse();
    const [on, from] = [slot(), placed()];
    menuChord();
    await waitFor(() => expect(inside.place()).toMatchObject({ x: RAIL + LIST }));
    expect(inside.place()).toMatchObject({ width: WIDE - RAIL - LIST, shown: true });
    expect(sideMenu()).toHaveClass("w-12");
    menuChord();
    await waitFor(() => expect(inside.place()).toMatchObject({ x: LIST, width: WIDE - LIST }));
    expect(saidSince(from)).toEqual([true, true]);
    expect(slot()).toBe(on);
    expect(inside.loads()).toBe(1);
  });
});

describe("the conversation on its stone and in the whole window", () => {
  it("has one slot that speaks, whichever of the two it stands in", async () => {
    await converse("stone", { also: [PLACE] });
    expect(companionInsideStore.getState().onStone).toBe(true);
    await waitFor(() => expect(inside.place()).toMatchObject({ x: STONE.x, shown: true }));
    const river = map();
    fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    await waitFor(() => expect(inside.place()).toMatchObject({ x: LIST, shown: true }));
    // The stone lies covered under it, and says nothing any more, whatever moves around it.
    expect(document.querySelectorAll("[data-slot='companion-inside']")).toHaveLength(1);
    const from = placed();
    act(() => void window.dispatchEvent(new Event("resize")));
    act(() => void document.querySelector(".journey-plane")?.setAttribute("style", "left:1px"));
    await settle();
    expect(saidSince(from)).not.toContain(false);
    expect(shown()).toBe(true);

    act(() => shrinkCompanion());
    await waitFor(() => expect(inside.place()).toMatchObject({ x: STONE.x, shown: true }));
    expect(map()).toBe(river);
    expect(standsOn()).toBe("conversation");
    expect(inside.loads()).toBe(1);
  });

  it("is seen in the whole window though its list of links was left open on the stone, and on the stone again", async () => {
    await converse("stone", { also: [PLACE] });
    await waitFor(() => expect(inside.place()).toMatchObject({ x: STONE.x, shown: true }));
    fireEvent.click(screen.getByRole("button", { name: "1 link" }));
    await waitFor(() => expect(shown()).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    await waitFor(() => expect(inside.place()).toMatchObject({ x: LIST, shown: true }));
    await settle();
    expect(shown()).toBe(true);
    // They went on to the conversation: it stands there when they are back, and not the list over it.
    act(() => shrinkCompanion());
    await waitFor(() => expect(inside.place()).toMatchObject({ x: STONE.x, shown: true }));
  });

  /** From its stone to the whole window by the button, by whatever else opens it there, and there from the first. */
  const IN: Record<string, () => Promise<unknown>> = {
    "Full screen on its stone": async () => {
      await converse("stone", { also: [PLACE] });
      fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    },
    // The menu's entry, a notice, a row of `Places` in full screen.
    "another way than the stone's button": async () => {
      await converse("stone", { also: [PLACE] });
      act(() => showCompanion());
    },
    "a way that never led over a stone": () => converse("here", { also: [PLACE] }),
  };
  const flag = async () => {
    press("1", { altKey: true });
    await waitFor(() => expect(standsOn()).toBe("recordings"));
  };
  /** Out of it, and on to another stone where the way out led to the map alone. */
  const OUT: Record<string, () => Promise<unknown>> = {
    Shrink: async () => {
      fireEvent.click(bar().getByRole("button", { name: /^Shrink to/ }));
      await waitFor(() => expect(view()).toBe(RIVER_VIEW));
      await flag();
    },
    "River in the menu or the palette": async () => {
      act(() => primaryViewStore.getState().setView(RIVER_VIEW));
      await flag();
    },
    // To where it says: the step before the stone, or the river where there is none.
    "the arrow beside the search": async () => {
      press("k", { altKey: true });
      await waitFor(() => expect(whole()).toHaveAttribute("inert"));
      fireEvent.click(back());
      await waitFor(() => expect(view()).toBe(RIVER_VIEW));
      // In the bar, which is still unfolded, the key would be a letter.
      press("Escape");
      await flag();
    },
    "the key of a flag": flag,
    "another view": async () => {
      act(() => primaryViewStore.getState().setView("files"));
      await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
    },
  };
  it.each(
    Object.keys(IN).flatMap((into) =>
      Object.keys(OUT).map((out) => {
        // On the map the person saw it on its stone again, if one lay there; from anywhere else it is where they left it.
        const saw =
          into !== "a way that never led over a stone" &&
          ["Shrink", "River in the menu or the palette"].includes(out);
        return [into, out, saw ? "its stone" : "the whole window"] as const;
      }),
    ),
  )("in by %s, out by %s: its flag leads to %s", async (into, out, where) => {
    await IN[into]();
    await waitFor(() => expect(view()).toBe(COMPANION_VIEW));
    await waitFor(() => expect(inside.place()).toMatchObject({ x: LIST, shown: true }));
    await OUT[out]();
    // The feeds say how large the map is, and there are none here.
    act(() => riverMeasured({ width: WIDE, height: 900 }));
    // What a press on the flag does (`places/companion.tsx`).
    act(() => returnToCompanion());
    if (where === "its stone") {
      await waitFor(() => expect(standsOn()).toBe("conversation"));
      expect(view()).toBe(RIVER_VIEW);
    } else await waitFor(() => expect(view()).toBe(COMPANION_VIEW));
    const at = where === "its stone" ? STONE.x : LIST;
    await waitFor(() => expect(inside.place()).toMatchObject({ x: at, shown: true }));
    expect(inside.loads()).toBe(1);
  });

  it("comes back to the stone by its flag also after it was put away there", async () => {
    await converse("stone", { also: [PLACE] });
    fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    await waitFor(() => expect(inside.place()).toMatchObject({ x: LIST, shown: true }));
    fireEvent.click(bar().getByRole("button", { name: /^Shrink to stone/ }));
    await waitFor(() => expect(inside.place()).toMatchObject({ x: STONE.x, shown: true }));
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await waitFor(() => expect(standsOn()).toBeNull());
    await waitFor(() => expect(shown()).toBe(false));
    act(() => riverMeasured({ width: WIDE, height: 900 }));
    act(() => returnToCompanion());
    await waitFor(() => expect(standsOn()).toBe("conversation"));
    expect(inside.loads()).toBe(1);
  });

  it("shrinks to Chats once the River has gone, says so, and is not pulled out of them when it comes again", async () => {
    await converse("stone", { also: [PLACE] });
    fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    await waitFor(() => expect(view()).toBe(COMPANION_VIEW));
    const { registry, applyRegistry } = shellRegistryStore.getState();
    const whole = registry as ShellRegistryVm;
    act(() => applyRegistry(whole));
    act(() =>
      applyRegistry({ ...whole, views: whole.views.filter(({ id }) => id !== RIVER_VIEW) }),
    );
    fireEvent.click(bar().getByRole("button", { name: /^Shrink to Chats/ }));
    expect(view()).toBe("inbox");
    act(() => applyRegistry(whole));
    await settle();
    expect(view()).toBe("inbox");
  });

  it("is seen when it opens while the River's search is unfolded, as by a press on a notice", async () => {
    await converse();
    act(() => shrinkCompanion());
    await waitFor(() => expect(view()).toBe(RIVER_VIEW));
    const field = document.querySelector<HTMLElement>(".journey-search input") as HTMLElement;
    fireEvent.click(field);
    act(() => field.focus());
    await waitFor(() =>
      expect(document.querySelector(".journey-topline")).toHaveAttribute("data-search", "open"),
    );
    const { id, machine } = threads[1];
    await act(async () => {
      await openCompanion(
        { threadId: id, environmentId: machine.environmentId },
        { where: "here" },
      );
    });
    await waitFor(() => expect(whole()).not.toHaveAttribute("inert"));
    await waitFor(() => expect(shown()).toBe(true));
    expect(document.querySelector(".journey-topline")).not.toHaveAttribute("data-search");
  });

  it("is no step of Back: the arrow of the river leads where it led before", async () => {
    await converse();
    act(() => shrinkCompanion());
    expect(view()).toBe(RIVER_VIEW);
    await settle();
    const back = document.querySelector<HTMLElement>(".journey-visits .journey-visit");
    expect(back?.getAttribute("aria-label") ?? "").not.toContain("Companion");
  });
});

describe("without the menu's entry", () => {
  it("the companion is followed all the same, and stands in Places", async () => {
    // Nobody has asked yet whether it is switched on: the menu's entry did.
    resetCompanionForTest();
    const companion = companionFake("on", Date.now(), manyThreads(Date.now()));
    const asked: string[] = [];
    drawShell({
      can: { companionInside: true },
      drives: {
        answer: (operation, input) => {
          if (!operation.startsWith("companion.")) return undefined;
          asked.push(operation);
          return companion.call(operation, input);
        },
      },
    });
    await mapStands();
    expect(sideMenu()).toBeNull();
    await waitFor(() => expect(companionStore.getState().active).not.toBeNull());
    // Not read once only: it waits for what changes.
    await waitFor(() => expect(asked).toContain("companion.next"));
    fireEvent.click(document.getElementById("journey-places") as HTMLElement);
    const all = within(await screen.findByRole("list", { name: "Places" }));
    expect(all.getByRole("button", { name: /^Companion/ })).toBeInTheDocument();
  });
});

describe("whatever becomes of the map", () => {
  it("leaves the conversation as it is when the map fails under it, and brings the menu", async () => {
    await converse();
    const [on, from] = [slot(), placed()];
    act(() => riverFailureStore.getState().setFailed(true));
    expect(sideMenu()).toBeInTheDocument();
    expect(map()).toBeNull();
    expect(slot()).toBe(on);
    await waitFor(() => expect(inside.place()).toMatchObject({ x: RAIL + LIST, shown: true }));
    expect(saidSince(from)).not.toContain(false);
    // Nothing would come of it: there is no river under it.
    expect(bar().queryByRole("button", { name: /^Places/ })).toBeNull();
    act(() => riverFailureStore.getState().setFailed(false));
    expect(sideMenu()).toBeNull();
    expect(await places()).toBeVisible();
    expect(slot()).toBe(on);
    expect(inside.loads()).toBe(1);
  });

  it("has its rail where the home hides the River", async () => {
    await converse("here", { hides: ["journey"] });
    expect(sideMenu()).toHaveClass("w-12");
    expect(bar().queryByRole("button", { name: /^Places/ })).toBeNull();
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: [] })));
    expect(await places()).toBeVisible();
    expect(sideMenu()).toBeNull();
  });
});

describe("the keys of the conversation without the rail", () => {
  it("goes round by F6 between the list and the client, and from nowhere into the list", async () => {
    await converse();
    act(() => inside.leave());
    const listed = await screen.findByRole("navigation", { name: "Conversations" });
    await waitFor(() => expect(listed).toContainElement(document.activeElement as HTMLElement));
    press("F6");
    // The client has it once no key is down any more.
    fireEvent.keyUp(window, { key: "F6", code: "F6" });
    await waitFor(() => expect(inside.focused()).toBe(true));
    act(() => inside.leave({ back: true }));
    await waitFor(() => expect(listed).toContainElement(document.activeElement as HTMLElement));
  });

  it("unfolds the River's search over it, and Escape leads back; under it the conversation hears none of its keys", async () => {
    await converse();
    const conversations = bar().getByRole("button", { name: "Conversations" });
    conversations.focus();
    press("k", { altKey: true });
    await waitFor(() => expect(whole()).toHaveAttribute("inert"));
    const field = document.querySelector<HTMLElement>(".journey-search input") as HTMLElement;
    await waitFor(() => expect(field).toHaveFocus());
    await waitFor(() => expect(shown()).toBe(false));
    press("Escape");
    await waitFor(() => expect(whole()).not.toHaveAttribute("inert"));
    await waitFor(() => expect(conversations).toHaveFocus());
    await waitFor(() => expect(shown()).toBe(true));

    const { folded } = companionInsideStore.getState();
    fireEvent.click(await places());
    await screen.findByRole("list", { name: "Places" });
    options().focus();
    press("b", { altKey: true });
    expect(companionInsideStore.getState().folded).toBe(folded);
  });

  it("leads back by the arrow beside the search to where that says, over the conversation too", async () => {
    drawConversing();
    await mapStands();
    fireEvent.click(await screen.findByRole("button", { name: "Enter Notes" }));
    await screen.findByRole("list", { name: "Notes entries" });
    await openHere();
    press("k", { altKey: true });
    await waitFor(() => expect(whole()).toHaveAttribute("inert"));
    expect(back()).toHaveAccessibleName(/^Back to All drives/);
    fireEvent.click(back());
    await mapStands();
    expect(view()).toBe(RIVER_VIEW);
    expect(crumbs()).toEqual(["All drives"]);

    // With nothing behind it is the river, and it is that.
    cleanup();
    await converse();
    press("k", { altKey: true });
    await waitFor(() => expect(whole()).toHaveAttribute("inert"));
    expect(back()).toHaveAccessibleName(/^Back to river/i);
    fireEvent.click(back());
    await waitFor(() => expect(view()).toBe(RIVER_VIEW));
  });

  it.each([
    ["the conversation", async () => void (await converse())],
    [
      "Files in full screen",
      async () => {
        drawConversing({ view: "files" });
        await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
        fireEvent.click(await screen.findByRole("button", { name: /^Full screen/ }));
        await waitFor(() => expect(document.querySelector("[data-covered]")).not.toBeNull());
      },
    ],
  ])("gives the keyboard back to the side menu beside %s, where the search was unfolded from there", async (_, stand) => {
    sideMenuKept(true);
    await stand();
    const row = within(sideMenu() as HTMLElement).getByRole("button", { name: "Settings" });
    row.focus();
    press("k", { altKey: true });
    const field = () => document.querySelector(".journey-search input");
    await waitFor(() => expect(field()).toHaveFocus());
    press("Escape");
    await waitFor(() => expect(row).toHaveFocus());
    // Nor does the view take it once it is in reach again.
    await settle(200);
    expect(row).toHaveFocus();
  });

  it("takes the focus back when the list goes by a second press on the map's own Places, which lies covered then", async () => {
    await converse();
    fireEvent.click(await places());
    await screen.findByRole("list", { name: "Places" });
    const own = document.getElementById("journey-places") as HTMLElement;
    own.focus();
    fireEvent.click(own);
    await waitFor(() => expect(whole()).not.toHaveAttribute("inert"));
    await waitFor(() => expect(whole()).toContainElement(document.activeElement as HTMLElement));
  });

  it("leads to a flag by its key, as from any view in full screen", async () => {
    await converse();
    press("1", { altKey: true });
    await waitFor(() => expect(view()).toBe(RIVER_VIEW));
    await waitFor(() => expect(standsOn()).toBe("recordings"));
  });
});

describe("a dialog that was left standing on the map", () => {
  /** With a word written in it, and the conversation over it as by a press on a notice. */
  const left = async () => {
    drawConversing();
    await mapStands();
    fireEvent.click(screen.getByRole("button", { name: "New folder in All drives" }));
    const dialog = await screen.findByRole("dialog");
    const field = within(dialog).getByRole("textbox");
    fireEvent.change(field, { target: { value: "Half a name" } });
    await openHere();
    return { dialog, field };
  };

  it("hears no Escape of the conversation's, and keeps what was typed in it", async () => {
    const { dialog, field } = await left();
    bar().getByRole("button", { name: "Conversations" }).focus();
    press("Escape");
    await settle();
    expect(dialog).toBeInTheDocument();
    expect(field).toHaveValue("Half a name");
    // In sight again the key is its own.
    act(() => shrinkCompanion());
    await waitFor(() => expect(view()).toBe(RIVER_VIEW));
    press("Escape");
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
  });

  it.each([
    ["Places", async () => void fireEvent.click(await places())],
    ["the search", async () => void press("k", { altKey: true })],
    ["the key of a flag", async () => void press("1", { altKey: true })],
  ])("is led to by %s, and nothing opens over it or under it", async (_, ask) => {
    const { dialog, field } = await left();
    expect(dialog.closest("[data-covered]")).not.toBeNull();
    bar().getByRole("button", { name: "Conversations" }).focus();
    await ask();
    await waitFor(() => expect(view()).toBe(RIVER_VIEW));
    await settle();
    expect(list()).toBeNull();
    expect(document.querySelector(".journey-topline")).not.toHaveAttribute("data-search");
    expect(standsOn()).toBeNull();
    expect(dialog).toBeInTheDocument();
    expect(field).toHaveValue("Half a name");
    expect(dialog).toContainElement(document.activeElement as HTMLElement);
    expect(shown()).toBe(false);
  });
});

describe("a notice beside the conversation", () => {
  it("stands in the list's column, which begins at the window's edge without the rail", async () => {
    primaryViewStore.setState({ view: COMPANION_VIEW });
    companionInsideStore.setState({ main: true });
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, companionInside: true },
      hydrated: true,
    });
    render(<AppToaster />);
    act(() => void toast("Settled."));
    const toaster = await waitFor(() => {
      const one = document.querySelector<HTMLElement>("[data-sonner-toaster]");
      expect(one).not.toBeNull();
      return one as HTMLElement;
    });
    const left = () => Number.parseFloat(toaster.style.getPropertyValue("--offset-left"));
    const wide = () => Number.parseFloat(toaster.style.getPropertyValue("--width"));
    expect(left() + wide()).toBeLessThanOrEqual(LIST);
    act(() => sideMenuStore.setState({ stands: true }));
    expect(left()).toBe(RAIL + 12);
  });
});
