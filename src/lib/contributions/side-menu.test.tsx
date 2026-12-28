/**
 * The side menu is hidden until somebody asks for it, and nobody is locked in by that (all-in-river E04-REQ-04): keeper's real shell
 * with the real River under it. The rule itself has its table in `side-menu.test.ts`; here each case is a window.
 */
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { ComponentProps } from "react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SidebarPane } from "@/components/layout/sidebar-pane";

const menu = vi.hoisted(() => ({ drawn: 0 }));
vi.mock("@/components/layout/sidebar-pane", async (original) => {
  const real = await original<{ SidebarPane: typeof SidebarPane }>();
  return {
    ...real,
    SidebarPane: (props: ComponentProps<typeof SidebarPane>) => {
      menu.drawn += 1;
      return <real.SidebarPane {...props} />;
    },
  };
});
vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  encryptionPosture: async () => false,
  configLayers: async () => ({ tiers: [], faults: [], overrides: [] }),
  incognitoGetGlobal: async () => false,
  incognitoGetAccount: async () => null,
  dndGetGlobal: async () => false,
}));
vi.mock("@/components/keeperbook/keeperbook-view", () => ({
  default: () => <section aria-label="The shelf" />,
}));

import { AppToaster } from "@/components/layout/app-toaster";
import { BackgroundSection } from "@/components/settings/settings-dialog";
import { readCookies } from "@/components/ui/cookie-writer";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { AccountVm } from "@/lib/ipc/client";
import { drawnStore } from "@/lib/places/published";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { chooseRoomSize } from "@/lib/room/rooms";
import { FIRST_TIME_MS } from "@/lib/side-menu";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { accountDialogsStore } from "@/lib/stores/account-dialogs";
import { accountsStore } from "@/lib/stores/accounts";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { type PrimaryView, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import {
  MAP_COMES_MS,
  readSideMenuForTest,
  showSideMenu,
  sideMenuStore,
} from "@/lib/stores/side-menu";
import {
  readSidebarFold,
  resetSidebarFoldForTest,
  sidebarFoldCookie,
} from "@/lib/stores/sidebar-fold";
import {
  enterRow,
  list,
  onAWideMap,
  ownBack,
  button as placesButton,
  press,
  standsOn,
} from "@/test/places-list-rig";
import { roomBox } from "@/test/river-in-the-shell-rig";
import { settle } from "@/test/river-map-rig";
import {
  drawShell,
  mapStands,
  menuChord,
  sideMenu,
  sideMenuKept,
  tabTo,
} from "@/test/shell-on-the-river";

const bob: AccountVm = {
  accountId: "id-bob",
  userId: "@bob:example.org",
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
};

onAWideMap();
beforeEach(() => {
  sideMenuKept();
  menu.drawn = 0;
});
afterEach(() => {
  toast.dismiss();
  cleanup();
  drawnStore.setState({ drawn: false });
  vi.useRealTimers();
  sideMenuKept();
  resetSidebarFoldForTest();
  accountsStore.setState({ accounts: [], filterAccountId: null });
  accountDialogsStore.getState().close();
  accountStore.setState({ vm: NO_ACCOUNT, mirrorStatus: "pending", awaitingSubscription: true });
  hqHolderStore.setState({ holder: undefined, status: "pending" });
});

const goTo = (view: string) => act(() => primaryViewStore.getState().setView(view as PrimaryView));
const options = () => screen.getByRole("button", { name: /^Options/ });
const words = () =>
  screen
    .getAllByRole("status")
    .map((one) => one.textContent)
    .filter((text) => text?.startsWith("The side menu"));
const entry = () => screen.getByRole("menuitemcheckbox", { name: /^Side menu/ });
const setting = () => screen.getByRole("switch", { name: "Show side menu" });

describe("a start", () => {
  it("without a choice draws no menu at any moment", async () => {
    drawShell();
    await mapStands();
    await settle();
    expect(menu.drawn).toBe(0);
    expect(placesButton()).toBeVisible();
  });

  it("with the menu chosen has it in the first drawing, folded as it was left", async () => {
    sideMenuKept(true);
    // biome-ignore lint/suspicious/noDocumentCookie: arranging cookie state is this test's subject
    document.cookie = sidebarFoldCookie({ menu: true, groups: { spaces: true, networks: false } });
    drawShell();
    expect(sideMenu()).toBeInTheDocument();
    expect(sideMenu()).toHaveClass("w-12");
    await mapStands();
    expect(sideMenu()).toBeInTheDocument();
  });

  it("does not touch how the menu is folded while it is hidden and as it comes back", async () => {
    const fold = { menu: true, groups: { spaces: false, networks: true } };
    // biome-ignore lint/suspicious/noDocumentCookie: arranging cookie state is this test's subject
    document.cookie = sidebarFoldCookie(fold);
    drawShell();
    await mapStands();
    menuChord();
    expect(sideMenu()).toHaveClass("w-12");
    menuChord();
    expect(readSidebarFold(document.cookie)).toEqual(fold);
  });
});

describe("the first time", () => {
  const notice = () => toast.getToasts().find(({ id }) => id === "side-menu-hidden");
  const told = () => screen.queryByText(/^The side menu is hidden\. Places has every view/);
  /** The map says that it has drawn through the port of its places. */
  const start = () => drawShell({ beside: <AppToaster />, says: true });

  it("says once on a device that the menu is hidden and how it comes back, and goes by itself", async () => {
    const first = start();
    await mapStands();
    expect(await screen.findByText(/^The side menu is hidden/)).toHaveTextContent(
      "The side menu is hidden. Places has every view, and Alt Shift B brings the menu back.",
    );
    expect(notice()).toMatchObject({ duration: FIRST_TIME_MS });
    toast.dismiss();
    first.unmount();
    readSideMenuForTest();
    start();
    await mapStands();
    await settle();
    expect(told()).toBeNull();
    expect(sideMenu()).toBeNull();
  });

  it("brings the menu back by its button, as it was folded, and for good", async () => {
    const fold = { menu: true, groups: { spaces: true, networks: false } };
    // biome-ignore lint/suspicious/noDocumentCookie: arranging cookie state is this test's subject
    document.cookie = sidebarFoldCookie(fold);
    start();
    await mapStands();
    fireEvent.click(await screen.findByRole("button", { name: "Show it" }));
    expect(sideMenu()).toHaveClass("w-12");
    expect(readSidebarFold(document.cookie)).toEqual(fold);
    readSideMenuForTest();
    expect(sideMenuStore.getState()).toMatchObject({ shown: true, told: true });
  });

  it.each([
    ["the chord", () => menuChord()],
    ["the setting", () => showSideMenu(true)],
    ["the rule, for the map failed", () => riverFailureStore.getState().setFailed(true)],
  ])("goes at once as the menu is shown by %s", async (_, show) => {
    start();
    await mapStands();
    expect(await screen.findByText(/^The side menu is hidden/)).toBeInTheDocument();
    act(() => void show());
    expect(sideMenu()).toBeInTheDocument();
    await waitFor(() => expect(told()).toBeNull());
  });

  it("is not said where the menu stands, nor to whoever has moved it", async () => {
    sideMenuKept(true);
    start();
    await mapStands();
    await settle();
    expect(told()).toBeNull();
    menuChord();
    await settle();
    expect(sideMenu()).toBeNull();
    expect(told()).toBeNull();
  });

  it("waits for a window that somebody can see", async () => {
    const seen = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    start();
    await mapStands();
    await settle();
    expect(told()).toBeNull();
    seen.mockReturnValue("visible");
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(await screen.findByText(/^The side menu is hidden/)).toBeInTheDocument();
  });
});

describe("shown and hidden again", () => {
  it("by the chord, Options and the setting, with one state in all three and after a restart", async () => {
    const both = () =>
      drawShell({
        beside: (
          <TooltipProvider>
            <BackgroundSection open />
          </TooltipProvider>
        ),
      });
    const drawn = both();
    await mapStands();
    expect(setting()).not.toBeChecked();

    menuChord();
    expect(sideMenu()).toBeInTheDocument();
    expect(words()).toEqual(["The side menu is shown."]);
    expect(setting()).toBeChecked();

    fireEvent.click(options());
    await screen.findByRole("menu");
    expect(entry()).toBeChecked();
    fireEvent.click(entry());
    expect(sideMenu()).toBeNull();
    expect(words()).toEqual(["The side menu is hidden."]);
    expect(setting()).not.toBeChecked();

    // The switch says itself how it stands: nothing is said a second time.
    fireEvent.click(setting());
    expect(sideMenu()).toBeInTheDocument();
    expect(words()).toEqual([]);

    drawn.unmount();
    sideMenuStore.setState({ shown: false });
    readSideMenuForTest();
    both();
    expect(sideMenu()).toBeInTheDocument();
    await mapStands();
    fireEvent.click(setting());
    expect(sideMenu()).toBeNull();
    expect(readCookies()).toContain("shown%3A0%7Ctold%3A1");
  });

  it("from a text field too, and not where an editor took the key, a key is held or a question stands", async () => {
    drawShell({ beside: <textarea aria-label="Words" /> });
    await mapStands();
    const field = screen.getByRole("textbox", { name: "Words" });
    field.focus();
    menuChord(field);
    expect(sideMenu()).toBeInTheDocument();
    // Showing it takes the cursor from nobody.
    expect(field).toHaveFocus();
    fireEvent.keyDown(field, { key: "B", altKey: true, shiftKey: true, repeat: true });
    expect(sideMenu()).toBeInTheDocument();

    const takes = (event: KeyboardEvent) => event.preventDefault();
    field.addEventListener("keydown", takes);
    menuChord(field);
    expect(sideMenu()).toBeInTheDocument();
    field.removeEventListener("keydown", takes);

    // The conversations' own key is another one.
    fireEvent.keyDown(field, { key: "b", altKey: true });
    expect(sideMenu()).toBeInTheDocument();

    act(() => accountsStore.getState().hydrateAll([bob]));
    act(() => accountDialogsStore.getState().ask({ what: "sign-out", accountId: bob.accountId }));
    await screen.findByRole("alertdialog");
    menuChord();
    expect(sideMenuStore.getState().shown).toBe(true);
  });
});

describe("where nothing else leads out the menu stands, whatever was chosen", () => {
  it("as the map fails, and goes again once it is back", async () => {
    drawShell();
    await mapStands();
    act(() => riverFailureStore.getState().setFailed(true));
    expect(sideMenu()).toBeInTheDocument();
    expect(sideMenuStore.getState().shown).toBe(false);
    act(() => riverFailureStore.getState().setFailed(false));
    expect(sideMenu()).toBeNull();
  });

  it("where this device's home hides the River, from the first drawing on", () => {
    drawShell({ view: "sync", hides: ["journey"] });
    expect(sideMenu()).toBeInTheDocument();
  });

  it("beside Keeperbook, and is gone again on the River", async () => {
    drawShell();
    await mapStands();
    goTo("keeperbook");
    expect(sideMenu()).toBeInTheDocument();
    await screen.findByRole("region", { name: "The shelf" });
    goTo(RIVER_VIEW);
    expect(sideMenu()).toBeNull();
  });

  it("beside a view whose room could not be drawn", async () => {
    drawShell();
    await mapStands();
    act(() => riverGroundStore.setState({ roomless: true }));
    expect(sideMenu()).toBeInTheDocument();
  });

  /** What Rust answers first: the drives are not bound yet, and there is no River (`shell_registry.rs`). */
  const beforeTheDrives = () => {
    const { registry } = shellRegistryStore.getState();
    if (registry === null) throw new Error("the test's own registry is missing");
    shellRegistryStore
      .getState()
      .applyRegistry({ ...registry, views: registry.views.filter(({ id }) => id !== RIVER_VIEW) });
    return registry;
  };

  it("not at a start, where the River joins a moment after the shell", async () => {
    const bound = beforeTheDrives();
    drawShell({ view: "inbox" });
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-yet",
    );
    await settle(300);
    act(() => shellRegistryStore.getState().applyRegistry(bound));
    goTo(RIVER_VIEW);
    await mapStands();
    await settle();
    expect(menu.drawn).toBe(0);
  });

  it("after two seconds without a River, and not a moment before", async () => {
    vi.useFakeTimers();
    const bound = beforeTheDrives();
    drawShell({ view: "inbox" });
    act(() => void vi.advanceTimersByTime(MAP_COMES_MS - 1));
    expect(menu.drawn).toBe(0);
    act(() => void vi.advanceTimersByTime(1));
    expect(sideMenu()).toBeInTheDocument();
    vi.useRealTimers();
    act(() => shellRegistryStore.getState().applyRegistry(bound));
    goTo(RIVER_VIEW);
    await mapStands();
    expect(sideMenu()).toBeNull();
  });

  it("at once where no drive can come, and where the River was there and went", async () => {
    const bound = beforeTheDrives();
    accountStore.getState().setSubscribedVm({ ...NO_ACCOUNT, revision: 1 });
    hqHolderStore.getState().setHolder({ kind: "nobody" });
    drawShell({ view: "inbox" });
    expect(sideMenu()).toBeInTheDocument();
    act(() => shellRegistryStore.getState().applyRegistry(bound));
    goTo(RIVER_VIEW);
    await mapStands();
    expect(sideMenu()).toBeNull();
    act(() => hqHolderStore.getState().setHolder(undefined));
    goTo("inbox");
    act(() => void beforeTheDrives());
    expect(sideMenu()).toBeInTheDocument();
  });

  it("says so to whoever presses its chord there", async () => {
    drawShell();
    await mapStands();
    goTo("keeperbook");
    menuChord();
    expect(sideMenuStore.getState()).toMatchObject({ shown: true, said: "" });
    menuChord();
    expect(sideMenu()).toBeInTheDocument();
    expect(sideMenuStore.getState()).toMatchObject({ shown: false, said: "" });
  });
});

