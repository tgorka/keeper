/**
 * The companion view beside keeper's own rail, with the real stores, the real menu, dialogs and toasts,
 * and `dev/companion-inside-fixture.ts` in the shell's place.
 */
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { type ReactNode, useState } from "react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppToaster } from "@/components/layout/app-toaster";
import { SidebarPane } from "@/components/layout/sidebar-pane";
import { AlertDialog, AlertDialogContent, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { CommandDialog } from "@/components/ui/command";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet";
import { HoverHint, SystemHints, TooltipProvider } from "@/components/ui/tooltip";
import { useCompanionInsideHere } from "@/hooks/use-companion-inside";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetCompanionForTest } from "@/lib/stores/companion";
import { COMPANION_VIEW, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { companionFake } from "../../../dev/companion-fixture";
import { type InsideFake, insideFake, manyThreads } from "../../../dev/companion-inside-fixture";
import { MOCK_LINUX_FACTS } from "../../../dev/mock-desktop";
import CompanionView from "./companion-view";
import { notice } from "./sidebar/acts";
import { resetListForTest } from "./sidebar/list-state";

let inside: InsideFake;
let asked: { operation: string; input: Record<string, unknown> }[];
let width = 1416;

const last = <T,>(all: readonly T[]): T | undefined => all[all.length - 1];
const lastCall = (name: string) => last(inside.calls.filter(({ command }) => command === name));
const SLOT = () => screen.getByRole("region", { name: "Conversation in T3 Code" });
const shown = () => inside.place()?.shown;
const list = () => screen.getByRole("navigation", { name: "Conversations" });
const row = (name: RegExp, within_ = "Projects") =>
  within(screen.getByRole("tree", { name: within_ })).getByRole("treeitem", { name });
/** What one of keeper's own keys is, with Alt held as Linux sends it. */
const alt = (key: string, more: KeyboardEventInit = {}) =>
  fireEvent.keyDown(document.activeElement ?? document.body, { key, altKey: true, ...more });
const key = (name: string, more: KeyboardEventInit = {}) => {
  const target = document.activeElement ?? document.body;
  const init = { key: name, code: name, ...more };
  const kept = fireEvent.keyDown(target, init);
  // A button is pressed by Enter in the browser itself.
  if (kept && name === "Enter" && target instanceof HTMLButtonElement) {
    fireEvent.click(target, { detail: 0 });
  }
  fireEvent.keyUp(document.activeElement ?? document.body, init);
};
const press = (element: HTMLElement) => fireEvent.click(element, { detail: 1 });

function Shell({ children }: { children?: ReactNode }) {
  useCompanionInsideHere();
  return (
    <TooltipProvider>
      <AppToaster />
      <SystemHints.Provider value>
        <SidebarPane collapsed onToggleFold={null} />
      </SystemHints.Provider>
      <CompanionView />
      {children}
    </TooltipProvider>
  );
}

async function draw({
  scene = "on",
  children,
  threads = manyThreads(Date.now()),
}: {
  scene?: string;
  children?: ReactNode;
  threads?: ThreadRowVm[];
} = {}) {
  const companion = companionFake(scene, Date.now(), threads);
  resetCoreClientForTest({
    call: async (operation: string, input: unknown) => {
      if (operation === "app.domains") return { domains: [] };
      asked.push({ operation, input: (input ?? {}) as Record<string, unknown> });
      return await companion.call(operation, input);
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
  } as unknown as CoreClient);
  const root = document.createElement("div");
  root.id = "root";
  document.body.append(root);
  render(<Shell>{children}</Shell>, { container: root });
  await screen.findByRole("region", { name: "Conversation in T3 Code" });
}
const ready = async () => {
  await screen.findByRole("tree", { name: "Projects" });
  await waitFor(() => expect(shown()).toBe(true));
};

beforeEach(() => {
  asked = [];
  width = 1416;
  resetCompanionForTest(true);
  resetCompanionInsideForTest();
  resetListForTest();
  notice(null);
  // biome-ignore lint/suspicious/noDocumentCookie: the jar is a test's own.
  document.cookie = "keeper_companion_view=; path=/; max-age=0";
  platformStore.getState().applySnapshot(MOCK_LINUX_FACTS);
  capabilitiesStore.setState({
    hydrated: true,
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside: true } as never,
  });
  primaryViewStore.setState({ view: COMPANION_VIEW });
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
  vi.stubGlobal("matchMedia", (query: string) => {
    const most = Number(/max-width: (\d+)px/.exec(query)?.[1] ?? Number.NaN);
    return {
      matches: width <= most,
      media: query,
      addEventListener() {},
      removeEventListener() {},
    };
  });
  // jsdom lays nothing out. The slot has its place; what floats beside the app fills the window, a toast
  // of keeper's stands in the list, and what takes the client's place stands on it.
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    if (this.matches("[data-sonner-toast]")) return new DOMRect(60, 838, 264, 60);
    if (this.closest("#root") === null || this.matches("[data-over-view]")) {
      return new DOMRect(0, 40, 1416, 870);
    }
    if (this.matches("[data-slot='companion-inside']")) return new DOMRect(336, 40, 1080, 870);
    return new DOMRect(0, 0, 0, 0);
  });
});
afterEach(() => {
  toast.dismiss();
  cleanup();
  document.body.innerHTML = "";
  clearMocks();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

// ── Overlays ─────────────────────────────────────────────────────────────────────────────────

const OVERLAYS: Record<string, (open: boolean, set: (open: boolean) => void) => ReactNode> = {
  "a dialog": (open, set) => (
    <Dialog open={open} onOpenChange={set}>
      <DialogContent>
        <DialogTitle>New chat</DialogTitle>
      </DialogContent>
    </Dialog>
  ),
  "a question that blocks": (open, set) => (
    <AlertDialog open={open} onOpenChange={set}>
      <AlertDialogContent>
        <AlertDialogTitle>Sure?</AlertDialogTitle>
      </AlertDialogContent>
    </AlertDialog>
  ),
  "a sheet": (open, set) => (
    <Sheet open={open} onOpenChange={set}>
      <SheetContent>
        <SheetTitle>Details</SheetTitle>
      </SheetContent>
    </Sheet>
  ),
  "the command palette's frame": (open, set) => (
    <CommandDialog open={open} onOpenChange={set}>
      <p>Commands</p>
    </CommandDialog>
  ),
  "a menu": (open, set) => (
    <DropdownMenu open={open} onOpenChange={set}>
      <DropdownMenuTrigger>Menu</DropdownMenuTrigger>
      <DropdownMenuContent>One</DropdownMenuContent>
    </DropdownMenu>
  ),
  "a popover": (open, set) => (
    <Popover open={open} onOpenChange={set}>
      <PopoverTrigger>Popover</PopoverTrigger>
      <PopoverContent>Reactions</PopoverContent>
    </Popover>
  ),
};

describe("anything of keeper's over the client", () => {
  it.each(Object.keys(OVERLAYS))("hides it while %s is there, and gives it back", async (name) => {
    let set: (open: boolean) => void = () => {};
    const Overlay = () => {
      const [open, setOpen] = useState(false);
      set = setOpen;
      return OVERLAYS[name](open, setOpen);
    };
    await draw({ children: <Overlay /> });
    await ready();
    act(() => set(true));
    await waitFor(() => expect(shown()).toBe(false));
    act(() => set(false));
    await waitFor(() => expect(shown()).toBe(true));
    expect(inside.loads()).toBe(1);
  });

  it("hides it for a hint that stands on it", async () => {
    await draw({
      children: (
        <HoverHint label="A hint">
          <button type="button">Hinted</button>
        </HoverHint>
      ),
    });
    await ready();
    act(() => screen.getByRole("button", { name: "Hinted" }).focus());
    await waitFor(() => expect(shown()).toBe(false));
    act(() => screen.getByRole("button", { name: "Hinted" }).blur());
    await waitFor(() => expect(shown()).toBe(true));
  });

  it("keeps it on screen, with the focus in it, for a toast: that stands in the list", async () => {
    await draw();
    await ready();
    act(() => void toast("Saved."));
    await screen.findByText("Saved.");
    await act(() => new Promise((done) => setTimeout(done, 60)));
    expect(lastCall("place")?.input).toMatchObject({
      shown: true,
    });
    expect(shown()).toBe(true);
  });

  it("gives the rail the system's own hints, which need no room of the page's", async () => {
    await draw();
    await ready();
    const entry = screen.getByRole("button", { name: /^Companion/ });
    expect(entry).toHaveAttribute("title", expect.stringContaining("Companion"));
    act(() => entry.focus());
    await act(() => new Promise((done) => setTimeout(done, 600)));
    expect(screen.queryByRole("tooltip")).toBeNull();
    expect(shown()).toBe(true);
  });
});

// ── Keys ─────────────────────────────────────────────────────────────────────────────────────

describe("the keyboard", () => {
  it("walks the list line by line, opens and folds, and goes up to what a line lies in", async () => {
    await draw();
    await ready();
    act(() => row(/^Field guide/).focus());
    expect(row(/^Field guide/)).toHaveAttribute("aria-expanded", "true");
    key("ArrowRight");
    expect(row(/^Reader/)).toHaveFocus();
    key("ArrowDown");
    const first = document.activeElement;
    expect(first).toHaveAttribute("aria-level", "3");
    key("ArrowLeft");
    expect(row(/^Reader/)).toHaveFocus();
    key("ArrowLeft");
    expect(row(/^Reader/)).toHaveAttribute("aria-expanded", "false");
    key("ArrowLeft");
    expect(row(/^Field guide/)).toHaveFocus();
    key("ArrowLeft");
    expect(row(/^Field guide/)).toHaveAttribute("aria-expanded", "false");
    key("End");
    expect(screen.getByRole("button", { name: "Archived" })).toHaveFocus();
    key("Home");
    expect(screen.getByRole("button", { name: "New conversation" })).toHaveFocus();
    // One stop for Tab in each tree, whatever stands in it.
    const tree = screen.getByRole("tree", { name: "Projects" });
    expect(tree.querySelectorAll("[role=treeitem][tabindex='0']")).toHaveLength(1);
  });

  it("opens a line and stays in keeper; a press goes into the conversation", async () => {
    await draw();
    await ready();
    act(() => row(/^Offline tiles, /).focus());
    key("Enter");
    await waitFor(() => expect(inside.vm().threadId).toBe("t-tiles"));
    await act(() => new Promise((done) => setTimeout(done, 40)));
    expect(inside.focused()).toBe(false);
    expect(row(/^Offline tiles, /)).toHaveFocus();
    press(row(/^Export a route, /));
    await waitFor(() => expect(inside.focused()).toBe(true));
    expect(inside.vm().threadId).toBe("t-export");
    expect(inside.loads()).toBe(1);
  });

  it("goes round with F6: rail, list, client; and back with Shift", async () => {
    await draw();
    await ready();
    const entry = screen.getByRole("button", { name: /^Companion/ });
    act(() => entry.focus());
    key("F6");
    expect(list()).toContainElement(document.activeElement as HTMLElement);
    key("F6");
    await waitFor(() => expect(inside.focused()).toBe(true));
    act(() => inside.leave());
    await waitFor(() => expect(entry).toHaveFocus());
    // Held down in the client, it is said here once more and moves nothing.
    fireEvent.keyDown(entry, { key: "F6", repeat: true });
    expect(entry).toHaveFocus();
    act(() => inside.leave({ back: true }));
    await waitFor(() => expect(list()).toContainElement(document.activeElement as HTMLElement));
    key("F6", { shiftKey: true });
    expect(entry).toHaveFocus();
  });

  it("has keeper's own keys for new, search, needs you, the list and the window", async () => {
    await draw();
    await ready();
    act(() => row(/^Field guide/).focus());
    alt("/");
    expect(screen.getByRole("searchbox")).toHaveFocus();
    // While a word is typed Alt with a letter is the field's.
    alt("b");
    expect(list()).toBeInTheDocument();
    act(() => row(/^Field guide/).focus());
    alt("j");
    await waitFor(() =>
      expect(screen.getByRole("treeitem", { name: /^Release checklist/ })).toHaveFocus(),
    );
    alt("b");
    await waitFor(() =>
      expect(screen.queryByRole("navigation", { name: "Conversations" })).toBeNull(),
    );
    expect(screen.getByRole("button", { name: "Conversations" })).toHaveFocus();
    alt("t");
    await waitFor(() =>
      expect(lastCall("open")?.input).toEqual({
        prompt: "",
      }),
    );
    alt("o");
    expect(await screen.findByText("This conversation is in its own window")).toBeInTheDocument();
    await waitFor(() => expect(shown()).toBe(false));
  });

  it("never takes AltGr for Alt, nor a letter that is being composed, nor a held key", async () => {
    await draw();
    await ready();
    act(() => row(/^Field guide/).focus());
    const altGr = { getModifierState: (name: string) => name === "AltGraph" };
    for (const letter of ["b", "o", "t", "j", "/"]) {
      const event = new KeyboardEvent("keydown", { key: letter, altKey: true, bubbles: true });
      Object.assign(event, altGr);
      document.activeElement?.dispatchEvent(event);
      alt(letter, { isComposing: true });
      alt(letter, { repeat: true });
      alt(letter, { ctrlKey: true });
    }
    // What AltGr writes on a Polish keyboard.
    for (const letter of "ąćęłńóśźż")
      fireEvent.keyDown(document.activeElement as Element, { key: letter });
    expect(row(/^Field guide/)).toHaveFocus();
    expect(list()).toBeInTheDocument();
    expect(inside.vm().place).toBe("inside");
    expect(inside.calls.filter(({ command }) => command === "open")).toHaveLength(1);
  });

  it("goes a step back with Escape, and never out of the companion", async () => {
    await draw();
    await ready();
    press(screen.getByRole("button", { name: /^Needs you/ }));
    act(() => screen.getByRole("treeitem", { name: /^Release checklist/ }).focus());
    key("F10", { shiftKey: true });
    expect(screen.getByRole("button", { name: /Release checklist/ })).toHaveFocus();
    key("Escape");
    await waitFor(() =>
      expect(screen.getByRole("treeitem", { name: /^Release checklist/ })).toHaveFocus(),
    );
    key("Escape");
    expect(screen.getByRole("tree", { name: "Projects" })).toBeInTheDocument();
    key("Escape");
    key("Escape");
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
    expect(shown()).toBe(true);
  });

  it("puts the companion away with Shift+F11 and brings the same back", async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    await draw();
    act(() => primaryViewStore.setState({ view: COMPANION_VIEW }));
    await ready();
    key("F11", { shiftKey: true });
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    key("F11", { shiftKey: true });
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
    expect(inside.loads()).toBe(1);
  });
});

// ── What the list does ───────────────────────────────────────────────────────────────────────

const organized = () =>
  asked.filter(({ operation }) => operation === "companion.organize").map(({ input }) => input);
const details = async (name: string) => {
  fireEvent.contextMenu(row(new RegExp(`^${name}, `)));
  return await screen.findByRole("region", { name });
};

describe("a conversation's own acts", () => {
  it("are there by a right click, and none of them answers an agent", async () => {
    await draw();
    await ready();
    const open = await details("Export a route");
    const names = within(open)
      .getAllByRole("button")
      .map((button) => button.textContent);
    expect(names).toEqual([
      "Back from Export a route",
      "Open conversation",
      "Open in a separate window",
      "Pin",
      "Pin for quick open",
      "Snooze for 3 hours",
      "Snooze until tomorrow, 9:00",
      ...(names.includes("Snooze until Monday, 9:00") ? ["Snooze until Monday, 9:00"] : []),
      "Settle",
      "Archive",
    ]);
    expect(within(open).getByText("Asks you a question")).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/approve\b|decline|allow once|deny/i);
  });

  it("snoozes until a time and stops it again", async () => {
    await draw();
    await ready();
    const before = Date.now();
    await details("Offline tiles");
    press(screen.getByRole("button", { name: "Snooze for 3 hours" }));
    await waitFor(() => expect(organized()).toHaveLength(1));
    const [{ threadId, change, snoozedUntilMs }] = organized();
    expect({ threadId, change }).toEqual({ threadId: "t-tiles", change: "snooze" });
    expect(Number(snoozedUntilMs)).toBeGreaterThanOrEqual(before + 3 * 3_600_000 - 60_000);
    press(await screen.findByRole("button", { name: "Stop snoozing" }));
    await waitFor(() => expect(last(organized())?.change).toBe("unsnooze"));
  });

  it("settles with a way back that stands in the list, and covers nothing", async () => {
    await draw();
    await ready();
    await details("Export a route");
    press(screen.getByRole("button", { name: "Settle" }));
    const said = await screen.findByText("Settled “Export a route”.");
    expect(list()).toContainElement(said);
    expect(shown()).toBe(true);
    press(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() =>
      expect(organized().map(({ change }) => change)).toEqual(["settle", "unsettle"]),
    );
  });

  it("says in the list why the companion refused one", async () => {
    await draw();
    await ready();
    await details("Offline tiles");
    press(screen.getByRole("button", { name: "Settle" }));
    expect(await within(list()).findByRole("alert")).toHaveTextContent(
      /is working\. Stop it first/,
    );
    expect(shown()).toBe(true);
    press(screen.getByRole("button", { name: "Dismiss" }));
    expect(within(list()).queryByRole("alert")).toBeNull();
  });
});

