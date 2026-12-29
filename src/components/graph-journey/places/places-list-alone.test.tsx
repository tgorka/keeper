/** While the list of all places stands, every key, press and gesture is the list's or nobody's (all-in-river E04-REQ-01). */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AgentsWindow } from "@/components/agents/agents-window";
import { INBOX_DROP } from "@/components/graph-journey/inbox-drop-later";
import { WATER_INSPECTOR } from "@/components/graph-journey/pressed";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import { TooltipProvider } from "@/components/ui/tooltip";
import type * as Ipc from "@/lib/ipc/client";
import type { AgentSessionsBatch } from "@/lib/ipc/client";
import { chooseRoomSize } from "@/lib/room/rooms";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { itsTurn } from "@/test/letter-turn";
import { button, list, onAWideMap, openList, press, row, standsOn } from "@/test/places-list-rig";
import { goToView, innerStep, inTheShell, roomBox } from "@/test/river-in-the-shell-rig";
import { back, crumbs, forward, goTo, river, settle } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

const agents = vi.hoisted(() => ({
  list: null as ((batch: AgentSessionsBatch) => void) | null,
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof Ipc>()),
  agentsSessionsSubscribe: async (told: (batch: AgentSessionsBatch) => void) => {
    agents.list = told;
    return "list";
  },
  agentsSessionsUnsubscribe: async () => {},
  agentsChoices: async () => [
    {
      agentActor: "assistant",
      agentName: "Assistant",
      agentMark: "A",
      databases: ["alpha"],
      database: "alpha",
      ask: true,
    },
  ],
}));

onAWideMap();
beforeEach(() => resetLeafDraftsForTest());

const words = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Words" });
const options = () => screen.getByRole("button", { name: /^Options/ });
const letGo = () => act(() => (document.activeElement as HTMLElement).blur());
/** The same with the focus nowhere, and from the bar. */
const nowhere = (go: () => unknown) => () => {
  letGo();
  return go();
};
const fromBar = (go: () => unknown) => () => {
  options().focus();
  return go();
};
const mouse = (which: number) =>
  fireEvent.mouseUp(document.activeElement ?? document.body, { button: which });
const altLeft = () => press("ArrowLeft", { altKey: true });
const openOver = async (full: boolean) => {
  fireEvent.click(
    full
      ? await within(roomBox() as HTMLElement).findByRole("button", { name: /^Places/ })
      : button(),
  );
  await screen.findByRole("list", { name: "Places" });
  await waitFor(() => expect(list()?.contains(document.activeElement)).toBe(true));
};

/** In a folder, so that there is something to go back from. */
const inNotes = async () => {
  fireEvent.click(document.querySelector(`[data-row="${RIVER_IDS.notes}"]`) as HTMLElement);
  await screen.findByRole("list", { name: "Notes entries" });
};