describe("where the keyboard is as the menu goes", () => {
  it("gives it to the stone, and in a view to where they were in it", async () => {
    sideMenuKept(true);
    drawShell();
    await mapStands();
    const inMenu = () => within(sideMenu() as HTMLElement).getByRole("button", { name: "Files" });
    inMenu().focus();
    menuChord();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        document.querySelector('[data-place="river"] [data-stone-button]'),
      ),
    );

    menuChord();
    expect(document.activeElement).toHaveAttribute("data-stone-button");
    goTo("sync");
    await waitFor(() => expect(roomBox()).not.toBeNull());
    inMenu().focus();
    menuChord();
    await waitFor(() => expect(roomBox()).toContainElement(document.activeElement as HTMLElement));
  });

  it("gives it back to the line they were writing, when they came from there", async () => {
    sideMenuKept(true);
    drawShell({ beside: <textarea aria-label="Words" /> });
    await mapStands();
    const field = screen.getByRole("textbox", { name: "Words" });
    const menu = within(sideMenu() as HTMLElement);
    field.focus();
    menu.getByRole("button", { name: "Files" }).focus();
    menu.getByRole("button", { name: "Settings" }).focus();
    menuChord();
    await waitFor(() => expect(field).toHaveFocus());
  });

  it("takes a list of choices that is open with it, and leaves a dialog that is open where it is", async () => {
    sideMenuKept(true);
    accountsStore.getState().hydrateAll([bob]);
    drawShell();
    await mapStands();
    const opener = screen.getByRole("button", { name: `Account menu for ${bob.userId}` });
    opener.focus();
    fireEvent.pointerDown(opener, { button: 0, ctrlKey: false });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Sign out…" }));
    const dialog = await screen.findByRole("alertdialog");
    const cancel = within(dialog).getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(dialog).toContainElement(document.activeElement as HTMLElement));
    act(() => showSideMenu(false));
    expect(sideMenu()).toBeNull();
    await settle();
    expect(dialog).toBeInTheDocument();
    expect(dialog).toContainElement(document.activeElement as HTMLElement);
    // What opened it is gone: the stone has the focus then, and not nothing.
    fireEvent.click(cancel);
    await waitFor(() => expect(document.activeElement).toHaveAttribute("data-stone-button"));

    act(() => showSideMenu(true));
    const again = screen.getByRole("button", { name: `Account menu for ${bob.userId}` });
    again.focus();
    fireEvent.pointerDown(again, { button: 0, ctrlKey: false });
    const item = await screen.findByRole("menuitem", { name: "Sign out…" });
    item.focus();
    menuChord(item);
    expect(screen.queryByRole("menu")).toBeNull();
    await waitFor(() => expect(document.activeElement).toHaveAttribute("data-stone-button"));
  });
});

