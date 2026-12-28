/** The line at the right of a bar, on the real River in the shell's ground (all-in-river E04-REQ-02). */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { syncNow } from "@/lib/ipc/client";
import { publishedStore, showingStore, THE_LINE } from "@/lib/places/published";
import { chooseRoomSize } from "@/lib/room/rooms";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { accountStatusStore, OFFLINE_PILL_TEXT } from "@/lib/stores/account-status";
import { accountsStore } from "@/lib/stores/accounts";
import { homeStore } from "@/lib/stores/home";
import { incognitoStore } from "@/lib/stores/incognito";
import { settingsStoneStore } from "@/lib/stores/settings-stone";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { accountVm } from "@/test/account-fixture";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { homeVm } from "@/test/home-vm";
import { onAWideMap, standsOn } from "@/test/places-list-rig";
import { goToView, inTheShell, leaveRoom, mayLeave, roomBox } from "@/test/river-in-the-shell-rig";
import { settle } from "@/test/river-map-rig";
import { placesFixture } from "../../../dev/river-places-fixture";
import NeedsLine, { LINE_NEEDS_PX } from "./needs-line";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

const ipc = vi.hoisted(() => ({ offline: false, incognito: false }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  incognitoGetGlobal: async () => ipc.incognito,
  syncNow: vi.fn(async () => {}),
  filesSyncOverview: async () => {
    if (ipc.offline) throw { code: "x", message: "The drives did not answer.", retriable: false };
    return overviewFixture(domainFixture("garden", { drives: [driveFixture("main")] }));
  },
}));

onAWideMap();
afterEach(() => {
  Object.assign(ipc, { offline: false, incognito: false });
  incognitoStore.getState().clear();
  settingsStoneStore.setState(settingsStoneStore.getInitialState(), true);
  finish.mockClear();
  accountStore.setState({ vm: NO_ACCOUNT });
  accountsStore.setState({ accounts: [] });
  accountStatusStore.getState().reset();
  settingsUiStore.getState().clearReveal();
});

const [recorded, ...others] = placesFixture(0);
const finish = vi.fn(() => null);
const record = (reading: PlaceVm["reading"]): PlaceVm => ({
  ...recorded,
  reading,
  face: { ...recorded.face, acts: [{ id: "finish", label: "Finish and save", run: finish }] },
});
const quiet = record({ tone: "quiet", text: "10 saved" });
const runs = record({
  tone: "live",
  text: "Recording, 1 minute",
  clock: { baseMs: 61_000, sinceMs: null },
});
const publish = (place: PlaceVm) =>
  act(() => publishedStore.setState({ places: [place, ...others] }));
const open = async (now = quiet) => {
  await inTheShell({ places: [now, ...others], more: { Line: NeedsLine } });
  // Its first question to the drives and to the switch is answered.
  await settle();
};
const line = () => document.querySelector(".journey-topline > .needs-line") as HTMLElement;
const said = () => within(line()).getByRole("status").textContent;
/** What tells of incognito, and of nothing else. */
const toldOfIncognito = () => line().querySelector("[aria-live]")?.textContent;
const stop = () => within(line()).getByRole("button", { name: "Stop the recording and save it" });
const go = () => within(line()).queryByRole("button", { name: /^(Recording|Sync|Incognito)/ });