/** Down to the folder of a file, and its row. */
const toFile = async (): Promise<HTMLElement> => {
  for (const id of [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.y2026]) {
    const folder = await waitFor(() => {
      const el = document.querySelector<HTMLElement>(`.journey-face [data-row="${id}"]`);
      if (el === null) throw new Error("not listed yet");
      return el;
    });
    fireEvent.click(folder);
    await waitFor(() => expect(river().dataset.stone).toBe(id));
  }
  return waitFor(() => {
    const el = document.querySelector<HTMLElement>(
      `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
    );
    if (el === null) throw new Error("not listed yet");
    return el;
  });
};

/** Every way back and out, from wherever somebody may be while the list stands. */
const WAYS: [string, () => unknown][] = [
  ["Alt ← from a row", altLeft],
  ["[ from a row", () => press("[")],
  ["the mouse's Back over a row", () => mouse(3)],
  ["Alt ← with the focus nowhere", nowhere(() => altLeft())],
  ["[ with the focus nowhere", nowhere(() => press("["))],
  ["the mouse's Back with the focus nowhere", nowhere(() => mouse(3))],
  ["Alt ← from the bar", fromBar(() => altLeft())],
  ["[ from the bar", fromBar(() => press("["))],
  ["the Back arrow", () => fireEvent.click(back())],
  ["Escape from a row", () => press("Escape")],
  ["Escape with the focus nowhere", nowhere(() => press("Escape"))],
  ["Escape from the bar", fromBar(() => press("Escape"))],
  [
    "Escape, once Options has closed by its own",
    async () => {
      fireEvent.click(options());
      const menu = await screen.findByRole("menu");
      fireEvent.keyDown(within(menu).getAllByRole("menuitem")[0], { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      expect(list()).not.toBeNull();
      options().focus();
      press("Escape");
    },
  ],
];

describe.each([
  ["on the stone", false],
  ["in full screen", true],
])("over a view %s", (_, full) => {
  it.each(WAYS)("%s closes the list and does nothing else", async (_, go) => {
    await inTheShell();
    goTo("Recordings");
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    act(() => chooseRoomSize("files", full));
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    words().focus();
    words().setSelectionRange(11, 11);
    // The pointer was in it last: a room would own the keys that are aimed at nothing.
    fireEvent.pointerMove(words());
    const step = vi.fn(() => true);
    innerStep.take = step;
    const field = words();
    await openOver(full);
    await go();
    expect(list()).toBeNull();
    await waitFor(() => expect(field).toHaveFocus());
    await settle();
    expect(step).not.toHaveBeenCalled();
    expect(roomBox()?.dataset).toMatchObject({ room: "files", size: full ? "full" : "stone" });
    expect(field.selectionStart).toBe(11);
    // The next one is the view's again.
    act(() => field.blur());
    altLeft();
    expect(step).toHaveBeenCalledOnce();
  });
});

describe("over the map", () => {
  it.each(WAYS)("%s closes the list, and nobody has gone anywhere", async (_, go) => {
    await inTheShell();
    await inNotes();
    goTo("Recordings");
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    const steps = [back().title, forward().title];
    const stone = river().querySelector<HTMLElement>("[data-focus-home]") as HTMLElement;
    stone.focus();
    await openList();
    await go();
    expect(list()).toBeNull();
    expect(stone).toHaveFocus();
    expect(standsOn()).toBe("recordings");
    expect([back().title, forward().title]).toEqual(steps);
  });
});

describe("the Back arrow while the list stands", () => {
  it("says where it leads, as the list's own button does", async () => {
    await inTheShell();
    expect(back()).toBeDisabled();
    await openList();
    expect(back()).toBeEnabled();
    expect(back()).toHaveAccessibleName("Back to river");
    press("Escape");
    expect(back()).toBeDisabled();
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    await openOver(false);
    expect(back()).toHaveAccessibleName("Back to Files");
    expect(screen.getAllByRole("button", { name: "Back to Files" })).toHaveLength(2);
  });
});

describe("over a file on the stone", () => {
  const openFile = async () => {
    await inTheShell({
      more: { LeafViewer: () => <textarea aria-label="The page" defaultValue="a page" /> },
    });
    const file = await toFile();
    fireEvent.click(file);
    fireEvent.doubleClick(file);
    return screen.findByRole<HTMLTextAreaElement>("textbox", { name: "The page" });
  };

  it.each(WAYS)("%s closes the list, and the file stays open with its cursor", async (_, go) => {
    const page = await openFile();
    page.focus();
    page.setSelectionRange(3, 3);
    fireEvent.pointerMove(page);
    await openList();
    await go();
    expect(list()).toBeNull();
    await waitFor(() => expect(page).toHaveFocus());
    await settle();
    expect(page.isConnected).toBe(true);
    expect(page.selectionStart).toBe(3);
    expect(document.querySelector(".journey-file-box")).not.toHaveAttribute("data-hidden");
  });
});

describe("over New session in Agents", () => {
  it.each([
    ["Alt ←", altLeft],
    ["the mouse's Back", () => mouse(3)],
    ["the Back arrow", () => fireEvent.click(back())],
    ["Escape from the bar", fromBar(() => press("Escape"))],
  ])("%s keeps the first message that is being written", async (_, go) => {
    await inTheShell({
      panes: {
        agents: (
          <TooltipProvider>
            <AgentsWindow />
          </TooltipProvider>
        ),
      },
    });
    // Begun before, for an agent that was chosen: the words come back into the field.
    agentSessionsStore.setState({
      newDraft: { agentActor: "assistant", database: "alpha", body: "Read the" },
    });
    goToView("agents");
    fireEvent.click(await screen.findByRole("button", { name: "New session" }));
    // It can be written in once the agents that can be asked have been read.
    const message = await waitFor(() => {
      const el = roomBox()?.querySelector<HTMLTextAreaElement>("textarea:enabled");
      if (el == null) throw new Error("no field yet");
      return el;
    });
    message.focus();
    expect(message).toHaveFocus();
    fireEvent.change(message, { target: { value: "Read the harbor notes and" } });
    expect(agentSessionsStore.getState().newDraft?.body).toBe("Read the harbor notes and");
    await openOver(false);
    go();
    expect(list()).toBeNull();
    await settle();
    expect(agentSessionsStore.getState().creating).toBe(true);
    expect(agentSessionsStore.getState().newDraft?.body).toBe("Read the harbor notes and");
    expect(message.isConnected).toBe(true);
    await waitFor(() => expect(message).toHaveFocus());
    act(() => agentSessionsStore.setState({ creating: false, newDraft: null }));
  });
});

describe("nobody's while it stands", () => {
  const NOBODYS: [string, () => unknown][] = [
    ["Alt → from a row", () => press("ArrowRight", { altKey: true })],
    ["the mouse's Forward", () => mouse(4)],
    ["Alt → with the focus nowhere", nowhere(() => press("ArrowRight", { altKey: true }))],
    ["] from the bar", fromBar(() => press("]"))],
    ["Home from the bar", fromBar(() => press("Home"))],
    ["p from the bar", fromBar(() => press("p"))],
    ["p with the focus nowhere", nowhere(() => press("p"))],
    ["i from the bar", fromBar(() => press("i"))],
    ["l from the bar", fromBar(() => press("l"))],
    ["a menu asked for on a row", () => fireEvent.contextMenu(document.activeElement as Element)],
  ];
  it.each(NOBODYS)("%s", async (_, act_) => {
    const { port } = await inTheShell();
    await inNotes();
    goTo("Recordings");
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    fireEvent.click(back());
    await waitFor(() => expect(standsOn()).toBeNull());
    const view = document.querySelector<HTMLElement>(".journey-view") as HTMLElement;
    const light = view.dataset.light;
    const at = [crumbs(), forward().title];
    await openList();
    await act_();
    await itsTurn();
    await settle();
    expect(list()).not.toBeNull();
    expect(standsOn()).toBeNull();
    expect([crumbs(), forward().title]).toEqual(at);
    expect(port.changes).toEqual([]);
    expect(view.dataset.light).toBe(light);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(document.querySelector(".journey-water-inspector")).toBeNull();
  });

  it("leaves what is written beside it to whoever writes, and Escape there closes the list alone", async () => {
    await inTheShell();
    await openList();
    const field = document.createElement("textarea");
    field.value = "beside";
    document.querySelector(".journey-map")?.append(field);
    field.focus();
    expect(fireEvent.keyDown(field, { key: "[" })).toBe(true);
    expect(fireEvent.keyDown(field, { key: "ArrowLeft", altKey: true })).toBe(true);
    expect(list()).not.toBeNull();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(list()).toBeNull();
    expect(field).toHaveFocus();
    field.remove();
  });

  it("takes the stone under it out of reach, and gives it back as it was", async () => {
    await inTheShell();
    await openList();
    expect(river()).toHaveAttribute("inert");
    press("Escape");
    expect(river()).not.toHaveAttribute("inert");
  });

  it("lets a press on the rock or the water let go of nothing on the stone under it", async () => {
    await inTheShell();
    const file = await toFile();
    // The inspector comes with a chosen row: while it is on its way, Escape would take that press back.
    await WATER_INSPECTOR.load();
    fireEvent.click(file);
    const chosen = () => document.querySelector('.journey-face [aria-current="true"]')?.textContent;
    await waitFor(() => expect(chosen()).toBe(file.textContent));
    await openList();
    // The rock is out of reach, so a press on it falls to what is behind it.
    fireEvent.click(document.querySelector(".journey-plane") as HTMLElement);
    press("Escape");
    await settle();
    expect(chosen()).toBe(file.textContent);
    // Without the list it is what lets go of a row.
    fireEvent.click(document.querySelector(".journey-plane") as HTMLElement);
    await waitFor(() => expect(chosen()).toBeUndefined());
  });

  it("goes when a flag leads to the very place it stands over", async () => {
    await inTheShell();
    goTo("Recordings");
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    await openList();
    goTo("Recordings");
    expect(list()).toBeNull();
    // And by its chord.
    await openList();
    const slot = [...document.querySelectorAll<HTMLElement>("[data-place-flag]")].find((flag) =>
      /Recordings/.test(flag.getAttribute("aria-label") ?? ""),
    )?.dataset.placeFlag;
    const digit = `${Number(slot) + 1}`;
    press(digit, { altKey: true, code: `Digit${digit}` });
    expect(list()).toBeNull();
    // As the menu's row of the view that stands.
    const menu = document.createElement("button");
    menu.setAttribute("aria-current", "page");
    document.body.append(menu);
    await openList();
    fireEvent.click(menu);
    expect(list()).toBeNull();
    menu.remove();
    await settle();
    expect(standsOn()).toBe("recordings");
  });

  it("still leads by the flags' chords, which are in sight", async () => {
    await inTheShell();
    await openList();
    press("2", { altKey: true, code: "Digit2" });
    await waitFor(() => expect(standsOn()).not.toBeNull());
    expect(list()).toBeNull();
  });
});

describe("what else hears the window", () => {
  it("neither opens nor folds the conversation beside it, which would be about what nobody sees", async () => {
    const Panel = () => <aside aria-label="Conversation" />;
    await inTheShell({
      more: {
        talk: { panel: async () => Panel, dictates: () => false },
        commands: {
          pinnedCompanion: () => ({ label: "Nixi", threadId: "t", environmentId: null }),
        },
      },
      places: [
        ...placesFixture(0),
        { ...placesFixture(0)[3], id: "companion", title: "Companion" },
      ],
    });
    const chord = () =>
      fireEvent.keyDown(document.body, { key: "\\", code: "Backslash", altKey: true });
    const panel = () => screen.queryByRole("complementary", { name: "Conversation" });
    // It comes after the map: until then nobody would hear the chord.
    await screen.findByRole("button", { name: "Ask Nixi" });
    await openList();
    chord();
    await settle(200);
    expect(panel()).toBeNull();
    press("Escape");
    chord();
    await waitFor(() => expect(panel()).not.toBeNull());
  });

  it("takes no file that is dropped and no address that is pasted, for they would go into what is under it", async () => {
    let drop: Parameters<NonNullable<NonNullable<JourneyShell["files"]>["onFileDrop"]>>[0] =
      () => {};
    const files = {
      rename: vi.fn(),
      deletePlan: vi.fn(),
      delete: vi.fn(),
      onFileDrop: async (hear: typeof drop) => {
        drop = hear;
        return () => {};
      },
    } as unknown as JourneyShell["files"];
    await inTheShell({ more: { files } });
    await inNotes();
    await INBOX_DROP.load();
    await settle();
    const stone = river();
    const at = document.elementFromPoint;
    document.elementFromPoint = () => stone;
    const answered = () => document.querySelector('[role="dialog"], [role="alert"]');
    const dropped = () =>
      act(async () => drop({ type: "drop", paths: ["/tmp/a.txt"], position: { x: 9, y: 9 } }));
    const pasted = () => {
      const paste = new Event("paste", { bubbles: true, cancelable: true });
      Object.defineProperty(paste, "clipboardData", {
        value: {
          files: [],
          getData: (type: string) => (type === "text/plain" ? "https://example.org/a" : ""),
        },
      });
      act(() => void document.body.dispatchEvent(paste));
      return paste.defaultPrevented;
    };
    try {
      await openList();
      await dropped();
      expect(pasted()).toBe(false);
      await settle();
      expect(answered()).toBeNull();
      press("Escape");
      await dropped();
      await waitFor(() => expect(answered()).not.toBeNull());
    } finally {
      document.elementFromPoint = at;
    }
  });
});

describe("a list that is scrolled", () => {
  const ROW_PX = 40;
  const some = placesFixture(0);
  /** More than are ever drawn at once. */
  const places = [
    ...some,
    ...Array.from({ length: 30 }, (_, n) => ({ ...some[3], id: `more-${n}`, title: `More ${n}` })),
  ];
  /** 400 px high, in which a row is drawn where the list has laid it. */
  const scrolls = async () => {
    const scroller = () =>
      document.querySelector<HTMLElement>("[data-places-list] .journey-face-scroller");
    const rowsOf = (el: Element) =>
      Number(el.querySelector("[aria-setsize]")?.getAttribute("aria-setsize") ?? 0);
    for (const [name, px] of [
      ["clientHeight", () => 400],
      ["scrollHeight", (el: Element) => rowsOf(el) * ROW_PX],
    ] as const) {
      vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
        if (this === scroller()) return px(this);
        return name === "clientHeight" && this.classList.contains("journey-plane") ? 900 : 0;
      });
    }
    const measured = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this === scroller()) return new DOMRect(0, 0, 600, 400);
      const index = this.matches("[data-listed]")
        ? this.closest<HTMLElement>("[data-index]")?.dataset.index
        : undefined;
      if (index === undefined) return measured.call(this);
      return new DOMRect(0, Number(index) * ROW_PX - (scroller()?.scrollTop ?? 0), 600, ROW_PX);
    });
    const { port } = await inTheShell({ places });
    await openList();
    // It is drawn before its first row has the focus, and nobody scrolls in between.
    await waitFor(() => expect(list()?.contains(document.activeElement)).toBe(true));
    const total = Number(
      document.activeElement?.closest("[aria-setsize]")?.getAttribute("aria-setsize"),
    );
    const to = (rows: number) => {
      const el = scroller() as HTMLElement;
      act(() => {
        el.scrollTop = rows * ROW_PX;
        fireEvent.scroll(el);
      });
    };
    return { port, to, total };
  };
  const at = () =>
    Number(
      (document.activeElement as HTMLElement).closest<HTMLElement>("[data-index]")?.dataset.index,
    );

  it("has the keyboard still when the row that had it is scrolled away, and its keys go on from what is in view", async () => {
    const { port, to, total } = await scrolls();
    const crumb = crumbs();
    const away = total - 10;
    const root = document.querySelector("[data-places-list]");
    /** Notch by notch, as a wheel does: a reading of the rows in the midst of one keeps the focused row until the next. */
    const scrolledAway = () =>
      waitFor(() => {
        to(away - 1);
        to(away);
        expect(root).toHaveFocus();
      });
    await scrolledAway();
    expect(root).toHaveAccessibleName("Places");
    press("p");
    press("Home");
    await waitFor(() => expect(at()).toBe(0));
    expect(crumbs()).toEqual(crumb);
    expect(port.changes).toEqual([]);
    for (const [key, index] of [
      ["ArrowDown", away],
      ["ArrowUp", total - 1],
      ["End", total - 1],
    ] as const) {
      to(0);
      press("Home");
      await waitFor(() => expect(at()).toBe(0));
      await scrolledAway();
      press(key);
      await waitFor(() => expect(at()).toBe(index));
    }
    to(0);
    press("Home");
    await scrolledAway();
    act(() => void vi.spyOn(performance, "now").mockReturnValue(performance.now() + 5_000));
    press("a");
    await waitFor(() => expect(row(/^Archive/)).toHaveFocus());
  });

  it("is entered at its first row in view from the line under it", async () => {
    const { to } = await scrolls();
    const line = document.querySelector<HTMLElement>(
      "[data-places-list] .journey-face-more",
    ) as HTMLElement;
    line.focus();
    fireEvent.click(line);
    to(3);
    line.focus();
    press("ArrowDown");
    await waitFor(() => expect(at()).toBe(3));
    line.focus();
    press("ArrowUp");
    await waitFor(() => expect(at()).toBe(12));
  });
});
