/**
 * A face a feature draws itself (D-122), on the real map: the wider rock, what gives way to it, the ways
 * off it, what a visit and the kept history hold of it, and real StoneFace + PullConfirm keyboard/focus
 * isolation over the River bank.
 */
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { StoneFace } from "@/components/agents-inside/stone-face";
import {
  REMOVE_RECORDING_CONFIRM,
  RemoveRecordingDialog,
} from "@/components/recordings/remove-recording-dialog";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { resetCoreClientForTest } from "@/lib/core";
import {
  requestPullConfirm,
  resetConversationNeighboursForTest,
  setPendingPulls,
} from "@/lib/places/conversation-neighbours";
import { requestRiverPlace, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import {
  companionInsideStore,
  resetCompanionInsideForTest,
  riverMeasured,
} from "@/lib/stores/companion-inside";
import { platformStore } from "@/lib/stores/platform";
import { itsTurn } from "@/test/letter-turn";
import {
  back,
  crumbs,
  goTo,
  NOTES,
  opened,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import { companionStatus } from "../../../../dev/companion-fixture";
import { insideFake } from "../../../../dev/companion-inside-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { FEATURE_STONE } from "../pressed";
import RiverView from "../river-view";
import type { DrawnFaceProps, HistoryChange, PlaceLink, PlaceVm, ThreadAt } from "./contract";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => {}) }));

// The stone comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => FEATURE_STONE.load());

