/**
 * The conversation on the map's stone (D-122): keeper's bar, its keys, the list of what the conversation
 * leads to, zero-link partial notes, inline GitHub PR confirmation, too little room, and a step back that
 * brings the one that stood there. The map itself is `graph-journey/places/drawn-on-the-map.test.tsx`;
 * the client is the fixture's.
 */
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { openUrl } from "@tauri-apps/plugin-opener";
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
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import * as crashReport from "@/lib/crash-report";
import { ConversationPlace } from "@/lib/places/conversation";
import {
  clearPendingPulls,
  lookupPendingPull,
  requestPullConfirm,
  resetConversationNeighboursForTest,
  setPendingPulls,
} from "@/lib/places/conversation-neighbours";
import { keptPlaces } from "@/lib/places/kept";
import { showPlaces } from "@/lib/places/published";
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
import { companionPage, companionStatus, companionThread } from "../../../dev/companion-fixture";
import { type InsideFake, insideFake } from "../../../dev/companion-inside-fixture";
import { StoneFace } from "./stone-face";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => {}) }));

const PR_ID = "pr:tgorka/keeper#42";
const PR_URL = "https://github.com/tgorka/keeper/pull/42";
const PR_41_ID = "pr:tgorka/keeper#41";
const PR_41_URL = "https://github.com/tgorka/keeper/pull/41";
const PR_LINK: PlaceLink = {
  id: PR_ID,
  verb: "Pull request",
  title: "tgorka/keeper #42",
  detail: "Opens github.com",
  icon: "arrow",
  target: { to: "elsewhere", run: () => requestPullConfirm(PR_ID) },
};
const PR_41_LINK: PlaceLink = {
  id: PR_41_ID,
  verb: "Pull request",
  title: "tgorka/keeper #41",
  detail: "Opens github.com",
  icon: "arrow",
  target: { to: "elsewhere", run: () => requestPullConfirm(PR_41_ID) },
};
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
  vi.mocked(openUrl).mockReset().mockResolvedValue(undefined);
  resetConversationNeighboursForTest();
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
  resetCoreClientForTest();
  resetConversationNeighboursForTest();
  showPlaces([]);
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
    expect(parts).toEqual([
      "stone-title",
      "stone-hint",
      "stone-note",
      "button",
      "button",
      "button",
      "button",
    ]);
  });

  it("has no count where nothing is known, never a zero", async () => {
    await ready({ links: [] });
    expect(within(bar()).queryByRole("button", { name: /link/ })).toBeNull();
  });

  it("shows a quiet partial note even on zero links without stealing the client slot", async () => {
    await ready({ links: [], note: "Some links could not be checked." });
    expect(within(bar()).queryByRole("button", { name: /link/ })).toBeNull();
    expect(within(bar()).getByRole("status")).toHaveTextContent("Some links could not be checked.");
    expect(shown()).toBe(true);
    const { violations } = await axe.run(bar(), { rules: { region: { enabled: false } } });
    expect(violations).toEqual([]);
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
    await ready({ note: "Some links could not be checked." });
    expect(within(bar()).getByRole("status")).toHaveTextContent("Some links could not be checked.");
    fireEvent.click(button("2 links"));
    await waitFor(() => expect(shown()).toBe(false));
    // Bar keeps its persistent live region empty while the note renders at the foot of the list.
    expect(within(bar()).getByRole("status")).toHaveTextContent("");
    expect(
      within(document.querySelector(".stone-links") as HTMLElement).getByRole("status"),
    ).toHaveTextContent("Some links could not be checked.");
    const lines = () => [...document.querySelectorAll<HTMLElement>(".stone-link")];
    expect(lines()[0]).toHaveFocus();
    expect(lines()[0]).toHaveTextContent("Back to conversation");
    expect(lines()[2].querySelector(".stone-link-title")).toHaveAttribute("dir", "auto");
    expect(lines()[2].querySelector(".stone-link-detail")).toHaveAttribute("dir", "auto");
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

describe("pull request confirmation", () => {
  const dispatchTarget = (target: PlaceTarget) => {
    onTarget(target);
    if (target.to === "elsewhere") target.run();
  };

  it("confirms from the links list: hides slot, focuses Cancel first, Escape restores list and focus", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });

    fireEvent.click(button("3 links"));
    await waitFor(() => expect(shown()).toBe(false));
    const prButton = screen.getByRole("button", { name: /Pull request tgorka\/keeper #42/ });
    prButton.focus();
    fireEvent.click(prButton);

    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    expect(dialog).toHaveAttribute("data-over-view");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    const describedIds = dialog.getAttribute("aria-describedby")?.split(" ") ?? [];
    expect(describedIds).toHaveLength(2);
    expect(document.getElementById(describedIds[0])).toHaveTextContent(PR_URL);
    expect(document.getElementById(describedIds[1])).toHaveTextContent(
      "This opens GitHub in your default browser outside keeper.",
    );
    expect(dialog).toHaveAccessibleDescription(
      `${PR_URL} This opens GitHub in your default browser outside keeper.`,
    );
    const address = within(dialog).getByText(PR_URL);
    expect(address).toHaveAttribute("dir", "ltr");
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect(within(dialog).getByRole("button", { name: "Open in browser" })).not.toHaveFocus();
    expect(openUrl).not.toHaveBeenCalled();

    const { violations } = await axe.run(dialog, { rules: { region: { enabled: false } } });
    expect(violations).toEqual([]);

    // Capture-phase Escape intercepts before root or window bubble listeners, restoring list & PR button focus.
    const rootHeard = vi.fn();
    const windowHeard = vi.fn();
    document.getElementById("root")?.addEventListener("keydown", rootHeard);
    window.addEventListener("keydown", windowHeard);
    try {
      press("Escape");
    } finally {
      window.removeEventListener("keydown", windowHeard);
    }
    expect(rootHeard).not.toHaveBeenCalled();
    expect(windowHeard).not.toHaveBeenCalled();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(prButton).toHaveFocus();
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("is answered by no Escape while the list of all places stands over the stone", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });
    act(() => requestPullConfirm(PR_ID));
    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    const stone = dialog.parentElement as HTMLElement;
    stone.setAttribute("inert", "");
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(dialog).toBeInTheDocument();
    stone.removeAttribute("inert");
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("suppresses F6 and Shift+F11 while PullConfirm is open, and preserves client loads across confirm/cancel", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });
    const loadsBefore = inside.loads();
    const opensBefore = calls("open").length;

    act(() => requestPullConfirm(PR_ID));
    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    const cancelBtn = within(dialog).getByRole("button", { name: "Cancel" });
    expect(cancelBtn).toHaveFocus();

    // F6 and Shift+F11 are suppressed while dialog is open.
    press("F6");
    expect(cancelBtn).toHaveFocus();
    expect(inside.focused()).toBe(false);
    press("F11", { shiftKey: true });
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);

    // Cancel and re-confirm without reloading or reopening the client (draft preservation).
    fireEvent.click(cancelBtn);
    await waitFor(() => expect(shown()).toBe(true));
    act(() => requestPullConfirm(PR_ID));
    const reopened = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    fireEvent.click(within(reopened).getByRole("button", { name: "Open in browser" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await waitFor(() => expect(shown()).toBe(true));

    expect(inside.loads()).toBe(loadsBefore);
    expect(calls("open")).toHaveLength(opensBefore);
  });

  it("confirms from the right bank: hides slot, Cancel returns slot and bank button focus", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });

    const bankButton = document.createElement("button");
    bankButton.type = "button";
    bankButton.dataset.placeLink = PR_ID;
    bankButton.textContent = "tgorka/keeper #42";
    document.getElementById("root")?.append(bankButton);
    bankButton.focus();

    act(() => requestPullConfirm(PR_ID));
    await waitFor(() => expect(shown()).toBe(false));
    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(bankButton).toHaveFocus();
    await waitFor(() => expect(shown()).toBe(true));
  });

  it("remounts PullConfirm and focuses Cancel when switching bank PR #42 to PR #41, and Escape restores PR #41's bank button", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
      { repository: "tgorka/keeper", number: 41 },
    ]);
    await ready({ links: [...LINKS, PR_LINK, PR_41_LINK], onTarget: dispatchTarget });

    const bank42 = document.createElement("button");
    bank42.type = "button";
    bank42.dataset.placeLink = PR_ID;
    bank42.textContent = "tgorka/keeper #42";
    const bank41 = document.createElement("button");
    bank41.type = "button";
    bank41.dataset.placeLink = PR_41_ID;
    bank41.textContent = "tgorka/keeper #41";
    document.getElementById("root")?.append(bank42, bank41);

    bank42.focus();
    act(() => requestPullConfirm(PR_ID));
    const firstDialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    const firstOpen = within(firstDialog).getByRole("button", { name: "Open in browser" });
    firstOpen.focus();
    expect(firstOpen).toHaveFocus();

    // Replacing PR #42 with PR #41 while focus is still on Open in browser remounts and focuses Cancel.
    act(() => requestPullConfirm(PR_41_ID));
    const secondDialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    expect(within(secondDialog).getByText(PR_41_URL)).toBeInTheDocument();
    expect(within(secondDialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect(within(secondDialog).getByRole("button", { name: "Open in browser" })).not.toHaveFocus();

    press("Escape");
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(bank41).toHaveFocus();
  });

  it("restores focus to the exact surface that triggered confirmation when both the list and bank are actionable", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
      { repository: "tgorka/keeper", number: 41 },
    ]);
    await ready({ links: [...LINKS, PR_LINK, PR_41_LINK], onTarget: dispatchTarget });

    const bank42 = document.createElement("button");
    bank42.type = "button";
    bank42.dataset.placeLink = PR_ID;
    bank42.textContent = "tgorka/keeper #42";
    const bank41 = document.createElement("button");
    bank41.type = "button";
    bank41.dataset.placeLink = PR_41_ID;
    bank41.textContent = "tgorka/keeper #41";
    document.getElementById("root")?.append(bank42, bank41);

    // Open the full list so both `.stone-links [data-stone-link]` and bank `[data-place-link]` exist.
    fireEvent.click(button("4 links"));
    await waitFor(() => expect(shown()).toBe(false));
    const list42 = document.querySelector<HTMLElement>(
      `.stone-links [data-stone-link="${CSS.escape(PR_ID)}"]`,
    ) as HTMLElement;
    expect(list42).not.toBeNull();

    // Triggering confirmation from the bank while focus stays in the list restores to the bank.
    list42.focus();
    expect(list42).toHaveFocus();
    act(() => requestPullConfirm(PR_ID));
    expect(
      screen.getByRole("alertdialog", { name: "Open pull request in browser?" }),
    ).toBeInTheDocument();
    press("Escape");
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(bank42).toHaveFocus();

    // Clicking the PR inside the list restores focus to the list copy.
    fireEvent.click(list42);
    expect(
      screen.getByRole("alertdialog", { name: "Open pull request in browser?" }),
    ).toBeInTheDocument();
    press("Escape");
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(list42).toHaveFocus();

    // Replacing a list-opened confirmation with a bank click restores focus to the bank copy.
    fireEvent.click(list42);
    expect(
      screen.getByRole("alertdialog", { name: "Open pull request in browser?" }),
    ).toBeInTheDocument();
    act(() => requestPullConfirm(PR_41_ID));
    press("Escape");
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(bank41).toHaveFocus();
  });

  it("isolates a cancelled in-flight openUrl so neither late resolve nor late reject touches a newly reopened dialog for the same PR", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });

    let resolveFirst!: () => void;
    let rejectSecond!: (error: unknown) => void;
    vi.mocked(openUrl)
      .mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolveFirst = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<void>((_resolve, reject) => {
            rejectSecond = reject;
          }),
      );

    // 1. Late resolve from cancelled attempt cannot close the reopened confirmation.
    act(() => requestPullConfirm(PR_ID));
    fireEvent.click(screen.getByRole("button", { name: "Open in browser" }));
    expect(screen.getByRole("button", { name: "Opening…" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    act(() => requestPullConfirm(PR_ID));
    const secondInstance = screen.getByRole("alertdialog", {
      name: "Open pull request in browser?",
    });
    expect(within(secondInstance).getByRole("button", { name: "Cancel" })).toHaveFocus();
    await act(async () => {
      resolveFirst();
      await Promise.resolve();
    });
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(within(secondInstance).getByRole("button", { name: "Open in browser" })).toBeEnabled();

    // 2. Late reject from cancelled attempt cannot write a refusal into a reopened confirmation.
    fireEvent.click(within(secondInstance).getByRole("button", { name: "Open in browser" }));
    fireEvent.click(within(secondInstance).getByRole("button", { name: "Cancel" }));
    act(() => requestPullConfirm(PR_ID));
    const thirdInstance = screen.getByRole("alertdialog", {
      name: "Open pull request in browser?",
    });
    await act(async () => {
      rejectSecond(new Error(`boom ${PR_URL}`));
      await Promise.resolve();
    });
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(within(thirdInstance).queryByRole("alert")).toBeNull();
  });

  it("revalidates and opens the canonical URL in browser on confirmation", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });

    act(() => requestPullConfirm(PR_ID));
    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Open in browser" }));

    await waitFor(() => expect(openUrl).toHaveBeenCalledWith(PR_URL));
    expect(openUrl).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await waitFor(() => expect(shown()).toBe(true));
  });

  it("keeps a fixed opener refusal inline until cancelled and logs fixed code only without URL sentinels", async () => {
    const reportSpy = vi.spyOn(crashReport, "reportFrontendError");
    const canary = "SECRET_URL_CANARY_999";
    vi.mocked(openUrl).mockRejectedValueOnce(new Error(`xdg-open failed for ${PR_URL}?${canary}`));
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });

    act(() => requestPullConfirm(PR_ID));
    const dialog = screen.getByRole("alertdialog", { name: "Open pull request in browser?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Open in browser" }));

    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent("keeper could not open this link in your browser.");
    expect(alert.textContent).not.toContain(canary);
    await waitFor(() => expect(shown()).toBe(false));

    expect(reportSpy).toHaveBeenCalledWith(
      "companion.pullOpen",
      expect.objectContaining({ message: "open_refused" }),
      null,
    );
    const logged = JSON.stringify(
      reportSpy.mock.calls.map(([source, err]) => [
        source,
        err instanceof Error ? err.message : String(err),
      ]),
    );
    expect(logged).not.toContain(canary);
    expect(logged).not.toContain("github.com");

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    await waitFor(() => expect(shown()).toBe(true));
  });

  it("refuses and immediately clears PR confirmation on Starting, Failed, unknown status, pending switch, thread switch, lost access, cleared pulls, or unmount", async () => {
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    const { unmount } = await ready({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });

    // Unknown/stale ID does nothing.
    act(() => requestPullConfirm("pr:tgorka/keeper#999"));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(shown()).toBe(true);

    // Starting refuses and clears an open confirmation.
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => inside.say({ state: "starting" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Failed refuses and clears an open confirmation.
    act(() => inside.say({ state: "ready" }));
    await waitFor(() => expect(companionInsideStore.getState().vm.state).toBe("ready"));
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => inside.say({ state: "failed" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Unknown status refuses and clears an open confirmation AND clears pending pulls.
    act(() => inside.say({ state: "ready" }));
    await waitFor(() => expect(companionInsideStore.getState().vm.state).toBe("ready"));
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => companionStore.setState({ status: null }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(lookupPendingPull(PR_ID)).toBeNull();
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Restoring status alone MUST NOT resurrect the pull cleared by authority loss.
    act(() => companionStore.setState({ status: companionStatus(null) }));
    expect(lookupPendingPull(PR_ID)).toBeNull();
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Pending switch (`opening !== null`) refuses and clears an open confirmation.
    act(() => {
      setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
        { repository: "tgorka/keeper", number: 42 },
      ]);
    });
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => companionInsideStore.setState({ opening: { threadId: "t-b" } }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    act(() => companionInsideStore.setState({ opening: null }));

    // Switching threads clears open confirmation.
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => inside.say({ threadId: "t-b" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

    // Losing access clears open confirmation AND clears pending pulls.
    act(() => inside.say({ threadId: "t-a" }));
    await waitFor(() => expect(companionInsideStore.getState().vm.threadId).toBe("t-a"));
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => companionStore.setState({ status: companionStatus("revoked") }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(lookupPendingPull(PR_ID)).toBeNull();

    // Restoring status alone still refuses without fresh registration.
    act(() => companionStore.setState({ status: companionStatus(null) }));
    expect(lookupPendingPull(PR_ID)).toBeNull();
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Clearing pending pulls clears open confirmation.
    act(() => {
      setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
        { repository: "tgorka/keeper", number: 42 },
      ]);
    });
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    act(() => clearPendingPulls());
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

    // Unmounting unregisters cleanly.
    setPendingPulls({ environmentId: "env-fixture", threadId: "t-a" }, [
      { repository: "tgorka/keeper", number: 42 },
    ]);
    unmount();
    expect(() => requestPullConfirm(PR_ID)).not.toThrow();
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("clears pending pulls on authority loss and re-registers through the real coordinator on recovery without manual seeding", async () => {
    const neighboursCall = vi.fn(async () => ({
      nodes: [],
      pulls: [{ repository: "tgorka/keeper", number: 42 }],
      partial: false,
    }));
    resetCoreClientForTest(
      createCoreClient({
        call: async (operation) => {
          if (operation === "companion.neighbours") return await neighboursCall();
          if (operation === "app.domains") return { domains: [] };
          // The window follows the companion by itself, and what it reads would take the place of what is set here.
          if (operation.startsWith("companion.")) return await new Promise(() => {});
          return { of: {}, unread: [] };
        },
        watch: async () => 1,
        cancel: async () => {},
        describe: async () => ({
          appVersion: "test",
          catalogueDigest: "",
          moduleDigests: {},
          operations: [],
        }),
      }),
    );
    companionStore.setState({
      on: true,
      status: companionStatus(null),
      active: companionPage([companionThread("t-a", { title: "Restore map position" })]),
    });

    await inside.handlers.companion_inside_open({ threadId: "t-a" });
    const feed = render(<ConversationPlace />);
    act(() => showPlaces(["conversation"]));
    await stand({ links: [...LINKS, PR_LINK], onTarget: dispatchTarget });
    await waitFor(() => expect(shown()).toBe(true));

    // Coordinator fetches and registers PR #42 automatically (zero manual setPendingPulls).
    await waitFor(() => expect(neighboursCall).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(lookupPendingPull(PR_ID)?.url).toBe(PR_URL));
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();

    // Authority loss (revoked) closes confirmation and clears pending pulls.
    act(() => companionStore.setState({ status: companionStatus("revoked") }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(lookupPendingPull(PR_ID)).toBeNull();
    act(() => requestPullConfirm(PR_ID));
    expect(screen.queryByRole("alertdialog")).toBeNull();

    // Authority recovery automatically re-runs the coordinator and re-registers PR #42.
    act(() => companionStore.setState({ status: companionStatus(null) }));
    await waitFor(() => expect(neighboursCall).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(lookupPendingPull(PR_ID)?.url).toBe(PR_URL));
    act(() => requestPullConfirm(PR_ID));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();

    feed.unmount();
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
    const says = within(
      document.querySelector("[data-slot='companion-inside']") as HTMLElement,
    ).getByRole("status");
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