describe("without the menu, by the keyboard alone", () => {
  /** What the menu draws here, but for the River they are on. */
  const rows = () =>
    presentViews(shellRegistryStore.getState().registry, capabilitiesStore.getState(), []).filter(
      ({ id }) => id !== RIVER_VIEW,
    );

  it("leads to each row of the menu, from the map and from a view in full screen", async () => {
    drawShell();
    await mapStands();
    const all = rows();
    expect(all.length).toBeGreaterThan(8);
    for (const { id, title } of all) {
      const inView = roomBox();
      // In full screen the view's own bar has the button, once that came.
      const places =
        inView?.dataset.size === "full"
          ? await within(inView).findByRole("button", { name: /^Places/ })
          : placesButton();
      tabTo(() => places);
      enterRow();
      await screen.findByRole("list", { name: "Places" });
      for (const letter of title.slice(0, 8)) press(letter);
      await waitFor(() =>
        expect((document.activeElement as HTMLElement).dataset.listed).toBe(`view:${id}`),
      );
      const listed = document.activeElement as HTMLElement;
      // A thing with a stone goes there; its view is the row's second act, by Shift Enter.
      const isRoom = within(listed.closest(".places-row") as HTMLElement).queryByRole("button", {
        name: /^Full screen/,
      });
      if (isRoom === null) enterRow();
      else press("Enter", { shiftKey: true });
      await waitFor(() => expect(primaryViewStore.getState().view).toBe(id));
      expect(list()).toBeNull();
      if (id === "keeperbook") {
        // Their own view has no `Places` yet: the menu is there, and leads out.
        const river = within(sideMenu() as HTMLElement).getByRole("button", { name: "River" });
        tabTo(() => river);
        fireEvent.click(river);
        await mapStands();
        continue;
      }
      expect(sideMenu()).toBeNull();
      await waitFor(() => expect(roomBox()?.dataset.room).toBe(id));
      await settle(0);
    }
    // A dozen views, each with its pane.
  }, 90_000);

  it("leads to every act of the menu's foot by Options", async () => {
    accountsStore.getState().hydrateAll([bob]);
    drawShell();
    await mapStands();
    tabTo(options);
    enterRow();
    await screen.findByRole("menu");
    const met = new Set<string>();
    const name = () => {
      const { activeElement: on } = document;
      return on?.getAttribute("aria-label") ?? on?.textContent ?? "";
    };
    for (let step = 0; step < 80 && !met.has(name()); step += 1) {
      met.add(name());
      if (name().startsWith(bob.userId)) press("ArrowRight");
      press("ArrowDown");
    }
    for (const act of [
      `Filter inbox to ${bob.userId}`,
      "Settings",
      "Sign out…",
      "Add account",
      "Incognito for everyone",
      "Do not disturb",
    ])
      expect([...met]).toContain(act);
    // With its chord beside it, as the map's own have theirs.
    expect([...met].some((one) => one.startsWith("Side menu"))).toBe(true);
    // Of one account, which says which of its three kinds it is once that was read.
    expect([...met].some((one) => /^Incognito(,|$)/.test(one))).toBe(true);
  });

  it("comes back to Options from a dialog it led to", async () => {
    accountsStore.getState().hydrateAll([bob]);
    drawShell();
    await mapStands();
    tabTo(options);
    enterRow();
    // Whatever gives the focus back waits until no key is down.
    const up = (key: string) => fireEvent.keyUp(window, { key, code: key });
    up("Enter");
    await screen.findByRole("menu");
    const item = () => document.activeElement?.textContent ?? "";
    for (let step = 0; step < 80 && item() !== "Sign out…"; step += 1) {
      if (item().startsWith(bob.userId)) press("ArrowRight");
      press("ArrowDown");
    }
    for (const key of ["ArrowRight", "ArrowDown"]) up(key);
    enterRow();
    up("Enter");
    const dialog = await screen.findByRole("alertdialog");
    await waitFor(() => expect(dialog).toContainElement(document.activeElement as HTMLElement));
    press("Escape");
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    up("Escape");
    await waitFor(() => expect(options()).toHaveFocus());
  });

  it("opens `Places` also where no drive is on this device", async () => {
    drawShell({ drives: { domains: [] } });
    await screen.findByText("No drive is on this device.");
    expect(sideMenu()).toBeNull();
    tabTo(placesButton);
    enterRow();
    expect(await screen.findByRole("list", { name: "Places" })).toBeInTheDocument();
    fireEvent.click(within(list() as HTMLElement).getByRole("button", { name: /^Files/ }));
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("files"));
  });

  it("goes from `Places` by any other way too where no drive is, and nothing opens under the list", async () => {
    drawShell({ drives: { domains: [] } });
    await screen.findByText("No drive is on this device.");
    tabTo(placesButton);
    enterRow();
    await screen.findByRole("list", { name: "Places" });
    press("6", { altKey: true });
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("notes"));
    await waitFor(() => expect(list()).toBeNull());
    // By the bar's own Back it is only closed.
    fireEvent.click(placesButton());
    await screen.findByRole("list", { name: "Places" });
    expect(ownBack()).toHaveTextContent("Back to Notes");
    press("ArrowLeft", { altKey: true });
    await waitFor(() => expect(list()).toBeNull());
    expect(primaryViewStore.getState().view).toBe("notes");
  });
});

