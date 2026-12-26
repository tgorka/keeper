/**
 * Where the companion view meets the rest of keeper: its global overlays, its agents, its toasts and its
 * home; and what the list does past the first page and by keys alone. Each of these was found wrong once
 * by a review of the view.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AddAccountOverlay } from "@/components/auth/add-account-overlay";
import { NewChatDialog } from "@/components/chat/new-chat-dialog";
import { CheatSheetOverlay } from "@/components/cheat-sheet/cheat-sheet-overlay";
import { CommandPalette } from "@/components/command-palette/command-palette";
import { SearchOverlay } from "@/components/search/search-overlay";
import { agentShowStore, resetAgentShowForTest } from "@/lib/links/agent-show";
import * as saved from "@/lib/places/companion-saved";
import { addAccountStore } from "@/lib/stores/add-account";
import { cheatSheetStore } from "@/lib/stores/cheat-sheet";
import { commandPaletteStore } from "@/lib/stores/command-palette";
import { chooseShelf, companionSaid, companionStore } from "@/lib/stores/companion";
import { COMPANION_VIEW, companionInsideStore, openCompanion } from "@/lib/stores/companion-inside";
import { homeStore } from "@/lib/stores/home";
import { newChatStore } from "@/lib/stores/new-chat";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { searchStore } from "@/lib/stores/search";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import {
  alt,
  asked,
  draw,
  inside,
  key,
  lastCall,
  list,
  press,
  ready,
  row,
  setWidth,
  shown,
} from "@/test/companion-rig";
import { homeVm } from "@/test/home-vm";
import {
  COMPANION_SENTENCE,
  companionProject,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";

const view = () => primaryViewStore.getState().view;
const wait = (ms: number) => act(() => new Promise((done) => setTimeout(done, ms)));
const HARBOR = companionProject("harbor", "Harbor plan", "harbor-plan");
const many = (count: number, state: "idle" | "settled") =>
  Array.from({ length: count }, (_, at) =>
    companionThread(`s-${at}`, {
      title: `Report ${String(at + 1).padStart(3, "0")}`,
      project: HARBOR,
      state,
      updatedAtMs: Date.now() - at * 60_000,
    }),
  );

afterEach(() => {
  resetAgentShowForTest();
  addAccountStore.setState({ open: false });
  homeStore.setState({ home: null, settled: true });
});

describe("keeper's own global overlays", () => {
  const OVERLAYS = {
    "Add account": {
      node: <AddAccountOverlay />,
      open: () => addAccountStore.setState({ open: true }),
      close: () => addAccountStore.setState({ open: false }),
    },
    "the command palette": {
      node: <CommandPalette />,
      open: () => commandPaletteStore.getState().toggle(),
      close: () => commandPaletteStore.getState().toggle(),
    },
    "the shortcuts' sheet": {
      node: <CheatSheetOverlay />,
      open: () => cheatSheetStore.getState().toggle(),
      close: () => cheatSheetStore.getState().toggle(),
    },
    "New chat": {
      node: <NewChatDialog />,
      open: () => newChatStore.getState().open(),
      close: () => newChatStore.getState().close(),
    },
    "the search": {
      node: <SearchOverlay />,
      open: () => searchStore.getState().open("global", "messages"),
      close: () => searchStore.getState().close(),
    },
  };
  it.each(
    Object.keys(OVERLAYS) as (keyof typeof OVERLAYS)[],
  )("hide the client while they are there: %s", async (name) => {
    const { node, open, close } = OVERLAYS[name];
    await draw({ children: node });
    await ready();
    act(open);
    await waitFor(() => expect(shown()).toBe(false));
    act(close);
    await waitFor(() => expect(shown()).toBe(true));
    expect(inside.loads()).toBe(1);
  });
});

it("lets no agent take the view or the keyboard from whoever is in the client", async () => {
  await draw();
  await ready();
  press(row(/^Export a route, /));
  await waitFor(() => expect(inside.focused()).toBe(true));
  const show = {
    seq: 1,
    server: "https://hq.example",
    domain: "alpha",
    by: "mcp" as const,
    bringForward: true,
    kind: "node" as const,
    node: "n-1",
  };
  act(() => agentShowStore.getState().receive(show));
  expect(view()).toBe(COMPANION_VIEW);
  expect(agentShowStore.getState().waiting).toEqual(show);
  await wait(40);
  expect(inside.focused()).toBe(true);
  // What was asked for waits for the person's own press, and goes there with it.
  act(() => agentShowStore.getState().apply(show));
  expect(view()).toBe(RIVER_VIEW);
});

describe("a home that hides the Inbox", () => {
  it("does not hide the companion, however the person comes to it", async () => {
    act(() => {
      homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox"] }));
      primaryViewStore.setState({ view: RIVER_VIEW });
    });
    await draw();
    await waitFor(() => expect(screen.getByRole("button", { name: /^Companion/ })).toBeVisible());
    await act(() => openCompanion({ threadId: "t-export" }));
    expect(view()).toBe(COMPANION_VIEW);
    await ready();
    key("F11", { shiftKey: true });
    expect(view()).toBe(RIVER_VIEW);
    key("F11", { shiftKey: true });
    expect(view()).toBe(COMPANION_VIEW);
    // One that is hidden, asked for from here, leaves the person here.
    act(() => primaryViewStore.getState().setView("inbox"));
    expect(view()).toBe(COMPANION_VIEW);
  });
});

describe("a narrow window", () => {
  beforeEach(() => setWidth(960));

  it("shows the conversation that is opened elsewhere, not the list it was left with", async () => {
    await draw();
    await waitFor(() => expect(shown()).toBe(true));
    press(screen.getByRole("button", { name: "Conversations" }));
    await waitFor(() => expect(shown()).toBe(false));
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await act(() => openCompanion({ threadId: "t-export" }));
    await waitFor(() => expect(shown()).toBe(true));
    await waitFor(() => expect(inside.focused()).toBe(true));
  });

  it("comes back with the conversation when it was left while picking", async () => {
    await draw();
    await waitFor(() => expect(shown()).toBe(true));
    press(screen.getByRole("button", { name: "Conversations" }));
    await waitFor(() => expect(shown()).toBe(false));
    key("F11", { shiftKey: true });
    key("F11", { shiftKey: true });
    await waitFor(() => expect(shown()).toBe(true));
  });
});

describe("a toast", () => {
  it("that was there before the list was folded gets its room, and the client stays", async () => {
    await draw();
    await ready();
    act(() => void toast.error("Two files are still open.", { duration: 60_000 }));
    await screen.findByText("Two files are still open.");
    press(screen.getByRole("button", { name: "Conversations" }));
    await waitFor(() =>
      expect(document.querySelector("[data-slot='toast-band']")).toBeInTheDocument(),
    );
    await wait(500);
    expect(shown()).toBe(true);
    expect(inside.place()?.height).toBe(870 - 84);
    act(() => void toast.dismiss());
    await waitFor(() => expect(inside.place()?.height).toBe(870));
  });

  it("does not take Alt T, which begins a conversation", async () => {
    await draw();
    await ready();
    act(() => void toast("Saved.", { duration: 60_000 }));
    await screen.findByText("Saved.");
    act(() => row(/^Field guide/).focus());
    alt("t", { code: "KeyT" });
    await waitFor(() => expect(lastCall("open")?.input).toEqual({ prompt: "" }));
    await wait(40);
    expect(document.querySelector("[data-sonner-toaster]")?.contains(document.activeElement)).toBe(
      false,
    );
    expect(document.querySelector("[data-sonner-toast]")).toHaveAttribute("data-expanded", "false");
  });
});

describe("past the first page", () => {
  it("knows all about a settled conversation far down, and reopens it", async () => {
    await draw({ threads: many(260, "settled") });
    await screen.findByRole("button", { name: "Settled" });
    press(screen.getByRole("button", { name: "Settled" }));
    press(await screen.findByRole("button", { name: "Show more" }));
    const far = await screen.findByRole("treeitem", { name: /^Report 150, / });
    fireEvent.contextMenu(far);
    expect(await screen.findByRole("region", { name: "Report 150" })).toBeInTheDocument();
    await wait(80);
    expect(screen.queryByText(/not in T3 Code any more/)).toBeNull();
    press(screen.getByRole("button", { name: "Reopen" }));
    await waitFor(() =>
      expect(
        asked.find(({ operation }) => operation === "companion.organize")?.input,
      ).toMatchObject({ threadId: "s-149", change: "unsettle" }),
    );
  });

  it("shows more of the active ones whatever shelf the map stands on", async () => {
    await draw({ threads: many(260, "idle") });
    await screen.findByRole("treeitem", { name: /^Report 200, / });
    act(() => chooseShelf("settled"));
    press(await screen.findByRole("button", { name: "Show more" }));
    expect(await screen.findByRole("treeitem", { name: /^Report 250, / })).toBeInTheDocument();
    expect(companionStore.getState().shelf).toBe("settled");
    act(() => chooseShelf("archived"));
    await wait(80);
    expect(screen.getByRole("treeitem", { name: /^Report 250, / })).toBeInTheDocument();
  });

  it("draws the first of many found, and the rest when asked", async () => {
    await draw({ threads: many(420, "settled") });
    await waitFor(() => expect(companionStore.getState().active).not.toBeNull());
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "report" } });
    await screen.findByText("420 found");
    const found = screen.getByRole("tree", { name: "Conversations found" });
    expect(within(found).getAllByRole("treeitem")).toHaveLength(200);
    press(screen.getByRole("button", { name: "Show more" }));
    expect(within(found).getAllByRole("treeitem")).toHaveLength(400);
  });
});

describe("by keys alone", () => {
  it("goes on from the next line when the one it was on is settled, and takes that back", async () => {
    await draw();
    await ready();
    const line = row(/^Export a route, /);
    const lines = [...list().querySelectorAll("[role=treeitem]")];
    const next = lines[lines.indexOf(line) + 1];
    act(() => line.focus());
    key("F10", { shiftKey: true });
    act(() => screen.getByRole("button", { name: "Settle" }).focus());
    key("Enter");
    await screen.findByText("Settled “Export a route”.");
    await waitFor(() => expect(document.activeElement).toHaveAttribute("role", "treeitem"));
    expect(document.activeElement?.getAttribute("data-item")).toBe(next.getAttribute("data-item"));
    key("z", { ctrlKey: true });
    expect(await screen.findByRole("treeitem", { name: /^Export a route, / })).toBeInTheDocument();
  });

  it("does nothing under a question that is open", async () => {
    await draw({
      children: (
        <div role="alertdialog" aria-label="Discard it?">
          <button type="button">Keep</button>
        </div>
      ),
    });
    await ready();
    act(() => screen.getByRole("button", { name: "Keep" }).focus());
    const calls = inside.calls.length;
    alt("t");
    alt("o");
    alt("b");
    key("F6");
    key("F11", { shiftKey: true });
    await wait(40);
    expect(view()).toBe(COMPANION_VIEW);
    expect(list()).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Keep" })).toHaveFocus();
    expect(inside.calls.slice(calls).filter(({ command }) => command !== "place")).toEqual([]);
  });

  it("meets only lines and groups of lines in a tree", async () => {
    await draw();
    await ready();
    const tree = screen.getByRole("tree", { name: "Projects" });
    expect(within(tree).queryAllByRole("button")).toEqual([]);
    // The pointer has it still.
    fireEvent.click(tree.querySelector("[data-more]") as Element);
    expect(await screen.findByRole("button", { name: /^Back from/ })).toBeInTheDocument();
  });
});

it("looks for a saved file once, however often the companion answers", async () => {
  const read = vi.spyOn(saved, "readSavedConversationNodes");
  vi.spyOn(saved, "resolveSavedNode").mockReturnValue({
    kind: "node",
    link: "keeper://d/harbor/node/n-1",
    domain: "harbor",
    nodeId: "n-1",
    title: "Kept",
  });
  const kept = companionThread("t-kept", {
    title: "Kept talk",
    saved: "keeper://d/harbor/path/60-sessions/a.md",
    state: "needs_you",
  });
  await draw({ threads: [kept] });
  await ready();
  fireEvent.contextMenu(row(/^Kept talk, /));
  const button = await screen.findByRole("button", { name: "Show on map" });
  act(() => button.focus());
  for (let turn = 0; turn < 3; turn += 1) {
    act(() => {
      const { active } = companionStore.getState();
      if (active === null) return;
      const rows = active.rows.map((one) => ({ ...one }));
      companionStore.setState({ active: { ...active, rows } });
    });
    await wait(20);
  }
  expect(read).toHaveBeenCalledTimes(1);
  expect(button).toHaveFocus();
});

describe("access that is taken back while a conversation is on screen", () => {
  const SENTENCE = COMPANION_SENTENCE.revoked;
  const take = () => act(() => companionSaid(companionStatus("revoked")));
  const settles = async () => {
    // T3 Code's page stays: what was typed there is in sight.
    expect(shown()).toBe(true);
    press(screen.getByRole("button", { name: "Open Companion settings" }));
    expect(view()).toBe("settings");
    expect(settingsUiStore.getState().reveal?.section).toBe("companion");
  };

  it("is said in the list with the one thing to do", async () => {
    await draw();
    await ready();
    expect(screen.queryByRole("button", { name: "Open Companion settings" })).toBeNull();
    take();
    expect(within(list()).getByText(SENTENCE)).toBeInTheDocument();
    await settles();
  });

  it("is said under the bar while the list is folded", async () => {
    await draw();
    await ready();
    press(screen.getByRole("button", { name: "Conversations" }));
    take();
    expect(screen.getByText(SENTENCE)).toBeInTheDocument();
    await settles();
  });
});

describe("a separate window for which the shell must stop the old view first", () => {
  const opens = () => inside.calls.filter(({ command }) => command === "open").length;
  /** Opened from the map the slot never asked for the companion as it was, and could do it now. */
  const fromTheMap = async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    await draw();
    await waitFor(() => expect(companionStore.getState().active).not.toBeNull());
    await act(() => openCompanion({ threadId: "t-tiles" }));
    await ready();
  };
  const apart = async () => {
    fireEvent.contextMenu(row(/^Export a route, /));
    press(await screen.findByRole("button", { name: "Open in a separate window" }));
  };

  it.each([0, 5])("is not taken back into keeper between the two (%i ms)", async (ms) => {
    await fromTheMap();
    const before = opens();
    inside.handlers.companion_open = async () => {
      inside.say({ state: "none", threadId: null });
      await new Promise((done) => setTimeout(done, ms));
      inside.say({ state: "starting", place: "window", threadId: "t-export" });
      await new Promise((done) => setTimeout(done, ms));
      inside.say({ state: "ready" });
      return true;
    };
    await apart();
    expect(await screen.findByText("This conversation is in its own window")).toBeInTheDocument();
    await wait(60);
    expect(opens()).toBe(before);
    expect(inside.vm()).toMatchObject({ place: "window", threadId: "t-export" });
    expect(companionInsideStore.getState().window).toBe(true);
  });

  it("is no choice when it is refused: the conversation comes back into keeper", async () => {
    await fromTheMap();
    const before = opens();
    inside.handlers.companion_open = async () => {
      inside.say({ state: "none", threadId: null });
      await new Promise((done) => setTimeout(done, 5));
      throw { code: "UNAVAILABLE", reason: "asleep", message: "It is asleep.", retryable: true };
    };
    await apart();
    expect(await within(list()).findByRole("alert")).toHaveTextContent("It is asleep.");
    expect(companionInsideStore.getState().window).toBe(false);
    expect(document.cookie).not.toContain("window%3A1");
    await waitFor(() => expect(opens()).toBe(before + 1));
    await waitFor(() => expect(shown()).toBe(true));
  });
});

it("keeps the place of the last conversation when the separate window did not open", async () => {
  await draw();
  await ready();
  inside.handlers.companion_inside_detach = () => false;
  press(screen.getByRole("button", { name: "Separate window" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("The separate window did not open.");
  expect(companionInsideStore.getState().window).toBe(false);
});