describe("the line", () => {
  it("is empty on an ordinary day, and says the change to a trouble, a recording and back once each", async () => {
    await open();
    expect(said()).toBe("");
    expect(within(line()).queryByRole("button")).toBeNull();
    const bar = [...(line().parentElement as HTMLElement).children];

    act(() => incognitoStore.getState().applyGlobal(true));
    expect(toldOfIncognito()).toBe("Incognito by default");
    // On the map its word, and it is called by the name of the switch: an account or a chat may have its own.
    expect(go()).toHaveAccessibleName("Incognito by default");
    expect(go()).toHaveTextContent(/^Incognito$/);
    publish(
      record({ tone: "live", text: "Recording, 1 minute", clock: { baseMs: 0, sinceMs: 1 } }),
    );
    expect(said()).toBe("Recording");
    // The clock is seen and not heard.
    expect(go()).toHaveAccessibleName("Recording");
    expect(line().querySelector(".needs-clock")).toHaveAttribute("aria-hidden", "true");
    publish(quiet);
    expect(said()).toBe("");
    expect(toldOfIncognito()).toBe("Incognito by default");
    act(() => incognitoStore.getState().applyGlobal(false));
    expect(toldOfIncognito()).toBe("");
    // Nothing beside it came, went or changed its place.
    expect([...(line().parentElement as HTMLElement).children]).toEqual(bar);
  });

  it("says a sync in trouble until a recording runs", async () => {
    ipc.offline = true;
    await open();
    await waitFor(() => expect(said()).toBe("Sync: not checked"));
    publish(runs);
    expect(said()).toBe("Recording paused");
    publish(quiet);
    expect(said()).toBe("Sync: not checked");
    fireEvent.click(go() as HTMLElement);
    await waitFor(() => expect(standsOn()).toBe("sync"));
  });

  it("stops the recording, and the focus stays with the line and then goes to Options", async () => {
    await open(runs);
    await settle(520);
    stop().focus();
    fireEvent.click(stop());
    expect(finish).toHaveBeenCalledOnce();
    publish(record({ tone: "live", text: "Saving" }));
    expect(said()).toBe("Recording: saving");
    expect(go()).toHaveFocus();
    publish(quiet);
    expect(screen.getByRole("button", { name: "Options" })).toHaveFocus();
  });

  it("hears no Stop in the half second after it came: that press was for what stood there", async () => {
    await open();
    // Pressed on what stood there before, and let go on what stands there now.
    fireEvent.pointerDown(line(), { pointerId: 7 });
    publish(runs);
    fireEvent.click(stop());
    expect(finish).not.toHaveBeenCalled();
    await settle(520);
    fireEvent.click(stop());
    expect(finish).not.toHaveBeenCalled();
    fireEvent.pointerUp(line(), { pointerId: 7 });
    await settle(520);
    // The seconds that count make nothing new of it.
    publish(record({ ...runs.reading, clock: { baseMs: 3_600_000, sinceMs: null } }));
    fireEvent.click(stop());
    expect(finish).toHaveBeenCalledOnce();
  });

  it("takes the focus from nobody who has let go of it", async () => {
    await open(runs);
    (go() as HTMLElement).focus();
    act(() => (go() as HTMLElement).blur());
    publish(record({ ...runs.reading, clock: { baseMs: 90_000, sinceMs: null } }));
    expect(document.body).toHaveFocus();
  });

  it("leads to the recording and to the switch, and asks the view that stands there first", async () => {
    await open(runs);
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    mayLeave.answer = async () => false;
    fireEvent.click(go() as HTMLElement);
    await settle();
    expect(roomBox()?.dataset.room).toBe("files");
    mayLeave.answer = null;
    fireEvent.click(go() as HTMLElement);
    await waitFor(() => expect(standsOn()).toBe("recordings"));

    act(() => incognitoStore.getState().applyGlobal(true));
    publish(quiet);
    fireEvent.click(go() as HTMLElement);
    await waitFor(() => expect(standsOn()).toBe("settings"));
    await waitFor(() =>
      expect(settingsStoneStore.getState()).toMatchObject({
        focusSection: "privacy",
        focusId: "incognito-global",
      }),
    );
  });

  it("knows incognito from the start, though nobody opened Settings or a chat", async () => {
    ipc.incognito = true;
    await open();
    expect(toldOfIncognito()).toBe("Incognito by default");
  });

  it("has what it speaks of asked for wherever the person is, and nothing else", async () => {
    await open();
    goToView("files");
    act(() => chooseRoomSize("files", true));
    expect(showingStore.getState().ids).toContain(THE_LINE);
    await leaveRoom();
    expect(showingStore.getState().ids).toContain(THE_LINE);
  });

  it("stands at the right of a room's bar in full screen too", async () => {
    await open(runs);
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    expect(roomBox()?.querySelector(".needs-line")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    const inBar = within(roomBox() as HTMLElement);
    expect(await inBar.findByRole("button", { name: "Recording paused" })).toBeInTheDocument();
    fireEvent.click(inBar.getByRole("button", { name: "Recording paused" }));
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    expect(roomBox()).toBeNull();
  });
});

describe("the keeper account and Chats", () => {
  const GRANT = "Sign in again to keep your settings in sync.";
  const BLOCKED = "Your Acme account does not have the keeper role. Ask your administrator.";
  const account = (state: "needsSignIn" | "blocked" | "offline" | "ready", sentence: string) =>
    act(() => accountStore.setState({ vm: accountVm({ state, sentence }) }));
  const chatsAre = (status: "offline" | "online") =>
    act(() => {
      accountsStore.setState({
        accounts: [
          {
            accountId: "a",
            userId: "@alice:example.org",
            homeserverUrl: "https://matrix.example.org/",
            hueIndex: 0,
            provider: "password",
          },
        ],
      });
      accountStatusStore.getState().setStatus("a", status);
    });
  const press = () =>
    fireEvent.click(line().querySelector<HTMLElement>(".needs-go") as HTMLElement);

  it("are said in the words of the menu's foot, below a recording, one at a time", async () => {
    await open(runs);
    chatsAre("offline");
    account("needsSignIn", GRANT);
    expect(said()).toBe("Recording paused");
    publish(quiet);
    expect(said()).toBe(GRANT);
    // What passes comes before what nobody at this computer can change.
    account("blocked", BLOCKED);
    expect(said()).toBe(OFFLINE_PILL_TEXT);
    chatsAre("online");
    expect(said()).toBe(BLOCKED);
    // The map's bar has room for a word of it, and says all of it to who hears it and where the pointer rests.
    const shown = line().querySelector(".needs-go") as HTMLElement;
    expect(shown).toHaveTextContent(/^Account blocked$/);
    expect(shown).toHaveAccessibleName(`Account blocked. ${BLOCKED}`);
    expect(shown.title).toContain(BLOCKED);
    account("ready", "Up to date.");
    expect(said()).toBe("");
    account("offline", "Offline. These settings are of yesterday.");
    expect(said()).toBe("Offline. These settings are of yesterday.");
  });

  it.each([
    "needsSignIn",
    "blocked",
    "offline",
  ] as const)("leads from an account that is %s to that account in Settings", async (state) => {
    await open();
    account(state, GRANT);
    press();
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("settings"));
    expect(settingsUiStore.getState().reveal?.section).toBe("account");
  });

  it("leads from no connection to Chats, and tries again", async () => {
    await open();
    chatsAre("offline");
    press();
    await waitFor(() => expect(standsOn()).toBe("messages"));
    expect(syncNow).toHaveBeenCalledOnce();
  });

  it("are read whole in the bar of a room, which has the space, and in Options", async () => {
    await open();
    account("blocked", BLOCKED);
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    const inBar = within(roomBox() as HTMLElement);
    expect(await inBar.findByText(BLOCKED, { selector: ".needs-words" })).toBeInTheDocument();
  });

  it("says nothing of Chats on a device that has none", async () => {
    await open();
    chatsAre("offline");
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] })));
    expect(said()).toBe("");
  });
});