describe("a phone and a tablet", () => {
  it("have their drawer, and hear and say nothing of this", async () => {
    // What a phone's build can do: none of a computer's own.
    drawShell({ view: "inbox", can: { trayIcon: false, notes: false }, says: true });
    act(() => drawnStore.setState({ drawn: true }));
    menuChord();
    await settle();
    expect(document.querySelector("[data-level]")).not.toBeNull();
    expect(menu.drawn).toBe(0);
    expect(sideMenuStore.getState()).toMatchObject({
      shown: false,
      told: false,
      stands: false,
      forced: false,
    });
  });
});

describe("the room it leaves", () => {
  const band = () => [...document.querySelectorAll("[data-tauri-drag-region]")];

  it("gives a Mac's band one colour, and two again beside the menu", async () => {
    drawShell({ can: { overlayTitleBar: true } });
    await mapStands();
    expect(band()).toHaveLength(1);
    expect(band()[0]).toHaveClass("bg-background", "flex-1");
    menuChord();
    expect(band()).toHaveLength(2);
    expect(band()[0]).toHaveClass("bg-sidebar");
  });

  it("keeps the view and the map mounted as it goes and comes", async () => {
    act(() => chooseRoomSize("sync", false));
    drawShell();
    await mapStands();
    goTo("sync");
    await waitFor(() => expect(roomBox()).not.toBeNull());
    const [view, map] = [roomBox(), document.querySelector(".journey-view")];
    menuChord();
    menuChord();
    expect(roomBox()).toBe(view);
    expect(document.querySelector(".journey-view")).toBe(map);
    expect(standsOn()).toBeNull();
  });
});
