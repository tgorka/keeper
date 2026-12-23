/**
 * Companion on the map (companion E01 S6, E01-REQ-15): what it says of the person's conversations in
 * every state, its rows' acts by hand and by keyboard, and the feed, which asks nothing while the
 * companion is off and waits for changes only while somebody looks.
 */
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), dismiss: vi.fn() }),
}));
vi.mock("@/lib/links/open-link", async (original) => ({
  ...(await original<typeof import("@/lib/links/open-link")>()),
  openKeeperLink: vi.fn(async () => true),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
  filesReadonlyList: vi.fn(),
  filesReadonlyRoots: vi.fn(async () => []),
  filesRoles: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  wireSettingsGet: vi.fn(),
  wireSettingsSet: vi.fn(),
}));

import { toast } from "sonner";
import { CompanionSection } from "@/components/companion/companion-section";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  companionOpen,
  filesReadonlyList,
  filesReadonlyRoots,
  filesRoles,
  wireSettingsGet,
  wireSettingsSet,
} from "@/lib/ipc/client";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import { openKeeperLink } from "@/lib/links/open-link";
import { resetCompanionForTest } from "@/lib/stores/companion";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { homeVm } from "@/test/home-vm";
import {
  COMPANION_SENTENCE,
  companionFake,
  companionPage,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";
import {
  type CompanionGo,
  CompanionPlace,
  type CompanionPlaceState,
  companionVm,
  LOOK_AGAIN_MS,
} from "./companion";
import { publishedStore, publishPlace, showPlaces } from "./published";

const NOW = new Date(2026, 11, 22, 14, 0).getTime();
const SAVED = "keeper://d/harbor/path/60-sessions/active/harbor/conversations/a.md";

const deeds = () =>
  ({
    open: vi.fn(),
    start: vi.fn(async () => null),
    organize: vi.fn(async () => null),
    save: vi.fn(async () => null),
    file: vi.fn(async () => null),
    shelf: vi.fn(),
    more: vi.fn(async () => null),
    settings: vi.fn(() => null),
  }) satisfies CompanionGo;

const stateOf = (parts: Partial<CompanionPlaceState> = {}): CompanionPlaceState => ({
  on: true,
  status: companionStatus(null),
  active: companionPage([]),
  shelf: "active",
  other: null,
  archived: null,
  acting: [],
  folders: [],
  messages: null,
  nowMs: NOW,
  go: deeds(),
  ...parts,
});
function here(parts: Partial<CompanionPlaceState> = {}): PlaceVm {
  const place = companionVm(stateOf(parts));
  if (place === null) throw new Error("Companion is not on the map");
  return place;
}
const labels = (place: PlaceVm, row = 0) => place.face.rows[row].acts?.map(({ label }) => label);
const withReason = (reason: CompanionReason) => ({ status: companionStatus(reason) });

describe("what Companion says", () => {
  it("counts who needs the person, else who works, else that all is quiet", () => {
    const idle = companionThread("idle");
    const working = ["a", "b", "c"].map((id) => companionThread(id, { state: "working" }));
    const waits = companionThread("w", { state: "needs_you", needs: "question" });
    expect(here().reading).toMatchObject({ tone: "quiet", text: "All quiet" });
    expect(here({ active: companionPage([idle]) }).reading.text).toBe("All quiet");
    expect(here({ active: companionPage([...working, idle]) }).reading).toMatchObject({
      tone: "live",
      text: "3 working",
    });
    expect(here({ active: companionPage([waits, ...working]) }).reading).toMatchObject({
      tone: "warn",
      text: "1 needs you",
      onlyFresh: true,
    });
    expect(here({ active: companionPage([waits, { ...waits, id: "x" }]) }).reading.text).toBe(
      "2 need you",
    );
    expect(here({ active: null }).reading.text).toBe("Not read yet");
  });

  it("says in words what each conversation does, never by its colour alone", () => {
    const place = here({
      active: companionPage([
        companionThread("q", { state: "needs_you", needs: "question" }),
        companionThread("p", { state: "needs_you", needs: "approval" }),
        companionThread("w", { state: "working", subagents: 1, pinned: true }),
        companionThread("f", { state: "failed", error: "No route." }),
        companionThread("s", { state: "snoozed", snoozedUntilMs: NOW + 26 * 3_600_000 }),
        companionThread("i", { title: " ", project: { id: "p", title: "", folder: "pier" } }),
      ]),
    });
    expect(place.face.rows.map(({ title, detail, tone }) => [title, detail, tone])).toEqual([
      ["q", "Asks you a question · Harbor plan", "warn"],
      ["p", "Needs your approval · Harbor plan", "warn"],
      ["w", "Working with 1 helper · Harbor plan · Pinned", "live"],
      ["f", "Failed: No route. · Harbor plan", "warn"],
      ["s", expect.stringMatching(/^Snoozed until \D*23\D* · Harbor plan$/), undefined],
      ["Untitled conversation", "pier", undefined],
    ]);
  });

  it("offers the three shelves with how many each holds, and what a row can do on each", () => {
    const counts = { active: 1, settled: 60, archived: 2 };
    const active = companionPage([companionThread("a")], { counts });
    // Before keeper read the archive nobody knows how many it holds: no zero is claimed.
    expect(here({ active }).face.choices?.[0].options[2].label).toBe("Archived");
    const place = here({ active, archived: 2 });
    expect(place.face.choices?.[0]).toMatchObject({
      label: "Conversations",
      value: "active",
      options: [{ label: "Active 1" }, { label: "Settled 60" }, { label: "Archived 2" }],
    });
    expect(labels(place)).toEqual(["Settle", "Archive", "Pin", "Save file"]);

    const settled = Array.from({ length: 50 }, (_, at) =>
      companionThread(`s${at}`, { state: "settled", pinned: at === 0, saved: at ? null : SAVED }),
    );
    const other = {
      shelf: "settled" as const,
      page: companionPage(settled, { counts, nextCursor: "50" }),
      failed: null,
    };
    const onSettled = here({ active, shelf: "settled", other });
    expect(onSettled.face.rows).toHaveLength(50);
    expect(labels(onSettled)).toEqual(["Reopen", "Archive", "Unpin", "Open file"]);
    expect(onSettled.face.note).toBe("The first 50 of 60.");
    expect(onSettled.face.acts.map(({ label }) => label)).toEqual([
      "Show more",
      "New conversation",
    ]);

    const archived = companionPage([companionThread("old", { state: "archived" })]);
    const onArchived = here({
      active,
      shelf: "archived",
      other: { shelf: "archived", page: archived, failed: null },
    });
    expect(labels(onArchived)).toEqual(["Restore", "Save file"]);
  });

  it("says that a shelf is being read, is empty, or could not be read", () => {
    const empty = (parts: Partial<CompanionPlaceState>) => here(parts).face.empty;
    expect(empty({})).toBe("No active conversations.");
    expect(empty({ shelf: "settled" })).toBe("Reading your conversations.");
    const none = companionPage([]);
    expect(empty({ shelf: "settled", other: { shelf: "settled", page: none, failed: null } })).toBe(
      "Nothing is settled yet.",
    );
    expect(
      empty({ shelf: "archived", other: { shelf: "archived", page: null, failed: "Not now." } }),
    ).toBe("Not now.");
    // With rows it is said under them.
    const page = companionPage([companionThread("a")]);
    const stale = here({ shelf: "settled", other: { shelf: "settled", page, failed: "Not now." } });
    expect([stale.face.rows.length, stale.face.note]).toEqual([1, "Not now."]);
  });

  it("offers nothing else on a conversation while something is done with it", () => {
    const rows = [companionThread("a", { saved: SAVED }), companionThread("b")];
    const place = here({ active: companionPage(rows), acting: ["a"] });
    const offs = place.face.rows.map(({ acts }) => acts?.map(({ id, off }) => [id, off ?? null]));
    const wait = "This conversation is being changed. Wait for that first.";
    expect(offs[0]).toEqual([
      ["settle", wait],
      ["archive", wait],
      ["pin", wait],
      ["file", null],
    ]);
    expect(offs[1]?.every(([, off]) => off === null)).toBe(true);
  });

  it("offers no save before the person chose what is saved", () => {
    const active = companionPage([companionThread("a")]);
    expect(labels(here({ active, ...withReason("no_consent") }))).not.toContain("Save file");
  });

  it.each([
    "readers_changed",
    "zone_not_kept",
    "disk",
  ] as const)("says why nothing is saved (%s), and leads to Settings", (reason) => {
    const go = deeds();
    const place = here({ ...withReason(reason), go });
    expect(place.face.lead).toBe(COMPANION_SENTENCE[reason]);
    place.face.acts.find(({ label }) => label === "Open Settings")?.run();
    expect(go.settings).toHaveBeenCalled();
  });

  it("keeps the last list with its age while the companion is down, and offers nothing of it", () => {
    const rows = [companionThread("a", { saved: SAVED }), companionThread("b")];
    const active = companionPage(rows, { live: false, asOfMs: NOW - 12 * 60_000 });
    const place = here({ active, ...withReason("not_running") });
    expect(place.reading).toMatchObject({ tone: "quiet", text: "Not running" });
    expect(place.face.lead).toBe(COMPANION_SENTENCE.not_running);
    expect(place.face.note).toMatch(/^This list was read 12 min\.? ago\.$/);
    expect(place.face.acts).toEqual([]);
    expect(place.face.rows.map(({ target }) => target)).toEqual([undefined, undefined]);
    // What is saved is a file here: it needs no companion.
    expect([labels(place, 0), labels(place, 1)]).toEqual([["Open file"], []]);
    // Connected, and not followed just now.
    expect(here({ active }).reading.text).toBe("Not up to date");
    // It runs, and keeper cannot use it: that is not said to be the same.
    expect(here({ active, ...withReason("wrong_version") }).reading.text).toBe("Needs an update");
    expect(here({ active, ...withReason("not_yours") }).reading.text).toBe("Not available");
  });

  it("is not on the map while it is off, not connected, or its access was taken back", () => {
    const active = companionPage([companionThread("a")]);
    expect(companionVm(stateOf({ on: false }))).toBeNull();
    expect(companionVm(stateOf({ on: null }))).toBeNull();
    expect(companionVm(stateOf({ status: null }))).toBeNull();
    for (const reason of ["not_connected", "revoked", "unavailable", "off"] as const) {
      expect(companionVm(stateOf({ active, ...withReason(reason) }))).toBeNull();
    }
    expect(companionVm(stateOf({ active: null, ...withReason("not_running") }))).toBeNull();
  });
});

describe("Companion's stone", () => {
  const stone = (place: PlaceVm) =>
    render(
      <ul aria-label="Stones">
        <PlaceStone
          place={place}
          bounds={{ left: 0, top: 0, width: 615, height: 540 }}
          cutout="outcrop-water"
          onlyFresh={false}
          onOnlyFresh={() => {}}
          pin={null}
          returnedTo={null}
          onRow={() => {}}
          onTarget={(target) => target.to === "elsewhere" && target.run()}
          driveOf={() => undefined}
        />
      </ul>,
    );
  afterEach(cleanup);

  it("names every act, reaches each by the keyboard, and breaks no rule of access", async () => {
    const go = deeds();
    stone(
      here({
        active: companionPage([
          companionThread("a", { title: "Berths", state: "needs_you", needs: "question" }),
          companionThread("b", { title: "Prices", state: "working" }),
        ]),
        go,
      }),
    );
    const { violations } = await axe.run(screen.getByRole("list", { name: "Stones" }));
    expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);

    const face = screen.getByRole("group", { name: "Companion" });
    const controls = [
      ...within(face).getAllByRole("button"),
      ...within(face).getAllByRole("link"),
      ...within(face).getAllByRole("radio", { checked: true }),
    ];
    for (const control of controls) {
      control.focus();
      expect(control, control.outerHTML.slice(0, 120)).toHaveFocus();
      expect(control.tabIndex).toBe(0);
      expect(control).toHaveAccessibleName();
    }
    const settle = within(face).getAllByRole("button", { name: "Settle" })[0];
    expect(settle).toHaveAccessibleDescription("Berths");
    fireEvent.click(settle);
    await act(async () => {});
    expect(go.organize).toHaveBeenCalledWith(expect.objectContaining({ id: "a" }), "settle");
    fireEvent.keyDown(within(face).getByRole("link", { name: /Berths/ }), { key: "Enter" });
    expect(go.open).toHaveBeenCalledWith("a");
    const shelf = within(face).getByRole("radio", { name: "Active 2" });
    fireEvent.keyDown(shelf, { key: "ArrowRight" });
    expect(go.shelf).toHaveBeenCalledWith("settled");
  });

  it("says the companion's own sentence where it refuses", async () => {
    const go = {
      ...deeds(),
      organize: vi.fn(() => Promise.reject({ code: "REFUSED", message: "It is running." })),
    };
    stone(here({ active: companionPage([companionThread("a")]), go }));
    fireEvent.click(screen.getByRole("button", { name: "Settle" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("It is running.");
  });
});

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const place = () => publishedStore.getState().places.find(({ id }) => id === "companion");
const later = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));

describe("the Companion feed", () => {
  let calls: string[] = [];
  const count = (operation: string) => calls.filter((one) => one === operation).length;
  const connect = (scene: string) => {
    const companion = companionFake(scene, Date.now());
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => {
        if (operation === "app.domains") return Promise.resolve({ domains: [] });
        calls.push(operation);
        return companion.call(operation, input);
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
    } as unknown as CoreClient);
    vi.mocked(wireSettingsGet).mockResolvedValue({
      companion: companion.on(),
      lockHolder: null,
    } as Awaited<ReturnType<typeof wireSettingsGet>>);
    return companion;
  };

  beforeEach(() => {
    vi.useFakeTimers();
    calls = [];
    resetCompanionForTest();
    vi.mocked(companionOpen).mockClear().mockResolvedValue(true);
    vi.mocked(filesReadonlyRoots).mockResolvedValue([]);
    primaryViewStore.getState().setView("graph");
    homeStore.getState().applyHome(homeVm());
  });
  afterEach(() => {
    cleanup();
    act(() => {
      showPlaces([]);
      publishPlace("messages", null);
    });
    resetCompanionForTest();
    resetCoreClientForTest();
    vi.useRealTimers();
  });

  it("asks nothing and shows nothing while the companion is off", async () => {
    connect("off");
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later(120_000);
    act(() => void window.dispatchEvent(new Event("focus")));
    await later(120_000);
    expect(place()).toBeUndefined();
    expect(calls).toEqual([]);
    expect(vi.mocked(filesReadonlyRoots)).not.toHaveBeenCalled();
  });

  it("looks once for whether there is a place, and waits for changes only while it is seen", async () => {
    connect("on");
    render(<CompanionPlace />);
    await later(60_000);
    expect(place()?.reading.text).toBe("1 needs you");
    expect([...calls].sort()).toEqual(["companion.status", "companion.threads"]);

    act(() => showPlaces(["messages", "companion"]));
    await later(10_000);
    expect(count("companion.next")).toBe(1);
    act(() => showPlaces(["messages"]));
    calls = [];
    await later(300_000);
    expect(calls).toEqual([]);
  });

  it("stands on the drives' sessions folders, and Messages and it lead to each other", async () => {
    vi.mocked(filesReadonlyRoots).mockResolvedValue([
      { domain: "harbor", drive: "harbor" },
    ] as Awaited<ReturnType<typeof filesReadonlyRoots>>);
    vi.mocked(filesRoles).mockResolvedValue({ sessions: "60-sessions", recordings: "50-calls" });
    vi.mocked(filesReadonlyList).mockResolvedValue({
      editId: null,
      entries: [
        { kind: "folder", name: "60-sessions", path: "60-sessions", node: { id: "n-sessions" } },
      ],
    } as unknown as Awaited<ReturnType<typeof filesReadonlyList>>);
    connect("on");
    render(<CompanionPlace />);
    await later();
    expect(place()?.folders).toEqual(["keeper://d/harbor/node/n-sessions"]);
    expect(place()?.face.links).toEqual([]);
    const messages = { ...here(), id: "messages", title: "Messages" };
    act(() => publishPlace("messages", messages));
    expect(place()?.face.links).toMatchObject([
      { title: "Messages", detail: "All quiet", target: { to: "place", id: "messages" } },
    ]);
    // After Messages, and before what is keeper's own.
    expect(publishedStore.getState().places.map(({ id }) => id)).toEqual(["messages", "companion"]);
  });

  it("opens the companion window at a row and at a new conversation, and says when it did not", async () => {
    connect("on");
    render(<CompanionPlace />);
    await later();
    const [row] = place()?.face.rows ?? [];
    if (row.target?.to === "elsewhere") row.target.run();
    expect(companionOpen).toHaveBeenLastCalledWith({ threadId: "t-dates" });
    const start = place()?.face.acts.find(({ main }) => main);
    expect(await start?.run()).toBeNull();
    expect(companionOpen).toHaveBeenLastCalledWith({ prompt: "" });

    vi.mocked(companionOpen).mockResolvedValue(false);
    expect(await start?.run()).toBe("The companion window did not open.");
    vi.mocked(companionOpen).mockRejectedValue({ message: "The companion is not running." });
    if (row.target?.to === "elsewhere") row.target.run();
    await later();
    expect(toast.error).toHaveBeenCalledWith("The companion is not running.");
  });

  it("moves a conversation to another shelf, opens a saved file, and leads to its settings", async () => {
    connect("on");
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later();
    const rowOf = (title: string) => place()?.face.rows.find((one) => one.title === title);
    const press = (title: string, id: string) =>
      act(async () => {
        await rowOf(title)
          ?.acts?.find((one) => one.id === id)
          ?.run();
      });
    await press("Move the opening dates", "settle");
    expect(rowOf("Move the opening dates")).toBeUndefined();
    act(() => place()?.face.choices?.[0].choose("settled"));
    await later();
    expect(rowOf("Move the opening dates")?.acts?.map(({ id }) => id)).toContain("unsettle");
    expect(place()?.face.note).toBe("The first 50 of 61.");
    await press("Move the opening dates", "unsettle");
    act(() => place()?.face.choices?.[0].choose("active"));
    expect(rowOf("Move the opening dates")).toBeDefined();
    await press("Signs for the north pier", "file");
    expect(openKeeperLink).toHaveBeenCalledWith(expect.stringMatching(/^keeper:\/\/d\/harbor\//));
  });

  it("leads to its own section where saving stopped", async () => {
    connect("zone");
    render(<CompanionPlace />);
    await later();
    act(
      () =>
        void place()
          ?.face.acts.find(({ id }) => id === "settings")
          ?.run(),
    );
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toMatchObject({ section: "companion" });
    settingsUiStore.getState().clearReveal();
  });

  it("finds a companion that was started since, when the person comes back to keeper", async () => {
    connect("none");
    render(<CompanionPlace />);
    await later();
    expect(place()).toBeUndefined();
    const began = connect("on");
    expect(began.on()).toBe(true);
    await later(LOOK_AGAIN_MS);
    expect(place()).toBeUndefined();
    act(() => void window.dispatchEvent(new Event("focus")));
    await later();
    expect(place()?.reading.text).toBe("1 needs you");
  });

  it.each([
    [[]],
    [["companion"]],
  ])("comes when the person switches on and connects over the map (seen: %j)", async (shown) => {
    const companion = connect("off");
    vi.mocked(wireSettingsSet).mockImplementation(async ({ companion: on }) => {
      companion.turn(on === true);
      return { companion: on } as Awaited<ReturnType<typeof wireSettingsSet>>;
    });
    render(
      <>
        <CompanionPlace />
        <CompanionSection open />
      </>,
    );
    act(() => showPlaces(shown));
    await later();
    fireEvent.click(screen.getByRole("switch"));
    await later();
    expect(place()).toBeUndefined();
    // The person takes a while: a wait that is asked again does so ever more rarely.
    await later(90_000);
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await later();
    expect(place()?.reading.text).toBe("1 needs you");
  });

  it("asks for the switch again, seen or not, when keeper was still starting", async () => {
    connect("on");
    vi.mocked(wireSettingsGet).mockResolvedValueOnce({
      companion: false,
      lockHolder: "lock_pending",
    } as Awaited<ReturnType<typeof wireSettingsGet>>);
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later(LOOK_AGAIN_MS);
    expect(calls).toEqual([]);
    act(() => void window.dispatchEvent(new Event("focus")));
    await later();
    expect(place()?.reading.text).toBe("1 needs you");
  });

  it("takes its place away with the map", async () => {
    connect("on");
    const { unmount } = render(<CompanionPlace />);
    await later();
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });
});