describe("incognito", () => {
  const beside = () => within(line()).queryByRole("button", { name: "Also incognito by default" });

  it("stays in sight beside whatever else has the line, is told as it comes, and leads to its switch", async () => {
    ipc.offline = true;
    await open();
    await waitFor(() => expect(said()).toBe("Sync: not checked"));
    expect(beside()).toBeNull();
    act(() => incognitoStore.getState().applyGlobal(true));
    expect(toldOfIncognito()).toBe("Incognito by default");
    expect(said()).toBe("Sync: not checked");
    publish(runs);
    expect(beside()).toHaveTextContent(/^Incognito$/);
    fireEvent.click(beside() as HTMLElement);
    await waitFor(() => expect(settingsStoneStore.getState().focusId).toBe("incognito-global"));

    act(() => incognitoStore.getState().applyGlobal(false));
    expect(beside()).toBeNull();
  });

  it("is told once, whether it has the line or stands beside another", async () => {
    await open();
    const regions = [...line().querySelectorAll('[role="status"], [aria-live]')];
    expect(regions).toHaveLength(2);
    /** What each region said, as it said it: all that changed is told at once when somebody waits, and so after every step. */
    const heard: string[] = [];
    const follow = new MutationObserver((changes) => {
      for (const region of new Set(
        changes.map(({ target }) => regions.find((r) => r.contains(target))),
      ))
        if (region?.textContent) heard.push(region.textContent);
    });
    follow.observe(line(), { childList: true, characterData: true, subtree: true });
    const waits = () => act(async () => {});
    act(() => incognitoStore.getState().applyGlobal(true));
    await waits();
    for (const places of [runs, quiet, runs]) {
      publish(places);
      await waits();
    }
    follow.disconnect();
    expect(heard).toEqual(["Incognito by default", "Recording paused", "Recording paused"]);
    expect(regions.map((one) => one.textContent)).toEqual([
      "Recording paused",
      "Incognito by default",
    ]);
    expect(regions.every((one) => one.isConnected)).toBe(true);
  });

  it("stands in the bar of a room in full screen too", async () => {
    await open(runs);
    act(() => incognitoStore.getState().applyGlobal(true));
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    const inBar = within(roomBox() as HTMLElement);
    expect(
      await inBar.findByRole("button", { name: "Also incognito by default" }),
    ).toBeInTheDocument();
  });
});