const linux = platformStore.getState().desktop;
beforeEach(() => {
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
  for (const [name, size] of [
    ["clientWidth", 1368],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
  const kept = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  });
});
afterEach(() => {
  clearMocks();
  platformStore.setState({ desktop: linux });
  resetConversationNeighboursForTest();
  resetCompanionForTest();
  resetCompanionInsideForTest();
  resetRequestedPlaceForTest();
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** What stands on the face: T3 Code goes where it is told, and the face says so. */
let now: ThreadAt;
let given: { kept: ThreadAt | null }[];
function Face({ title, links, note, kept, onKept, onTarget }: DrawnFaceProps) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: as it comes to stand.
  useEffect(() => {
    given.push({ kept });
    onKept(kept ?? now);
  }, []);
  return (
    <div>
      <h3 tabIndex={-1} data-focus-home="">
        {title}
      </h3>
      <p>{`${links.length} neighbours`}</p>
      {note && <p data-testid="forwarded-note">{note}</p>}
      <button type="button" onClick={() => onKept(now)}>
        Goes on
      </button>
      <button type="button" onClick={() => onTarget({ to: "under" })}>
        Put away
      </button>
    </div>
  );
}

const LINK: PlaceLink = {
  id: "saved",
  verb: "Saved in",
  title: "Notes",
  icon: "file",
  target: { to: "node", link: NOTES },
};
const conversation = (draw: PlaceVm["face"]["draw"] = async () => Face): PlaceVm => ({
  id: "conversation",
  title: "Restore map position",
  icon: "agent",
  cloth: "jade",
  folders: [],
  reading: { tone: "quiet", text: "Open" },
  face: { draw, acts: [], rows: [], links: [LINK], empty: "" },
  ties: [],
});
const COMPANION: PlaceVm = {
  ...conversation(),
  id: "companion",
  title: "Companion",
  face: { acts: [], rows: [], links: [], empty: "Nothing." },
};

const A = { environmentId: "env", threadId: "a" };
const B = { environmentId: "env", threadId: "b" };
/** To the stone, and until its face is there; `bare`: this one has none yet. */
const stand = async (bare = false) => {
  act(() => requestRiverPlace("conversation"));
  if (!bare) await screen.findByText("1 neighbours");
  return await screen.findByRole("heading", { name: "Restore map position" });
};

async function map(place = conversation()) {
  now = A;
  given = [];
  rig();
  const kept: HistoryChange[] = [];
  const nothing = { off: false, visits: [] };
  const port = {
    ...placesPort(
      [...placesFixture(0).filter(({ id }) => id !== "companion"), COMPANION, place],
      docFixture(0),
    ),
    history: {
      doc: { get: () => nothing, subscribe: () => () => {} },
      change: async (change: HistoryChange) => void kept.push(change),
    },
  };
  const { view } = await opened({
    port,
    shell: {
      talk: {
        panel: async () => () => <aside className="journey-talk" aria-label="Conversation" />,
        dictates: () => true,
      },
    },
  });
  return { port, kept, view };
}

/** On a wide map the bank shows one of the list's folders, and a button into it. */
const enter = async (name: string) => {
  fireEvent.click(await screen.findByRole("button", { name: `Enter ${name}` }));
  await screen.findByRole("list", { name: `${name} entries` });
};

const box = (selector: string) => {
  const { left, width } = (document.querySelector(selector) as HTMLElement).style;
  return { left: Number.parseFloat(left), width: Number.parseFloat(width) };
};

describe("a question open over what stands on a stone", () => {
  const Asks = () => (
    <AlertDialog defaultOpen>
      <AlertDialogContent>
        <AlertDialogTitle>Remove this recording?</AlertDialogTitle>
        <AlertDialogDescription>It is the only copy.</AlertDialogDescription>
        <AlertDialogCancel>Cancel</AlertDialogCancel>
      </AlertDialogContent>
    </AlertDialog>
  );

  it("keeps its keys to itself: an arrow does not leave the stone, nor take the question away", async () => {
    const place = conversation();
    const face = { crumb: "Find", cancel: () => {}, body: async () => Asks };
    await map({ ...place, face: { ...face, acts: [], rows: [], links: [], empty: "" } });
    act(() => requestRiverPlace("conversation"));
    const question = await screen.findByRole("alertdialog", { name: "Remove this recording?" });
    for (const key of ["ArrowLeft", "ArrowRight", "l", "m"]) fireEvent.keyDown(question, { key });
    await settle();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(document.querySelector('[data-place-stone="conversation"]')).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
  });

  /** What leads back, or to a flag, wherever the person is on the map; and whether a webview may do its own with it. */
  const LEAVES: [string, (on: Element) => boolean, boolean][] = [
    [
      "Alt ←",
      (on) => fireEvent.keyDown(on, { key: "ArrowLeft", code: "ArrowLeft", altKey: true }),
      false,
    ],
    ["the mouse's Back button", (on) => fireEvent.mouseUp(on, { button: 3 }), false],
    ["Alt 1", (on) => fireEvent.keyDown(on, { key: "1", code: "Digit1", altKey: true }), true],
  ];
  it.each(
    LEAVES,
  )("is not taken away by %s while the removal runs, whose refusal is heard", async (_, leave, goesOn) => {
    let refuse = (_raw: unknown) => {};
    mockIPC((command) => {
      if (command === "recording_remove_preview") {
        const plan = { folder: "recordings/2026/Walk", drive: "tgdrive", bytes: 1, files: 1 };
        return { ...plan, durability: "local", notes: [] };
      }
      if (command !== "recording_remove") return null;
      return new Promise((_, no) => {
        refuse = no;
      });
    });
    const Removal = () => (
      <RemoveRecordingDialog sessionId="walk" onClose={() => {}} onRemoved={() => {}} />
    );
    const place = conversation();
    const face = { crumb: "Find", cancel: () => {}, body: async () => Removal };
    await map({ ...place, face: { ...face, acts: [], rows: [], links: [], empty: "" } });
    act(() => requestRiverPlace("conversation"));
    fireEvent.click(await screen.findByRole("button", { name: REMOVE_RECORDING_CONFIRM }));
    const went = leave(screen.getByRole("alertdialog"));
    await settle();
    expect(document.querySelector('[data-place-stone="conversation"]')).not.toBeNull();
    const why = { message: "The drive can only be read.", accountId: null, retriable: false };
    await act(async () => refuse({ code: "internal", ...why }));
    const question = within(screen.getByRole("alertdialog"));
    expect(question.getByRole("alert")).toHaveTextContent("The drive can only be read.");
    expect(went).toBe(goesOn);
  });
});

describe("a stone with a drawn face", () => {
  it("is wider, has its neighbours beside it, no column of the map's and no pin", async () => {
    await map();
    const list = box('[data-place="river"]');
    await stand();
    // The stone's own title has it until the face is there, and the face's after that.
    await waitFor(() => expect(given).toHaveLength(1));
    expect(screen.getByRole("heading", { name: "Restore map position" })).toHaveFocus();
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
    const rock = box('[data-place="river"]');
    expect(rock.width).toBeCloseTo(1368 * 0.65);
    expect(rock.width).toBeGreaterThan(list.width);
    expect(rock.left).toBeCloseTo(171);
    expect(within(river()).getByText("1 neighbours")).toBeInTheDocument();
    expect(river().querySelector(".place-stone-body, .place-stone-pin")).toBeNull();
    expect(screen.queryByRole("button", { name: /^(Pin|Unpin) Restore/ })).toBeNull();
    const neighbour = document.querySelector("[data-place-link]");
    expect(neighbour).toHaveAccessibleName(/Saved in.*Notes/);
    // The river's light is where it was, in reach.
    expect(screen.getByRole("button", { name: /^Change light at the house/ })).toBeEnabled();
  });

  it("answers no P", async () => {
    const { port } = await map();
    const title = await stand();
    fireEvent.keyDown(title, { key: "p" });
    await itsTurn();
    await settle();
    expect(port.changes).toEqual([]);
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
  });

  it("has the map's own conversation give way, which is there again as it was left", async () => {
    await map();
    const panel = () => screen.queryByRole("complementary", { name: "Conversation" });
    fireEvent.click(await screen.findByRole("button", { name: /^Ask / }));
    await waitFor(() => expect(panel()).not.toBeNull());
    await stand();
    expect(panel()).toBeNull();
    expect(screen.queryByRole("button", { name: /^Ask / })).toBeNull();
    // Its key opens nothing over the drawn face either.
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", altKey: true });
    expect(panel()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await waitFor(() => expect(panel()).not.toBeNull());
  });

  it.each([
    ["its own button", () => fireEvent.click(screen.getByRole("button", { name: "Put away" }))],
    [
      "Escape",
      () =>
        fireEvent.keyDown(screen.getByRole("heading", { name: "Restore map position" }), {
          key: "Escape",
        }),
    ],
  ])("is left for the map under it by %s", async (_, leave) => {
    await map();
    await enter("Notes");
    await stand();
    leave();
    await screen.findByRole("list", { name: "Notes entries" });
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });

  it("is left for the map, and not for the feature it was opened from; Back leads there", async () => {
    await map();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await stand();
    expect(back()).toHaveAttribute("title", "Back to Messages");
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await screen.findByRole("list", { name: "All drives entries" });
    await stand();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("brings back with a step what stood there, not what came after it", async () => {
    await map();
    await stand();
    await waitFor(() => expect(given).toHaveLength(1));
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    now = B;
    fireEvent.click(back());
    await waitFor(() => expect(given).toEqual([{ kept: null }, { kept: A }]));
    // What it goes to meanwhile is no step, and is what a later one brings.
    fireEvent.click(screen.getByRole("button", { name: "Goes on" }));
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await waitFor(() => expect(given[2]).toEqual({ kept: B }));
  });

  it("is no line of the kept history, by its title or at all", async () => {
    const { kept } = await map();
    await enter("Notes");
    await stand();
    await settle();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await waitFor(() => expect(JSON.stringify(kept)).toContain("Messages"));
    expect(kept.length).toBeGreaterThan(1);
    expect(JSON.stringify(kept)).not.toMatch(/Restore|"conversation"/);
  });

  it("says so under its title when its face did not come, and tries again", async () => {
    let tries = 0;
    await map(
      conversation(async () => {
        tries += 1;
        if (tries === 1) throw new Error("no chunk");
        return Face;
      }),
    );
    const title = await stand(true);
    expect(title).toHaveFocus();
    fireEvent.click(await within(river()).findByRole("button", { name: "Try again" }));
    expect(await screen.findByText("1 neighbours")).toBeInTheDocument();
  });

  it.each([
    ["deep in a folder", async () => enter("Notes")],
    ["at a feature", async () => goTo("Messages")],
  ])("is come to from another view of keeper's, though the map was left %s", async (_, walk) => {
    const { port, view } = await map();
    await walk();
    await settle();
    view.unmount();
    requestRiverPlace("conversation");
    render(<RiverView shell={shellWith(port)} />);
    expect(await screen.findByText("1 neighbours")).toBeInTheDocument();
    await settle(200);
    expect(screen.getByText("1 neighbours")).toBeInTheDocument();
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
  });

  it("stands again when the map was left on it, and is no second step", async () => {
    const { port, view } = await map();
    await enter("Notes");
    await stand();
    await waitFor(() => expect(given).toHaveLength(1));
    view.unmount();
    requestRiverPlace("conversation");
    render(<RiverView shell={shellWith(port)} />);
    await waitFor(() => expect(given).toHaveLength(2));
    await settle(200);
    expect(back()).toHaveAttribute("title", "Back to Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
  });

  it("stays put away when the person comes back to the map, from wherever", async () => {
    const { port, view } = await map();
    await enter("Notes");
    await stand();
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await screen.findByRole("list", { name: "Notes entries" });
    // To Files, or to the whole window and back: nobody asks for the stone.
    view.unmount();
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "Notes entries" });
    await settle(200);
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(screen.queryByText("1 neighbours")).toBeNull();
  });

  it("is not waited for by a map that was left on it when it has gone meanwhile", async () => {
    const { port, view } = await map();
    await enter("Notes");
    await stand();
    view.unmount();
    port.publish([COMPANION]);
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "Notes entries" });
    act(() => port.publish([COMPANION, conversation()]));
    await settle(200);
    // The next conversation is another one, and does not stand up unasked.
    expect(crumbs()).toEqual(["All drives", "Notes"]);
  });

  it("goes with its place: the map stands again by itself", async () => {
    const { port } = await map();
    await stand();
    act(() => port.publish([COMPANION]));
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("forwards face.note, renders PlaceBank dir=auto and reduced slice while n links lists all, and isolates PullConfirm keys & Escape over real RiverView", async () => {
    const pr42Id = "pr:tgorka/keeper#42";
    const pr41Id = "pr:tgorka/keeper#41";
    const inside = insideFake((event, payload) => void emit(event, payload));
    mockIPC(
      (command, payload) =>
        command in inside.handlers
          ? inside.handlers[command]((payload ?? {}) as Record<string, unknown>)
          : null,
      { shouldMockEvents: true },
    );
    resetCompanionForTest(true);
    companionStore.setState({ status: companionStatus(null) });
    resetCompanionInsideForTest({ main: true });
    capabilitiesStore.setState({
      hydrated: true,
      capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside: true },
    });
    riverMeasured({ width: 1368, height: 910 });
    await inside.handlers.companion_inside_open({ threadId: "t-a" });
    companionInsideStore.setState({
      main: true,
      vm: { state: "ready", place: "inside", threadId: "t-a", environmentId: "env-fixture" },
      opening: null,
    });
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
      { repository: "tgorka/keeper", number: 41 },
    ]);

    const manyLinks: PlaceLink[] = [
      {
        id: pr42Id,
        verb: "Pull request",
        title: "tgorka/keeper #42",
        detail: "Opens github.com",
        icon: "arrow",
        target: { to: "elsewhere", run: () => requestPullConfirm(pr42Id) },
      },
      {
        id: pr41Id,
        verb: "Pull request",
        title: "tgorka/keeper #41",
        detail: "Opens github.com",
        icon: "arrow",
        target: { to: "elsewhere", run: () => requestPullConfirm(pr41Id) },
      },
      LINK,
      ...Array.from({ length: 5 }, (_, i) => ({
        id: `changed:harbor:n-${i + 1}`,
        verb: "Changed",
        title: `file-${i + 1}.ts`,
        detail: "Named",
        icon: "file" as const,
        target: { to: "node" as const, link: NOTES },
      })),
    ];

    const realConversation: PlaceVm = {
      id: "conversation",
      title: "Restore map position",
      icon: "agent",
      cloth: "jade",
      folders: [],
      reading: { tone: "quiet", text: "Open" },
      face: {
        draw: async () => StoneFace,
        acts: [],
        rows: [],
        links: manyLinks,
        empty: "",
        note: "Some links could not be checked.",
      },
      ties: [],
    };

    await map(realConversation);
    // Enter a folder first so Back (`Alt+ArrowLeft` / `[`) has a live destination to test against.
    await enter("Notes");
    act(() => requestRiverPlace("conversation"));
    const stoneBar = await waitFor(() => {
      const el = document.querySelector<HTMLElement>("[data-slot='stone-bar']");
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    expect(back()).toHaveAttribute("title", "Back to Notes");

    // DrawnStone forwards face.note to StoneFace's live status region.
    expect(within(stoneBar).getByRole("status")).toHaveTextContent(
      "Some links could not be checked.",
    );

    // PlaceBank renders dir="auto" and a reduced slice while `8 links` lists every neighbour.
    const bankButtons = [...document.querySelectorAll<HTMLElement>("[data-place-link]")];
    expect(bankButtons.length).toBeGreaterThanOrEqual(2);
    expect(bankButtons.length).toBeLessThan(manyLinks.length);
    for (const btn of bankButtons) {
      expect(btn.querySelector(".journey-title-text")).toHaveAttribute("dir", "auto");
      const li = btn.closest("li");
      const detail = li?.querySelector(".place-link-said");
      if (detail !== null && detail !== undefined) {
        expect(detail).toHaveAttribute("dir", "auto");
      }
    }
    const bank42Btn = document.querySelector<HTMLElement>(
      `[data-place-link="${CSS.escape(pr42Id)}"]`,
    ) as HTMLElement;
    const bank42Li = bank42Btn.closest("li.place-link") as HTMLElement;
    const bank41Btn = document.querySelector<HTMLElement>(
      `[data-place-link="${CSS.escape(pr41Id)}"]`,
    ) as HTMLElement;
    const bank41Li = bank41Btn.closest("li.place-link") as HTMLElement;

    // With the full list open, clicking the bank restores focus to the bank, while clicking the list restores to the list.
    fireEvent.click(within(stoneBar).getByRole("button", { name: "8 links" }));
    expect(document.querySelectorAll("[data-stone-link]")).toHaveLength(manyLinks.length);
    fireEvent.click(bank42Li);
    expect(
      screen.getByRole("alertdialog", { name: "Open pull request in browser?" }),
    ).toBeInTheDocument();
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(bank42Btn).toHaveFocus();

    const list42Btn = document.querySelector<HTMLElement>(
      `.stone-links [data-stone-link="${CSS.escape(pr42Id)}"]`,
    ) as HTMLElement;
    fireEvent.click(list42Btn);
    expect(
      screen.getByRole("alertdialog", { name: "Open pull request in browser?" }),
    ).toBeInTheDocument();
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(list42Btn).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "Back to conversation" }));

    // Clicking the outer <li className="place-link"> for PR #42 opens PullConfirm with Cancel focused.
    fireEvent.click(bank42Li);

    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    const describedIds = dialog.getAttribute("aria-describedby")?.split(" ") ?? [];
    expect(describedIds).toHaveLength(2);
    expect(document.getElementById(describedIds[0])).toHaveTextContent(
      "https://github.com/tgorka/keeper/pull/42",
    );
    expect(document.getElementById(describedIds[1])).toHaveTextContent(
      "This opens GitHub in your default browser outside keeper.",
    );
    const cancelBtn = within(dialog).getByRole("button", { name: "Cancel" });
    const openBtn = within(dialog).getByRole("button", { name: "Open in browser" });
    expect(cancelBtn).toHaveFocus();

    // Plain and modified River shortcuts MUST NOT bubble out of PullConfirm onto RiverView.
    fireEvent.keyDown(cancelBtn, { key: "ArrowLeft" });
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();

    fireEvent.keyDown(cancelBtn, { key: "ArrowRight" });
    expect(document.activeElement).toBe(cancelBtn);
    expect(bank42Btn).not.toHaveFocus();

    fireEvent.keyDown(cancelBtn, { key: "ArrowLeft", code: "ArrowLeft", altKey: true });
    fireEvent.keyDown(cancelBtn, { key: "ArrowRight", code: "ArrowRight", altKey: true });
    fireEvent.keyDown(cancelBtn, { key: "[" });
    fireEvent.keyDown(cancelBtn, { key: "]" });
    fireEvent.keyDown(cancelBtn, { key: "1", code: "Digit1", altKey: true });
    fireEvent.keyDown(cancelBtn, { key: "k", code: "KeyK", altKey: true });
    platformStore.setState({ desktop: { ...linux, chord: "apple" } as typeof linux });
    fireEvent.keyDown(cancelBtn, { key: "k", code: "KeyK", ctrlKey: true });
    fireEvent.keyDown(cancelBtn, { key: "k", code: "KeyK", metaKey: true });
    platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
    await settle();
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
    expect(document.querySelector(".journey-topline")).not.toHaveAttribute("data-search", "open");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(cancelBtn).toHaveFocus();

    // Tab and Shift+Tab trap focus cleanly inside the confirmation card.
    fireEvent.keyDown(cancelBtn, { key: "Tab" });
    expect(openBtn).toHaveFocus();
    fireEvent.keyDown(openBtn, { key: "Tab" });
    expect(cancelBtn).toHaveFocus();
    fireEvent.keyDown(cancelBtn, { key: "Tab", shiftKey: true });
    expect(openBtn).toHaveFocus();

    // Even if focus leaves the card onto the backdrop / body, Escape cancels confirmation (not the stone)
    // and restores focus to PR #42's exact bank <button data-place-link>.
    openBtn.blur();
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
    expect(bank42Btn).toHaveFocus();

    // Switching PR #42 -> PR #41 via PR #41's outer <li> remounts PullConfirm focusing Cancel,
    // and Escape restores focus to PR #41's exact bank button.
    fireEvent.click(bank42Li);
    const firstDialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    within(firstDialog).getByRole("button", { name: "Open in browser" }).focus();
    fireEvent.click(bank41Li);
    const secondDialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    expect(
      within(secondDialog).getByText("https://github.com/tgorka/keeper/pull/41"),
    ).toBeInTheDocument();
    expect(within(secondDialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(bank41Btn).toHaveFocus();
  });
});