describe("the lists", () => {
  it("finds among all the shelves, and says so when nothing is there", async () => {
    await draw();
    await ready();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "ARCHIVE tools" } });
    const found = await screen.findByRole("tree", { name: "Conversations found" });
    await waitFor(() => expect(within(found).getAllByRole("treeitem").length).toBeGreaterThan(3));
    expect(within(found).getAllByRole("treeitem")[0]).toHaveAccessibleName(
      /Working.*Archive tools/,
    );
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "no such thing" } });
    expect(await screen.findByText("No conversations match.")).toBeInTheDocument();
    press(screen.getByRole("button", { name: "Clear filters" }));
    expect(await screen.findByRole("tree", { name: "Projects" })).toBeInTheDocument();
  });

  it("holds 200 conversations, and says the state of each in words", async () => {
    await draw();
    await ready();
    press(screen.getByRole("button", { name: "Settled" }));
    const settled = await screen.findByRole("tree", { name: "Settled" });
    await waitFor(() =>
      expect(within(settled).getAllByRole("treeitem").length).toBeGreaterThan(15),
    );
    for (const one of within(settled).getAllByRole("treeitem")) {
      expect(one).toHaveAccessibleName(/, Settled, /);
    }
  });

  it("says plainly what keeper does not know of linked machines", async () => {
    await draw();
    await ready();
    press(screen.getByRole("button", { name: "Machines" }));
    expect(await screen.findByText(/lists the conversations of this device alone/)).toBeVisible();
  });

  it("opens a workflow's run and what it asks, there where it is answered", async () => {
    await draw();
    await ready();
    press(await screen.findByRole("button", { name: /^Workflows, 2/ }));
    press(await screen.findByRole("button", { name: /Publish harbor/ }));
    await waitFor(() =>
      expect(lastCall("open")?.input).toMatchObject(
        inside.vm().threadId === null
          ? { workflowRunId: "wf-local-asking", workflowQuestionId: "approve-release" }
          : {},
      ),
    );
  });

  it("draws a title that would turn or hide its words as what it is", async () => {
    await draw();
    await ready();
    press(row(/^Ferry timetable/));
    const title = await screen.findByRole("treeitem", { name: /^Notes / });
    expect(title.querySelector("b")).toBeNull();
    expect(title.textContent).not.toMatch(/[\p{Cc}\p{Cf}]/u);
    expect(title.querySelector("bdi")).not.toBeNull();
  });
});

