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
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  filesRoles: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  wireSettingsGet: vi.fn(),
  wireSettingsSet: vi.fn(),
}));
vi.mock("@/lib/ipc/messenger/addresses", () => ({ roomsAt: vi.fn(), roomUris: vi.fn() }));
vi.mock("@/lib/ipc/messenger/drive-readers", () => ({
  driveReaders: vi.fn(async () => ({ readers: [], agreed: true })),
  driveReadersAgree: vi.fn(async () => true),
}));
vi.mock("@/lib/ipc/messenger/session-links", () => ({ sessionLinksEdit: vi.fn() }));
vi.mock("@/lib/ipc/messenger/window", () => ({ messagesOpen: vi.fn(async () => true) }));

import { toast } from "sonner";
import { CompanionSection } from "@/components/companion/companion-section";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  companionOpen,
  filesReadonlyGet,
  filesReadonlyList,
  filesReadonlyRoots,
  filesReadonlyText,
  filesRoles,
  type InboxRoomVm,
  wireSettingsGet,
  wireSettingsSet,
} from "@/lib/ipc/client";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import { roomsAt } from "@/lib/ipc/messenger/addresses";
import { sessionLinksEdit } from "@/lib/ipc/messenger/session-links";
import { messagesOpen } from "@/lib/ipc/messenger/window";
import { openKeeperLink } from "@/lib/links/open-link";
import {
  type PersonLink,
  type ProjectLinks,
  type RoomLink,
  resetSessionLinksForTest,
  type SessionHere,
} from "@/lib/people/sessions";
import { companionSwitched, lookAtCompanion, resetCompanionForTest } from "@/lib/stores/companion";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { homeVm } from "@/test/home-vm";
import {
  COMPANION_SENTENCE,
  companionFake,
  companionLinked,
  companionPage,
  companionProject,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";
import { roomsAtFake } from "../../../dev/messenger/addresses";
import {
  editFake,
  type FakeDocument,
  sessionDrives,
  sessionReadme,
} from "../../../dev/messenger/session-links";
import {
  type CompanionGo,
  CompanionPlace,
  type CompanionPlaceState,
  type CompanionSessions,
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

  it("put away, counts both on its flag, and a press on that leads back to it", () => {
    const active = companionPage([
      companionThread("a", { state: "working" }),
      companionThread("b", { state: "working" }),
      companionThread("w", { state: "needs_you", needs: "question" }),
    ]);
    const go = { ...deeds(), companion: vi.fn(async () => null) };
    const place = here({ active, go, shrunk: true });
    // One target: nothing in it leads to the list alone.
    expect(place.reading).toEqual({
      tone: "warn",
      text: "2 working · 1 needs you",
      icon: "agent",
      press: expect.any(Function),
    });
    primaryViewStore.setState({ view: "files" });
    place.reading.press?.();
    expect(primaryViewStore.getState().view).toBe("companion");
    expect(place.face.acts.map(({ label }) => label)).toContain("Open Companion");
    // Quiet, too, it is one press off; not put away, the flag leads to its stone as before.
    expect(here({ go, shrunk: true }).reading.press).toBeDefined();
    expect(here({ active }).reading.press).toBeUndefined();
    primaryViewStore.setState({ view: "inbox" });
  });

  it("offers the other place for a conversation only where there are two", () => {
    const active = companionPage([companionThread("a")]);
    const elsewhere = {
      label: "Open in a separate window",
      icon: "computer" as const,
      open: vi.fn(async () => null),
    };
    expect(labels(here({ active }))).not.toContain("Open in a separate window");
    const place = here({ active, go: { ...deeds(), elsewhere } });
    void place.face.rows[0].acts?.find(({ id }) => id === "elsewhere")?.run();
    expect(elsewhere.open).toHaveBeenCalledWith("a");
  });

  it("shows other machines' conversations by name, opens them there, and offers nothing else", () => {
    const { machines, rows } = companionLinked(NOW);
    const active = companionPage([companionThread("t-berths"), ...rows], { machines });
    const go = { ...deeds(), pinQuick: vi.fn(async () => null) };
    const place = here({ active, go, openingThreadId: "env-birch/t-berths" });
    const shown = place.face.rows.filter(({ icon }) => icon === "agent");
    expect(shown.map(({ id }) => id)).toEqual([
      "thread:t-berths",
      "thread:env-birch/t-graft",
      "thread:env-birch/t-berths",
      "thread:env-cedar/t-roof",
    ]);
    const [mine, graft, seedlings, roof] = shown;
    expect(mine.acts).not.toEqual([]);
    expect([graft.acts, seedlings.acts, roof.acts]).toEqual([[], [], []]);
    expect(graft.detail).toBe("birch · Needs you");
    expect(seedlings.detail).toMatch(/^Opening… · birch · Working/);
    expect(mine.detail ?? "").not.toMatch(/Opening/);
    // The one whose machine is silent says from when it is, and glows for nobody.
    expect([graft.tone, roof.tone]).toEqual(["warn", undefined]);
    expect(roof.detail).toMatch(/^cedar · Needs you · as of /);
    expect(place.reading.text).toBe("1 needs you");
    expect(place.face.note).toMatch(/cedar does not answer\. Its list is from .*\./);
    const heads = place.face.rows.filter(({ icon }) => icon === "folder");
    expect(heads.map(({ title }) => title)).toEqual([
      "Harbor plan",
      "Orchard · birch",
      "Orchard · cedar",
    ]);
    if (graft.target?.to === "elsewhere") graft.target.run();
    expect(go.open).toHaveBeenCalledWith(rows[0]);
  });

  it("says in one line that other machines are left out", () => {
    const sentence = "The conversations of 2 other machines are left out.";
    const others = { access: "off" as const, sentence };
    const place = here({ active: companionPage([companionThread("a")], { others }) });
    expect(place.face.note).toBe(`${sentence} You can show them in Settings › Companion.`);
  });

  it("says in words what each conversation does, never by its colour alone", () => {
    const place = here({
      active: companionPage([
        companionThread("q", { state: "needs_you", needs: "question" }),
        companionThread("p", { state: "needs_you", needs: "approval" }),
        companionThread("w", { state: "working", subagents: 1, pinned: true }),
        companionThread("f", { state: "failed", error: "No route." }),
        companionThread("s", { state: "snoozed", snoozedUntilMs: NOW + 26 * 3_600_000 }),
        companionThread("i", { title: " ", project: companionProject("p", "", "pier") }),
      ]),
    });
    expect(place.face.rows.map(({ title, detail, tone }) => [title, detail, tone])).toEqual([
      ["Harbor plan", "5 conversations", undefined],
      ["q", "Asks you a question", "warn"],
      ["p", "Needs your approval", "warn"],
      ["w", "Working with 1 helper · Pinned", "live"],
      ["f", "Failed: No route.", "warn"],
      ["s", expect.stringMatching(/^Snoozed until \D*23\D*$/), undefined],
      ["pier", "1 conversation", undefined],
      ["Untitled conversation", null, undefined],
    ]);
  });

  it("groups two projects, then T3 groups, shows tags, and leaves omitted fields unchanged", () => {
    const alpha = companionProject("alpha", "Alpha", "alpha");
    const beta = companionProject("beta", "Beta", "beta", NOW - 1_000);
    const release = { id: "g-release", name: "Release" };
    const place = here({
      active: companionPage([
        companionThread("a-pin", {
          title: "Alpha pin",
          project: alpha,
          pinned: true,
          pinOrderKey: "a",
          group: release,
          tags: ["urgent", "v1"],
        }),
        companionThread("b-pin", {
          title: "Beta pin",
          project: beta,
          pinned: true,
          pinOrderKey: "b",
          tags: ["#ship"],
        }),
        companionThread("a-free", {
          title: "Alpha loose",
          project: alpha,
        }),
        companionThread("a-rel-2", {
          title: "Alpha second",
          project: alpha,
          group: release,
          tags: ["docs"],
        }),
      ]),
    });
    expect(
      place.face.rows.map(({ id, title, detail, inset }) => [id, title, detail, inset === true]),
    ).toEqual([
      // Pinned project Beta leads unpinned project Alpha.
      ["project:env-fixture/beta", "Beta", "Pinned · 1 conversation", false],
      ["thread:b-pin", "Beta pin", "#ship · Pinned", false],
      ["project:env-fixture/alpha", "Alpha", "3 conversations", false],
      // Within Alpha, group Release gathers its members at its highest-priority member.
      ["group:env-fixture/alpha:g-release", "Release", "2 conversations", false],
      ["thread:a-pin", "Alpha pin", "#urgent #v1 · Pinned", true],
      ["thread:a-rel-2", "Alpha second", "#docs", true],
      ["thread:a-free", "Alpha loose", null, false],
    ]);

    // C2-REQ-05: when T3 sends no pinnedAt, group, tags or second project, the list stays flat.
    const legacy = here({
      active: companionPage([
        companionThread("only-a", { title: "First" }),
        companionThread("only-b", { title: "Second", pinned: true }),
      ]),
    });
    expect(
      legacy.face.rows.map(({ id, title, detail, inset }) => [id, title, detail, inset === true]),
    ).toEqual([
      ["thread:only-a", "First", "Harbor plan", false],
      ["thread:only-b", "Second", "Harbor plan · Pinned", false],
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
    const place = here({ active: companionPage(rows), acting: ["env-fixture/a"] });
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

describe("what a conversation's session leads to", () => {
  const session: SessionHere = {
    domain: "harbor",
    drive: "harbor",
    node: "n-readme",
    title: "Harbor plan",
    active: true,
    rooms: [],
    people: [],
    projects: ["env-fixture/harbor"],
    folder: "2026-12-20-harbor",
    stone: "keeper://d/harbor/node/n-harbor",
  };
  const at = (written: string, rooms: number, uri: string | null = written): RoomLink => ({
    session,
    written,
    at: {
      address: written,
      uri,
      rooms: Array.from({ length: rooms }, (_, index) => ({
        accountId: `acct${index}`,
        roomId: "!pier:h",
        name: "Pier",
        network: "Slack",
        members: 3,
      })),
    },
  });
  const linked = (parts: Partial<ProjectLinks>, more: Partial<CompanionSessions> = {}) => ({
    of: {
      "env-fixture/harbor": { sessions: [session], rooms: [], people: [], more: 0, ...parts },
    },
    unread: [],
    failed: false,
    account: (id: string) => `@${id}:h`,
    room: vi.fn(),
    takeOut: vi.fn(async () => null),
    ...more,
  });
  const words = (place: PlaceVm) =>
    place.face.rows.map(({ title, detail, inset }) => [inset === true, title, detail]);

  it("lists three rooms under it, says which one is unknown, and opens the others", () => {
    const sessions = linked({
      rooms: [
        at("matrix:roomid/pier:h", 1),
        at("matrix:roomid/away:h", 0),
        at("matrix:roomid/two:h", 2),
      ],
    });
    const place = here({ active: companionPage([companionThread("a")]), sessions });
    expect(words(place)).toEqual([
      [false, "a", "Harbor plan"],
      [true, "Pier", "Slack · matrix:roomid/pier:h"],
      [true, "matrix:roomid/away:h", "In none of your accounts"],
      [true, "Pier", "Slack · @acct0:h · matrix:roomid/two:h"],
      [true, "Pier", "Slack · @acct1:h · matrix:roomid/two:h"],
    ]);
    const [, known, unknown] = place.face.rows;
    expect(unknown.target).toBeUndefined();
    // Nothing opened by itself.
    expect(sessions.room).not.toHaveBeenCalled();
    if (known.target?.to === "elsewhere") known.target.run();
    expect(sessions.room).toHaveBeenCalledWith({ accountId: "acct0", roomId: "!pier:h" });
    void unknown.acts?.[0].run();
    expect(sessions.takeOut).toHaveBeenCalledWith(session, "rooms", "matrix:roomid/away:h", false);
  });

  it("shows a hostile address as it stands, and leads to none", () => {
    const sessions = linked({
      rooms: [at("#pier\u202E:h", 0, null), { session, written: "matrix:roomid/x:h", at: null }],
    });
    const place = here({ active: companionPage([companionThread("a")]), sessions });
    expect(words(place).slice(1)).toEqual([
      [true, "#pier⟨U+202E⟩:h", "This is no room's address"],
      [true, "matrix:roomid/x:h", "keeper could not look this room up now"],
    ]);
    expect(place.face.rows.slice(1).map(({ target }) => target)).toEqual([undefined, undefined]);
  });

  it("leads to a person's note in the session's drive, and follows no path out of it", () => {
    const person = (written: string, state: "gone" | "outside" | "unread"): PersonLink => ({
      session,
      written,
      state,
    });
    const ana = { session, written: "20-people/ana.md", state: "here", name: "Ana" } as const;
    const place = here({
      active: companionPage([companionThread("a")]),
      sessions: linked({
        people: [
          { ...ana, link: "keeper://d/harbor/node/n-ana" },
          { ...ana, link: null },
          person("20-people/bo.md", "gone"),
          person("../family/20-people/ana.md", "outside"),
          person("20-people/cy.md", "unread"),
        ],
        more: 7,
      }),
    });
    expect(words(place).slice(1)).toEqual([
      [true, "Ana", "20-people/ana.md"],
      [true, "Ana", "20-people/ana.md · Not on the map yet"],
      [true, "20-people/bo.md", "Not found in harbor"],
      [true, "../family/20-people/ana.md", "Not followed: this is no path inside harbor"],
      [true, "20-people/cy.md", "keeper could not look in harbor now"],
      [true, "7 more in the README", undefined],
    ]);
    expect(place.face.rows.slice(1).map(({ target }) => target)).toEqual([
      { to: "node", link: "keeper://d/harbor/node/n-ana" },
      undefined,
      undefined,
      undefined,
      undefined,
      { to: "node", link: "keeper://d/harbor/node/n-readme" },
    ]);
  });

  it("stands under the project's first conversation, by the project's key and never its id", () => {
    const far = { ...companionProject("harbor", "Harbor plan", "harbor"), key: "env-far/harbor" };
    const rows = [
      companionThread("far", { project: far }),
      companionThread("a"),
      companionThread("b"),
    ];
    const counts = { active: 5, settled: 0, archived: 0 };
    const place = here({
      active: companionPage(rows, { counts }),
      sessions: linked({ rooms: [at("matrix:roomid/pier:h", 1)] }, { unread: ["family"] }),
    });
    expect(place.face.rows.map(({ title }) => title)).toEqual([
      "Harbor plan",
      "far",
      "Harbor plan",
      "a",
      "Pier",
      "b",
    ]);
    // What is counted is conversations.
    expect(place.face.note).toBe(
      "The first 3 of 5. keeper could not read every session of family.",
    );
  });

  it("says that the sessions were not read, and what stands there then", () => {
    const active = companionPage([companionThread("a")]);
    const nothing = here({ active, sessions: linked({}, { of: {}, failed: true }) });
    expect(nothing.face.note).toBe(
      "keeper could not read the sessions of these conversations now.",
    );
    const before = here({ active, sessions: linked({}, { unread: ["family"], failed: true }) });
    expect(before.face.note).toBe(
      "keeper could not read the sessions of these conversations now. Their rooms and people are as it read them last.",
    );
  });

  it("joins the place and each session of its rows by an edge", () => {
    const sessions = linked({});
    const place = here({
      active: companionPage([companionThread("a"), companionThread("b")]),
      messages: "All quiet",
      sessions,
    });
    expect(place.face.links.map(({ id }) => id)).toEqual(["messages", "session:harbor:n-readme"]);
    expect(place.face.links[1]).toMatchObject({
      verb: "Works in",
      title: "Harbor plan",
      detail: "2026-12-20-harbor",
      drive: { domain: "harbor" },
      target: { to: "node", link: session.stone },
    });
    expect(place.ties).toEqual([{ link: session.stone, verb: "Works in" }]);
    // No conversation of its project is in sight: no edge.
    const ferry = companionThread("c", { project: companionProject("ferry", "Ferry", "ferry") });
    expect(here({ active: companionPage([ferry]), sessions }).ties).toEqual([]);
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
    expect(go.open).toHaveBeenCalledWith(expect.objectContaining({ id: "a" }));
    const shelf = within(face).getByRole("radio", { name: "Active 2" });
    fireEvent.keyDown(shelf, { key: "ArrowRight" });
    expect(go.shelf).toHaveBeenCalledWith("settled");
  });

  it("renders two projects, T3 groups, tags and pinned order on the stone cleanly", async () => {
    const alpha = companionProject("alpha", "Alpha", "alpha");
    const beta = companionProject("beta", "Beta", "beta", NOW - 1_000);
    const go = deeds();
    stone(
      here({
        active: companionPage([
          companionThread("a-1", {
            title: "Ship Alpha",
            project: alpha,
            pinned: true,
            pinOrderKey: "a",
            group: { id: "g1", name: "Launch" },
            tags: ["urgent"],
          }),
          companionThread("b-1", {
            title: "Check Beta",
            project: beta,
            tags: ["ops"],
          }),
        ]),
        go,
      }),
    );
    const { violations } = await axe.run(screen.getByRole("list", { name: "Stones" }));
    expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);
    const face = screen.getByRole("group", { name: "Companion" });
    expect(within(face).getByText("Beta")).toBeVisible();
    expect(within(face).getByText("Alpha")).toBeVisible();
    expect(within(face).getByText("Launch")).toBeVisible();
    expect(within(face).getByText("#urgent · Pinned")).toBeVisible();
    expect(within(face).getByText("#ops")).toBeVisible();
    fireEvent.keyDown(within(face).getByRole("link", { name: /Ship Alpha/ }), { key: "Enter" });
    expect(go.open).toHaveBeenCalledWith(expect.objectContaining({ id: "a-1" }));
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
    vi.mocked(roomsAt).mockReset();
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

  /** The drives of `documents` beside the companion of `scene`. */
  const connectOver = (scene: string, ...documents: FakeDocument[]) => {
    const companion = connect(scene);
    const drives = sessionDrives(documents);
    let moved = () => {};
    /** Whether nothing of the drives answers. */
    const now = { down: false };
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => {
        if (operation.startsWith("companion.")) return companion.call(operation, input);
        if (now.down) return Promise.reject(new Error("starting"));
        return drives.call(operation, input);
      },
      watch: (_operation: string, _input: unknown, { onEvent }: { onEvent(): void }) => {
        moved = onEvent;
        return { started: Promise.resolve(), stop() {} };
      },
    } as unknown as CoreClient);
    vi.mocked(filesReadonlyGet).mockImplementation(drives.get);
    vi.mocked(filesReadonlyText).mockImplementation(drives.text);
    vi.mocked(filesReadonlyList).mockResolvedValue({
      queued: null,
      entries: [],
    } as unknown as Awaited<ReturnType<typeof filesReadonlyList>>);
    vi.mocked(sessionLinksEdit).mockImplementation(async (...edit) => editFake(...edit));
    vi.mocked(roomsAt).mockImplementation(async (addresses) =>
      roomsAtFake(
        [
          { accountId: "acct", roomId: "!pier:h", displayName: "Pier", network: null },
        ] as InboxRoomVm[],
        addresses,
      ),
    );
    resetSessionLinksForTest();
    return { drives, now, move: () => moved() };
  };
  const HARBOR = "60-sessions/active/2026-12-20-harbor/README.md";
  const readme = (rooms: string[]) =>
    sessionReadme("harbor", "active/2026-12-20-harbor", {
      t3_projects: ["env-fixture/harbor"],
      rooms,
    });
  const inset = () => place()?.face.rows.flatMap((row) => (row.inset ? [row.title] : [])) ?? [];

  it("reads the sessions of its rows while somebody looks, and again when a drive moved", async () => {
    vi.mocked(filesReadonlyRoots).mockResolvedValue([
      { domain: "harbor", drive: "harbor" },
    ] as Awaited<ReturnType<typeof filesReadonlyRoots>>);
    vi.mocked(filesRoles).mockResolvedValue({});
    const { drives, move } = connectOver("on", readme(["matrix:roomid/pier:h"]));
    render(<CompanionPlace />);
    await later(60_000);
    expect(inset()).toEqual([]);
    expect(drives.calls.some(({ operation }) => operation === "graph.cypher")).toBe(false);
    act(() => showPlaces(["companion"]));
    await later();
    expect(inset()).toEqual(["Pier"]);
    expect(place()?.ties).toHaveLength(1);

    const [row] = place()?.face.rows.filter((one) => one.inset) ?? [];
    if (row.target?.to === "elsewhere") row.target.run();
    // In the messages window, beside the map.
    expect(messagesOpen).toHaveBeenCalledWith("acct", "!pier:h");
    expect(primaryViewStore.getState().view).toBe("graph");

    // The person takes it out: one key changes, and the row goes.
    await act(async () => {
      expect(await row.acts?.[0].run()).toBeNull();
    });
    await later();
    expect(drives.at(HARBOR)).toContain("rooms: []");
    expect(inset()).toEqual([]);

    // Another device adds one, and the graph says so.
    await drives.call("graph.edit", {
      target: { domain: "harbor" },
      edit: { node_id: `n:harbor:${HARBOR}`, text: readme(["matrix:roomid/away:h"]).text },
    });
    act(move);
    await later(10_000);
    expect(inset()).toEqual(["matrix:roomid/away:h"]);
  });

  const oneDrive = () => {
    vi.mocked(filesReadonlyRoots).mockResolvedValue([
      { domain: "harbor", drive: "harbor" },
    ] as Awaited<ReturnType<typeof filesReadonlyRoots>>);
    vi.mocked(filesRoles).mockResolvedValue({});
  };
  const NOT_READ = "keeper could not read the sessions of these conversations now.";

  it("reads the sessions though the drives' folders cannot be found", async () => {
    vi.mocked(filesReadonlyRoots).mockRejectedValue(new Error("no roots"));
    vi.mocked(filesRoles).mockResolvedValue({});
    const { drives } = connectOver("on", readme(["matrix:roomid/pier:h"]));
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later();
    expect(inset()).toEqual(["Pier"]);
    // The folders are tried again; the sessions are not read again with them.
    const asked = drives.calls.length;
    await later(20_000);
    expect(drives.calls.length).toBe(asked);
  });

  it("says when the sessions could not be read, and reads them again by itself", async () => {
    oneDrive();
    const { now } = connectOver("on", readme(["matrix:roomid/pier:h"]));
    now.down = true;
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later();
    expect(place()?.face.note).toContain(NOT_READ);
    expect(inset()).toEqual([]);
    now.down = false;
    await later(3_000);
    expect(place()?.face.note ?? "").not.toContain(NOT_READ);
    expect(inset()).toEqual(["Pier"]);
    await later(10_000);
    now.down = true;
    act(() => void window.dispatchEvent(new Event("focus")));
    await later();
    expect(inset()).toEqual(["Pier"]);
    expect(place()?.face.note).toContain(
      `${NOT_READ} Their rooms and people are as it read them last.`,
    );
  });

  it("keeps nothing of the sessions when the companion is switched off", async () => {
    oneDrive();
    const { now } = connectOver("on", readme(["matrix:roomid/pier:h"]));
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later();
    expect(inset()).toEqual(["Pier"]);
    act(() => companionSwitched(false));
    await later();
    expect(place()).toBeUndefined();
    now.down = true;
    act(() => companionSwitched(true));
    await act(() => lookAtCompanion());
    await later();
    expect(place()).toBeDefined();
    expect(inset()).toEqual([]);
  });

  it("looks up the rooms of the shelf that is shown, and of no other", async () => {
    oneDrive();
    const ferry = sessionReadme("harbor", "active/2026-12-21-ferry", {
      t3_projects: ["env-fixture/ferry"],
      rooms: ["matrix:roomid/away:h"],
    });
    connectOver("on", readme(["matrix:roomid/pier:h"]), ferry);
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later();
    expect(inset()).toHaveLength(2);
    vi.mocked(roomsAt).mockClear();
    // The archive has conversations of the harbor's project alone.
    act(() => place()?.face.choices?.[0].choose("archived"));
    await later();
    expect(inset()).toEqual(["Pier"]);
    expect(vi.mocked(roomsAt).mock.calls).toEqual([[["matrix:roomid/pier:h"]]]);
  });

  it("asks nothing of the sessions while the companion is off", async () => {
    const { drives } = connectOver("off", readme(["matrix:roomid/pier:h"]));
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later(120_000);
    expect(place()).toBeUndefined();
    expect(drives.calls).toEqual([]);
    expect(roomsAt).not.toHaveBeenCalled();
  });

  it("opens the companion window at a row and at a new conversation, and says when it did not", async () => {
    connect("on");
    render(<CompanionPlace />);
    await later();
    const row = place()?.face.rows.find((one) => one.id.startsWith("thread:"));
    if (row?.target?.to === "elsewhere") row.target.run();
    // Pinned row comes first on the shelf (CO/AD-7, C2-REQ-04).
    expect(companionOpen).toHaveBeenLastCalledWith({ threadId: "t-berths" });
    const start = place()?.face.acts.find(({ main }) => main);
    expect(await start?.run()).toBeNull();
    expect(companionOpen).toHaveBeenLastCalledWith({ prompt: "" });

    vi.mocked(companionOpen).mockResolvedValue(false);
    expect(await start?.run()).toBe("The companion window did not open.");
    vi.mocked(companionOpen).mockRejectedValue({ message: "The companion is not running." });
    if (row?.target?.to === "elsewhere") row.target.run();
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
    // Without the `harbor` drive on this device, the kept row says plainly that its drive is away.
    expect(rowOf("Signs for the north pier")?.acts?.find(({ id }) => id === "node")?.off).toBe(
      "The drive harbor is not on this device.",
    );
  });

  it("leads a kept conversation row to its saved file's node on the map", async () => {
    const companion = companionFake("on", Date.now());
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => {
        if (operation === "app.domains") {
          return Promise.resolve({ domains: [{ server: "https://hq.example", domain: "harbor" }] });
        }
        if (operation === "graph.cypher") {
          const cypher = input as { query?: string; check?: boolean };
          if (cypher.check) {
            return Promise.resolve({
              ok: true,
              domain: "harbor",
              revision: "r1",
              columns: [],
              rows: [],
              truncated: false,
              problem: null,
            });
          }
          if (cypher.query?.includes("t3_thread")) {
            return Promise.resolve({
              ok: true,
              domain: "harbor",
              revision: "r1",
              columns: [],
              rows: [
                [
                  { value: "n-signs" },
                  { value: "Signs for the north pier" },
                  { value: "env-fixture" },
                  { value: "harbor" },
                  { value: "t-signs" },
                  { value: 1 },
                  { value: "files:harbor/e-signs" },
                ],
              ],
              truncated: false,
              problem: null,
            });
          }
          return Promise.resolve({
            ok: true,
            domain: "harbor",
            revision: "r1",
            columns: [],
            rows: [],
            truncated: false,
            problem: null,
          });
        }
        return companion.call(operation, input);
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
    } as unknown as CoreClient);
    vi.mocked(wireSettingsGet).mockResolvedValue({
      companion: true,
      lockHolder: null,
    } as Awaited<ReturnType<typeof wireSettingsGet>>);
    render(<CompanionPlace />);
    act(() => showPlaces(["companion"]));
    await later();
    const keptRow = place()?.face.rows.find((one) => one.title === "Signs for the north pier");
    const nodeAct = keptRow?.acts?.find((one) => one.id === "node");
    expect(nodeAct?.target).toEqual({ to: "node", link: "keeper://d/harbor/node/n-signs" });
    await act(async () => {
      await nodeAct?.run();
    });
    expect(openKeeperLink).toHaveBeenCalledWith("keeper://d/harbor/node/n-signs");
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

  it("offers quick-open pinning on conversation rows and marks the pinned row (Story 2.3)", () => {
    const pinQuick = vi.fn<() => Promise<string | null>>().mockResolvedValue(null);
    const unpinQuick = vi.fn<() => Promise<string | null>>().mockResolvedValue(null);
    const row = companionThread("t-berths", { title: "Draw the berth map again" });
    const base = {
      on: true,
      status: companionStatus(null),
      active: companionPage([row]),
      shelf: "active" as const,
      other: null,
      archived: null,
      acting: [],
      folders: [],
      sessions: null,
      messages: null,
      nowMs: 0,
      go: {
        open: vi.fn(),
        start: vi.fn<() => Promise<string | null>>().mockResolvedValue(null),
        organize: vi.fn<() => Promise<string | null>>().mockResolvedValue(null),
        save: vi.fn<() => Promise<string | null>>().mockResolvedValue(null),
        pinQuick,
        unpinQuick,
        file: vi.fn<() => Promise<string | null>>().mockResolvedValue(null),
        shelf: vi.fn(),
        more: vi.fn<() => Promise<string | null>>().mockResolvedValue(null),
        settings: vi.fn<() => null>().mockReturnValue(null),
      },
    };

    const unpinnedVm = companionVm({ ...base, pinned: null });
    const unpinnedRow = unpinnedVm?.face.rows.find((r) => r.id === "thread:t-berths");
    const pinAct = unpinnedRow?.acts?.find((a) => a.id === "pin-quick");
    expect(pinAct?.label).toBe("Pin for quick open");
    void pinAct?.run();
    expect(pinQuick).toHaveBeenCalledWith(row);

    const pinnedVm = companionVm({
      ...base,
      pinned: { label: "Harbor guide", threadId: "t-berths", environmentId: "env-fixture" },
    });
    const pinnedRow = pinnedVm?.face.rows.find((r) => r.id === "thread:t-berths");
    expect(pinnedRow?.detail).toContain("Quick open: Harbor guide");
    const unpinAct = pinnedRow?.acts?.find((a) => a.id === "unpin-quick");
    expect(unpinAct?.label).toBe("Remove quick open");
    void unpinAct?.run();
    expect(unpinQuick).toHaveBeenCalledOnce();
  });

  it("marks the pinned conversation alone where another machine has one of the same id", () => {
    const { machines, rows } = companionLinked(NOW);
    const active = companionPage([companionThread("t-berths"), ...rows], { machines });
    const marked = (environmentId: string) => {
      const pinned = { label: "Harbor guide", threadId: "t-berths", environmentId };
      const { rows: shown } = here({ active, pinned }).face;
      return shown.filter(({ detail }) => detail?.includes("Quick open:")).map(({ id }) => id);
    };
    expect(marked("env-birch")).toEqual(["thread:env-birch/t-berths"]);
    expect(marked("env-fixture")).toEqual(["thread:t-berths"]);
  });

  it("shows a sign that would turn or hide the letters of a title, a project or a group", () => {
    const turned = "Harbor\u202Egnp.exe";
    const [one] = companionLinked(NOW).rows;
    const far = {
      ...one,
      title: turned,
      project: { ...one.project, title: turned },
      group: { id: "g", name: turned },
      tags: [turned],
    };
    const { rows } = here({ active: companionPage([companionThread("t-berths"), far]) }).face;
    const words = rows.map(({ title, detail }) => `${title} ${detail ?? ""}`).join("\n");
    expect(words).not.toContain("\u202E");
    expect(words.split("Harbor\uFFFDgnp.exe").length - 1).toBeGreaterThanOrEqual(3);
  });

  it("shows immediate Opening… feedback on the clicked conversation row until companion_open settles", async () => {
    connect("on");
    let finishOpen: ((opened: boolean) => void) | undefined;
    vi.mocked(companionOpen).mockImplementationOnce(
      () =>
        new Promise<boolean>((resolve) => {
          finishOpen = resolve;
        }),
    );
    render(<CompanionPlace />);
    await later();

    const beforeRow = place()?.face.rows.find((one) => one.id === "thread:t-berths");
    expect(beforeRow?.detail).not.toContain("Opening…");

    act(() => {
      if (beforeRow?.target?.to === "elsewhere") beforeRow.target.run();
    });

    const openingRow = place()?.face.rows.find((one) => one.id === "thread:t-berths");
    expect(openingRow?.detail).toMatch(/^Opening…/);
    expect(openingRow?.tone).toBe("live");

    await act(async () => {
      finishOpen?.(true);
    });

    const settledRow = place()?.face.rows.find((one) => one.id === "thread:t-berths");
    expect(settledRow?.detail).not.toContain("Opening…");
  });
});