describe("where there is no room for it", () => {
  const entries = () =>
    within(screen.getByRole("menu"))
      .getAllByRole("menuitem")
      .map((item) => item.textContent);

  /** The map is `px` wide: what the bar of the map stands in says it. */
  const wide = (px: number) => {
    vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
      if (this.classList.contains("journey-plane")) return px;
      return this.querySelector(":scope > .journey-topline") === null ? 0 : px;
    });
  };
  const options = () => screen.getByRole("button", { name: /^Options/ });

  it("stands in words from 1150 px on", async () => {
    wide(LINE_NEEDS_PX);
    await open(runs);
    expect(line()).not.toHaveAttribute("data-folded");
    fireEvent.click(options());
    await screen.findByRole("menu");
    expect(entries()).not.toContain("Recording paused");
  });

  it("is a mark on Options below that, which says it, and its menu begins with it", async () => {
    wide(LINE_NEEDS_PX - 1);
    await open(runs);
    expect(line()).toHaveAttribute("data-folded");
    expect(document.getElementById("journey-options-need")).toHaveTextContent("Recording paused");
    fireEvent.click(options());
    await screen.findByRole("menu");
    expect(entries().slice(0, 2)).toEqual(["Recording paused", "Stop the recording"]);
    fireEvent.click(within(screen.getByRole("menu")).getAllByRole("menuitem")[0]);
    await waitFor(() => expect(standsOn()).toBe("recordings"));
  });

  it("has a second mark for incognito, which Options says and leads to as well", async () => {
    wide(LINE_NEEDS_PX - 1);
    await open(runs);
    act(() => incognitoStore.getState().applyGlobal(true));
    expect(line().querySelectorAll(".needs-mark")).toHaveLength(2);
    expect(document.getElementById("journey-options-need")).toHaveTextContent(
      "Recording paused, Incognito by default",
    );
    fireEvent.click(options());
    await screen.findByRole("menu");
    expect(entries().slice(0, 3)).toEqual([
      "Recording paused",
      "Stop the recording",
      "Incognito by default",
    ]);
    fireEvent.click(within(screen.getByRole("menu")).getAllByRole("menuitem")[2]);
    await waitFor(() => expect(settingsStoneStore.getState().focusId).toBe("incognito-global"));
  });
});

describe("what it is drawn in", () => {
  // The River's colours are for dark art, in either theme; the bar of a room and what stands for a failed map have keeper's.
  it.each([
    "./needs-line.css",
    "../../components/graph-journey/places/places-list.css",
  ])("wears the River's colours on the map alone: %s", (file) => {
    const css = readFileSync(resolve(__dirname, file), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(([, , body]) =>
      /var\(--(river|journey|place)-/.test(body),
    );
    expect(rules.length).toBeGreaterThan(0);
    for (const [, selector] of rules) expect(selector.trim()).toMatch(/^\.journey-/);
  });
});

describe("the button Places", () => {
  it("is named with how many need the person, as the menu counts them", async () => {
    await open();
    const waiting = others.filter(({ reading }) => reading.tone === "warn").length;
    expect(waiting).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: /^Places \d/ })).toHaveAccessibleName(
      `Places ${waiting} ${waiting === 1 ? "needs" : "need"} you`,
    );
  });
});