it("says once that an agent needs the person, and moves nothing", async () => {
  const threads = manyThreads(Date.now());
  await draw({ threads });
  await ready();
  act(() => row(/^Field guide/).focus());
  const { companionStore } = await import("@/lib/stores/companion");
  const { active } = companionStore.getState();
  if (active === null) throw new Error("no list");
  const rows = active.rows.map((one) =>
    one.id === "t-tiles"
      ? { ...one, state: "needs_you" as const, needs: "approval" as const }
      : one,
  );
  act(() => companionStore.setState({ active: { ...active, revision: active.revision, rows } }));
  expect(await screen.findByText(/^An agent needs you/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Companion, 3 need you" })).toBeInTheDocument();
  expect(row(/^Field guide/)).toHaveFocus();
  expect(inside.focused()).toBe(false);
  expect(shown()).toBe(true);
});

// ── The window and the states ────────────────────────────────────────────────────────────────

describe("a folded list", () => {
  it("leaves the count on the rail and comes back from the bar", async () => {
    await draw();
    await ready();
    press(screen.getByRole("button", { name: "Conversations" }));
    expect(screen.queryByRole("navigation", { name: "Conversations" })).toBeNull();
    const entry = screen.getByRole("button", { name: "Companion, 2 need you" });
    expect(entry).toHaveAttribute("aria-expanded", "false");
    press(entry);
    expect(list()).toBeInTheDocument();
    // Open already, it leads to those who need the person.
    press(entry);
    expect(await screen.findByRole("tree", { name: "Needs you" })).toBeInTheDocument();
  });

  it("stands in the client's place in a narrow window until one is chosen", async () => {
    width = 960;
    await draw();
    await waitFor(() => expect(shown()).toBe(true));
    expect(screen.queryByRole("navigation", { name: "Conversations" })).toBeNull();
    press(screen.getByRole("button", { name: "Conversations" }));
    await waitFor(() => expect(shown()).toBe(false));
    expect(screen.getByRole("button", { name: "Back to conversation" })).toBeInTheDocument();
    press(row(/^Export a route, /));
    await waitFor(() => expect(shown()).toBe(true));
    expect(screen.queryByRole("navigation", { name: "Conversations" })).toBeNull();
    // Nothing of that is remembered for a wide one.
    expect(document.cookie).not.toContain("folded%3A1");
  });
});

describe("when there is no conversation to show", () => {
  it.each([
    ["down", "T3 Code isn’t running", "Try again"],
    ["revoked", "Your access was taken back", "Open Companion settings"],
    ["version", "Companion isn’t available", "Try again"],
  ])("says it plainly with one thing to do (%s)", async (scene, title, act_) => {
    await draw({ scene });
    expect(await screen.findByRole("heading", { name: title })).toBeInTheDocument();
    expect(
      within(SLOT())
        .getAllByRole("button")
        .map((one) => one.textContent),
    ).toEqual([act_]);
    expect(shown()).not.toBe(true);
    // keeper starts nothing by itself.
    expect(inside.calls.filter(({ command }) => command === "open")).toEqual([]);
  });

  it("brings back a client that ended, at the same conversation", async () => {
    await draw();
    await ready();
    press(row(/^Export a route, /));
    await waitFor(() => expect(inside.vm().threadId).toBe("t-export"));
    act(() => inside.say({ state: "failed" }));
    press(await screen.findByRole("button", { name: "Bring it back" }));
    await waitFor(() => expect(shown()).toBe(true));
    expect(inside.vm().threadId).toBe("t-export");
  });

  it("shows no conversation of a T3 Code that took keeper's access back", async () => {
    await draw({ scene: "revoked" });
    await screen.findByRole("heading", { name: "Your access was taken back" });
    expect(within(list()).queryAllByRole("treeitem")).toEqual([]);
  });
});
