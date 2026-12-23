/**
 * A session's rooms and people (D-52; Companion E05 S7), over drives in memory
 * (`dev/messenger/session-links.ts`): which sessions list a room or a note, where a list leads and
 * what is not followed, and the one write there is.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesReadonlyGet: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesReadonlyRoots: vi.fn(),
  filesReadonlyText: vi.fn(),
  filesRoles: vi.fn(async () => ({ sessions: "60-sessions" })),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/ipc/messenger/addresses", () => ({ roomsAt: vi.fn(), roomUris: vi.fn() }));
vi.mock("@/lib/ipc/messenger/drive-readers", () => ({
  driveReaders: vi.fn(async () => ({ readers: [], agreed: true })),
  driveReadersAgree: vi.fn(async () => true),
}));
vi.mock("@/lib/ipc/messenger/session-links", () => ({ sessionLinksEdit: vi.fn() }));

import { toast } from "sonner";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  filesReadonlyGet,
  filesReadonlyList,
  filesReadonlyRoots,
  filesReadonlyText,
  filesRoles,
  frontendErrorReport,
  type InboxRoomVm,
  type ReadOnlyListingVm,
  type ReadOnlyRootVm,
  type ShellRegistryVm,
} from "@/lib/ipc/client";
import { roomsAt, roomUris } from "@/lib/ipc/messenger/addresses";
import { driveReaders, driveReadersAgree } from "@/lib/ipc/messenger/drive-readers";
import { sessionLinksEdit } from "@/lib/ipc/messenger/session-links";
import { accountsStore } from "@/lib/stores/accounts";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { roomsAtFake, roomUrisFake } from "../../../dev/messenger/addresses";
import {
  editFake,
  type FakeDocument,
  sessionDrives,
  sessionReadme,
} from "../../../dev/messenger/session-links";
import type { SessionLinks } from "./contract";
import { hostReaders, readersStore } from "./readers";
import {
  activeSessions,
  asWritten,
  linkToSession,
  MOST_FOLLOWED,
  MOST_SENT,
  NOT_WANTED,
  pathOfNote,
  projectLinks,
  resetSessionLinksForTest,
  sessionAt,
  sessionLinksStore,
  sessionsOf,
  sessionsOfRoom,
  takeOut,
} from "./sessions";

const ROOM = { accountId: "acct", roomId: "!pier:h" };
const PIER = "matrix:roomid/pier:h";
const ANA = "20-people/ana.md";
const HARBOR = "active/2026-12-20-harbor";
const README = `60-sessions/${HARBOR}/README.md`;
const ana = { domain: "harbor", node: `n:harbor:${ANA}`, name: "Ana", handles: [] };

const inbox = [
  { accountId: "acct", roomId: "!pier:h", displayName: "Pier", network: "Slack" },
  { accountId: "acct", roomId: "!quay:h", displayName: "Quay", network: null },
] as InboxRoomVm[];

function drives(...documents: FakeDocument[]) {
  const fake = sessionDrives(documents);
  resetCoreClientForTest({ call: fake.call } as unknown as CoreClient);
  vi.mocked(filesReadonlyGet).mockReset().mockImplementation(fake.get);
  vi.mocked(filesReadonlyText).mockImplementation(fake.text);
  vi.mocked(filesReadonlyList)
    .mockReset()
    .mockImplementation(async () => ({ queued: fake.state.queued }) as ReadOnlyListingVm);
  return fake;
}
const note = (domain: string, path: string, title: string): FakeDocument => ({
  domain,
  path,
  title,
});
const sentence = (work: Promise<unknown>) =>
  work.then(
    () => null,
    (error: Error) => error.message,
  );

beforeEach(() => {
  resetSessionLinksForTest();
  vi.mocked(driveReaders).mockReset().mockResolvedValue({ readers: [], agreed: true });
  vi.mocked(driveReadersAgree).mockReset().mockResolvedValue(true);
  vi.mocked(toast).mockClear();
  vi.mocked(roomsAt)
    .mockClear()
    .mockImplementation(async (addresses) => roomsAtFake(inbox, addresses));
  vi.mocked(roomUris)
    .mockClear()
    .mockImplementation(async (addresses) => roomUrisFake(addresses));
  vi.mocked(sessionLinksEdit).mockImplementation(async (...edit) => editFake(...edit));
});

describe("the sessions of a room", () => {
  it("are named from every drive, the newest active one first", async () => {
    drives(
      sessionReadme("harbor", "archive/2026/2026-12-21-old", { rooms: [PIER] }, { title: "Old" }),
      sessionReadme("harbor", "active/2026-11-02-berths", { rooms: ["!pier:h"] }),
      sessionReadme("family", "active/2026-12-20-boat", { rooms: [PIER, "matrix:roomid/x:h"] }),
      sessionReadme("harbor", "active/2026-12-22-other", { rooms: ["matrix:roomid/quay:h"] }),
    );
    const found = await sessionsOf(ROOM);
    // A README with no title of its own is called after its folder.
    expect(found.map(({ title, active, domain }) => [title, active, domain])).toEqual([
      ["2026-12-20-boat", true, "family"],
      ["2026-11-02-berths", true, "harbor"],
      ["Old", false, "harbor"],
    ]);
    const { sessions } = await sessionsOfRoom(ROOM.roomId);
    expect(sessions[1].written).toEqual(["!pier:h"]);
    expect(sessions[1].stone).toBe(
      "keeper://d/harbor/node/n%3Aharbor%3A60-sessions%2Factive%2F2026-11-02-berths",
    );
  });

  it("are the README of a session's folder and no other file", async () => {
    const at = (path: string) => sessionReadme("harbor", "", { rooms: [PIER] }, { path });
    drives(
      at("60-sessions/active/2026-12-20-harbor/notes.md"),
      at("60-sessions/active/2026-12-20-harbor/artifacts/README.md"),
      at("60-sessions/active/2026-12-20-harbor/copy/active/x/README.md"),
      at("60-sessions/active/_template/README.md"),
      at("60-sessions/active/README.md"),
      at("60-sessions/archive/2026-12-20-loose/README.md"),
      at("10-notes/README.md"),
    );
    expect(await sessionsOf(ROOM)).toEqual([]);
  });

  it("are of the folder the drive keeps sessions in, where this window may ask for it", async () => {
    drives(
      sessionReadme("harbor", HARBOR, { rooms: [PIER, PIER] }),
      sessionReadme("harbor", "", { rooms: [PIER] }, { path: "20-work/active/site/README.md" }),
    );
    vi.mocked(filesRoles).mockClear();
    const { sessions } = await sessionsOfRoom(ROOM.roomId);
    expect(sessions.map(({ title, written }) => [title, written])).toEqual([
      ["2026-12-20-harbor", [PIER]],
    ]);
    expect(filesRoles).toHaveBeenCalledTimes(1);
    vi.stubGlobal("__TAURI_INTERNALS__", { metadata: { currentWindow: { label: "messages" } } });
    expect(await sessionsOf(ROOM)).toHaveLength(2);
    expect(filesRoles).toHaveBeenCalledTimes(1);
    vi.unstubAllGlobals();
  });

  it("are found past the most rows one answer holds", async () => {
    const fake = drives(
      ...["a", "b", "c", "d", "e"].map((name) =>
        sessionReadme("harbor", `active/2026-12-20-${name}`, { rooms: [PIER] }),
      ),
    );
    fake.state.page = 2;
    const { sessions, unread } = await sessionsOfRoom(ROOM.roomId);
    expect(sessions).toHaveLength(5);
    expect(unread).toEqual([]);
  });

  it("are asked for with no address when no session lists one", async () => {
    drives(sessionReadme("harbor", HARBOR, { t3_projects: ["env/p"] }));
    expect(await sessionsOf(ROOM)).toEqual([]);
    expect(roomUris).not.toHaveBeenCalled();
  });

  it("are never said to be none while a drive could not be read", async () => {
    const fake = drives(
      sessionReadme("harbor", HARBOR, { rooms: [PIER] }),
      note("family", "x.md", "X"),
    );
    fake.away.add("family");
    expect(await sessionsOf(ROOM)).toHaveLength(1);
    expect((await sessionsOfRoom(ROOM.roomId)).unread).toEqual(["family"]);
    fake.away.add("harbor");
    expect(await sentence(sessionsOf(ROOM))).toBe(
      "keeper could not read every session of harbor and family.",
    );
  });
});

describe("the lists of a drive", () => {
  const TEN = Array.from({ length: 10 }, (_, at) => `!r${at}:h`);
  const uri = (roomId: string) => `matrix:roomid/${roomId.slice(1)}`;
  const two = () =>
    drives(
      sessionReadme("harbor", HARBOR, { rooms: TEN.map(uri) }),
      sessionReadme("family", "active/2026-12-21-boat", { rooms: [PIER] }),
    );
  const titles = async (roomId = ROOM.roomId) =>
    (await sessionsOfRoom(roomId)).sessions.map(({ title }) => title);

  it("are read once for ten rooms opened in a row, and no room is looked up", async () => {
    const fake = two();
    for (const roomId of TEN) expect(await titles(roomId)).toEqual(["2026-12-20-harbor"]);
    // Once a drive.
    expect(fake.lists()).toBe(2);
    expect(roomsAt).not.toHaveBeenCalled();
  });

  it("are read once for ten rooms asked about at once", async () => {
    const fake = two();
    const found = await Promise.all(TEN.map((roomId) => titles(roomId)));
    expect(found.every(([title]) => title === "2026-12-20-harbor")).toBe(true);
    expect(fake.lists()).toBe(2);
  });

  it("are read again at once for the drive that changed, and for no other", async () => {
    const fake = two();
    expect(await titles()).toEqual(["2026-12-21-boat"]);
    const session = { domain: "harbor", node: `n:harbor:${README}`, title: "Harbor", active: true };
    const links = { ...session, rooms: [], people: [], projects: [] };
    expect(await linkToSession(links, "rooms", ROOM.roomId)).toBeNull();
    expect(await titles()).toEqual(["2026-12-21-boat", "2026-12-20-harbor"]);
    expect(await linkToSession(links, "rooms", PIER, true)).toBeNull();
    expect(await titles()).toEqual(["2026-12-21-boat"]);
    // Two drives, and one of them twice again.
    expect(fake.lists()).toBe(4);
  });

  it("are not kept when they could not be read", async () => {
    const fake = two();
    await titles();
    fake.away.add("family");
    expect(await sessionsOfRoom(ROOM.roomId)).toEqual({ sessions: [], unread: ["family"] });
    fake.away.clear();
    expect(await titles()).toEqual(["2026-12-21-boat"]);
    // Whether it is the same drive that came back nobody says: it is read anew.
    expect(fake.lists()).toBe(3);
  });

  it("go with the drive", async () => {
    const before = two();
    expect(await titles()).toEqual(["2026-12-21-boat"]);
    before.leave("family");
    expect(await titles()).toEqual([]);
    // Another drive of the same name, whose graph happens to be at the same revision.
    const fake = drives(sessionReadme("family", "active/2026-12-22-other", { rooms: [PIER] }));
    expect(await titles()).toEqual(["2026-12-22-other"]);
    expect(fake.lists()).toBe(1);
  });

  it.each([
    ["the account", () => accountsStore.getState().clear()],
    [
      "this device's domains",
      () =>
        shellRegistryStore.getState().applyRegistry({ views: [] } as unknown as ShellRegistryVm),
    ],
  ])("go when %s changed, though nothing was asked meanwhile", async (_, changes) => {
    two();
    expect(await titles()).toEqual(["2026-12-21-boat"]);
    changes();
    const fake = drives(sessionReadme("family", "active/2026-12-22-other", { rooms: [PIER] }));
    expect(await titles()).toEqual(["2026-12-22-other"]);
    expect(fake.lists()).toBe(1);
  });
});

describe("the sessions of a person", () => {
  it("are those of the note's own drive that list its path", async () => {
    drives(
      note("harbor", ANA, "Ana"),
      note("family", ANA, "Ana"),
      sessionReadme("harbor", HARBOR, { people: [ANA] }),
      sessionReadme("harbor", "active/2026-12-21-x", { people: ["20-people/bo.md"] }),
      sessionReadme("family", "active/2026-12-22-boat", { people: [ANA] }),
      // Another drive of the same domain has its own root.
      sessionReadme("harbor", "active/2026-12-23-y", { people: [ANA] }, { drive: "archive" }),
    );
    expect((await sessionsOf(ana)).map(({ domain, title }) => [domain, title])).toEqual([
      ["harbor", "2026-12-20-harbor"],
    ]);
    expect(await pathOfNote(ana)).toBe(ANA);
    expect(await sentence(sessionsOf({ ...ana, domain: "gone" }))).toBe(
      "keeper could not read every session of gone.",
    );
  });
});

describe("where a session's lists lead", () => {
  it("follows no path out of the drive, and asks nobody for one", async () => {
    const outside = [
      "../other/ana.md",
      "/home/ana.md",
      "20-people/../../x.md",
      "keeper://d/family/node/n",
    ];
    const fake = drives(
      note("harbor", ANA, "Ana Kowal"),
      { ...note("harbor", "20-people/new.md", "New"), unmapped: true },
      sessionReadme("harbor", HARBOR, {
        t3_projects: ["env/p"],
        people: [ANA, "20-people/new.md", "20-people/gone.md", "30-nowhere/x.md", ...outside],
      }),
    );
    const { people } = (await projectLinks(["env/p"])).of["env/p"];
    expect(people.map((one) => [one.written, one.state])).toEqual([
      [ANA, "here"],
      ["20-people/new.md", "here"],
      ["20-people/gone.md", "gone"],
      ["30-nowhere/x.md", "gone"],
      ...outside.map((path) => [path, "outside"]),
    ]);
    expect(people[0]).toMatchObject({
      name: "Ana Kowal",
      link: "keeper://d/harbor/node/n%3Aharbor%3A20-people%2Fana.md",
    });
    expect(people[1]).toMatchObject({ link: null });
    const asked = fake.calls.flatMap(({ input }) => (input.path === undefined ? [] : [input.path]));
    expect([...asked].sort()).toEqual(["20-people", "30-nowhere"]);
    expect(fake.calls.some(({ operation }) => operation === "link.resolve")).toBe(false);
  });

  it("takes a project by its key, from its active sessions, else from the last archived one", async () => {
    drives(
      sessionReadme("harbor", HARBOR, { t3_projects: ["env/p"], rooms: [PIER] }),
      sessionReadme("family", "active/2026-12-01-boat", {
        t3_projects: ["env/p"],
        rooms: [PIER, "matrix:roomid/quay:h", "matrix:roomid/away:h", "#pier:h"],
      }),
      sessionReadme("harbor", "archive/2026/2026-12-21-was", { t3_projects: ["env/p", "env/q"] }),
      sessionReadme("harbor", "archive/2025/2025-12-21-older", { t3_projects: ["env/q"] }),
      // The same project of another environment.
      sessionReadme("harbor", "active/2026-12-22-other", { t3_projects: ["far/p", "p"] }),
    );
    const { of, unread } = await projectLinks(["env/p", "env/q", "env/none"]);
    expect(unread).toEqual([]);
    expect(Object.keys(of)).toEqual(["env/p", "env/q"]);
    expect(of["env/p"].sessions.map(({ title }) => title)).toEqual([
      "2026-12-20-harbor",
      "2026-12-01-boat",
    ]);
    // A room two sessions list is one; what leads nowhere stays.
    expect(of["env/p"].rooms.map(({ written, at }) => [written, at?.rooms.length])).toEqual([
      [PIER, 1],
      ["matrix:roomid/quay:h", 1],
      ["matrix:roomid/away:h", 0],
      ["#pier:h", 0],
    ]);
    expect(of["env/q"].sessions.map(({ title }) => title)).toEqual(["2026-12-21-was"]);
  });

  it("follows the first of a long list and says how many more there are", async () => {
    const rooms = Array.from({ length: 50 }, (_, at) => `matrix:roomid/r${at}:h`);
    drives(sessionReadme("harbor", HARBOR, { t3_projects: ["env/p"], rooms }));
    const links = (await projectLinks(["env/p"])).of["env/p"];
    expect(links.rooms).toHaveLength(MOST_FOLLOWED);
    expect(links.more).toBe(50 - MOST_FOLLOWED);
    expect(vi.mocked(roomsAt).mock.lastCall?.[0]).toHaveLength(MOST_FOLLOWED);
  });

  it("keeps an address nobody could look up apart from one that leads nowhere", async () => {
    drives(sessionReadme("harbor", HARBOR, { t3_projects: ["env/p"], rooms: [PIER] }));
    vi.mocked(roomsAt).mockRejectedValue(new Error("starting"));
    expect((await projectLinks(["env/p"])).of["env/p"].rooms).toMatchObject([
      { written: PIER, at: null },
    ]);
  });

  it("writes out the signs that hide or turn what is around them", () => {
    expect(asWritten("20-people/‮ana​.md\n")).toBe("20-people/⟨U+202E⟩ana⟨U+200B⟩.md⟨U+000A⟩");
    expect(asWritten("Żółć 日本.md")).toBe("Żółć 日本.md");
    expect(asWritten("a".repeat(5000))).toHaveLength(301);
  });
});

describe("adding to a session and taking out of it", () => {
  const before = '---\nt3_projects: ["env/p"]\nmood: calm # mine\n---\n# Żółć\r\n';
  const harbor = (text = before) =>
    drives(note("harbor", ANA, "Ana"), {
      domain: "harbor",
      path: README,
      title: "Harbor",
      text,
    });
  const session: SessionLinks = {
    domain: "harbor",
    node: `n:harbor:${README}`,
    title: "Harbor",
    active: true,
    rooms: [],
    people: [],
    projects: [],
  };
  /** `linkToSession`, and what it answers once `ms` have gone by. */
  const linked = async (ms: number, ...of: Parameters<typeof linkToSession>) => {
    const answer = linkToSession(...of);
    await vi.advanceTimersByTimeAsync(ms);
    return await answer;
  };
  /** Accepted, and its row is late. */
  const late = () => ({ outcome: "accepted", late: true });
  const NOT_BACK = /not come back from the drive yet.* Try again/;
  const puts = (fake: ReturnType<typeof drives>) =>
    fake.calls.filter(({ operation }) => operation === "files.put");

  it("writes a room as its address and a person as a path, and the map knows at once", async () => {
    const fake = harbor();
    expect(await linkToSession(session, "rooms", ROOM.roomId)).toBeNull();
    expect(await linkToSession(session, "people", ANA)).toBeNull();
    expect(fake.at(README)).toBe(
      `---\nt3_projects: ["env/p"]\nmood: calm # mine\nrooms: ["${PIER}"]\npeople: ["${ANA}"]\n---\n# Żółć\r\n`,
    );
    expect((await sessionsOf(ROOM)).map(({ title }) => title)).toEqual(["Harbor"]);
    expect(await sessionsOf(ana)).toHaveLength(1);
    expect(sessionLinksStore.getState().round).toBe(2);
    expect(await linkToSession(session, "rooms", PIER, true)).toBeNull();
    expect(await sessionsOf(ROOM)).toEqual([]);
    expect(await sessionsOf(ana)).toHaveLength(1);
  });

  it("asks the queue of the README's own folder, and brings its text here for each look", async () => {
    harbor();
    expect(await linkToSession(session, "rooms", PIER)).toBeNull();
    expect(vi.mocked(filesReadonlyList).mock.calls).toEqual([
      ["harbor", "harbor", `60-sessions/${HARBOR}`],
    ]);
    const readme = ["harbor", `file:harbor:harbor:${README}`];
    // Before the change, and once more right before the write.
    expect(vi.mocked(filesReadonlyGet).mock.calls).toEqual([readme, readme]);
  });

  it("writes nothing twice", async () => {
    const fake = harbor();
    await linkToSession(session, "rooms", PIER);
    expect(await linkToSession(session, "rooms", ROOM.roomId)).toBeNull();
    expect(puts(fake)).toHaveLength(1);
    expect(toast).toHaveBeenCalledWith("This session's README lists it already.");
  });

  it("loses neither of two added at once", async () => {
    const fake = harbor();
    const done = [PIER, "matrix:roomid/quay:h"].map((room) =>
      linkToSession(session, "rooms", room),
    );
    expect(await Promise.all(done)).toEqual([null, null]);
    expect(fake.at(README)).toContain(`rooms: ["${PIER}", "matrix:roomid/quay:h"]`);
  });

  it("writes nothing over a README that changed since it was read, and asks", async () => {
    const fake = harbor();
    fake.state.beforeRead = (times) => {
      if (times === 2) fake.edit(README, `${before}more\n`);
    };
    const { round } = sessionLinksStore.getState();
    expect(await linkToSession(session, "rooms", PIER)).toMatch(
      /has just changed\..* try once more/,
    );
    expect(puts(fake)).toEqual([]);
    expect(fake.at(README)).toBe(`${before}more\n`);
    // Whoever shows the lists reads them again; asked once more, it is written.
    expect(sessionLinksStore.getState().round).toBeGreaterThan(round);
    expect(await linkToSession(session, "rooms", PIER)).toBeNull();
    expect(fake.at(README)).toContain("more\n");
  });

  it("writes nothing when the README moved on between its place and its text", async () => {
    const fake = harbor();
    fake.state.beforeRead = (times) => {
      if (times === 1) fake.edit(README, `${before}more\n`);
    };
    expect(await linkToSession(session, "rooms", PIER)).toMatch(/has just changed/);
    expect(puts(fake)).toEqual([]);
  });

  it.each([
    [
      { outcome: "conflict_copy", conflict: { name: "README (2).md" } },
      /beside it as “README \(2\)\.md”/,
    ],
    [{ outcome: "proposed" }, /Approvals/],
    [
      { outcome: "refused", refused: "read_only" },
      /could not change this session's README\. \(read_only\)/,
    ],
    [{ outcome: "recreated" }, /put it back there/],
  ])("tells the person what became of it instead: %j", async (answer, says) => {
    const fake = harbor();
    fake.state.put = () => answer;
    expect(await linkToSession(session, "rooms", PIER)).toMatch(says);
    expect(fake.calls.some(({ operation }) => operation === "graph.edit")).toBe(false);
    expect(await sessionsOf(ROOM)).toEqual([]);
  });

  it("changes nothing over a text that is still in this device's queue", async () => {
    const fake = harbor();
    fake.state.put = () => ({ outcome: "queued" });
    expect(await linkToSession(session, "rooms", PIER)).toBeNull();
    // The queue outlives this window: what it says is asked for, not remembered.
    fake.state.queued = "Waiting to be sent: “README.md”. It goes with the next sync.";
    expect(await linkToSession(session, "people", ANA)).toBe(
      "Waiting to be sent: “README.md”. It goes with the next sync. Try again when it is on the drive.",
    );
    expect(puts(fake)).toHaveLength(1);
    // It arrived.
    fake.edit(README, `---\nrooms: ["${PIER}"]\n---\n`);
    fake.state.queued = null;
    fake.state.put = null;
    expect(await linkToSession(session, "people", ANA)).toBeNull();
    expect(fake.at(README)).toBe(`---\nrooms: ["${PIER}"]\npeople: ["${ANA}"]\n---\n`);
  });

  describe("while the drive has not answered the last change", () => {
    beforeEach(() => void vi.useFakeTimers());
    afterEach(() => void vi.useRealTimers());

    it("waits a little for it", async () => {
      const fake = harbor();
      fake.state.put = late;
      expect(await linked(0, session, "rooms", PIER)).toBeNull();
      fake.state.put = null;
      const second = linkToSession(session, "people", ANA);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(puts(fake)).toHaveLength(1);
      fake.edit(README, `---\nrooms: ["${PIER}"]\n---\n`);
      await vi.advanceTimersByTimeAsync(300);
      expect(await second).toBeNull();
      expect(fake.at(README)).toBe(`---\nrooms: ["${PIER}"]\npeople: ["${ANA}"]\n---\n`);
    });

    it("changes no text from before it, however often it is asked", async () => {
      const fake = harbor();
      fake.state.put = late;
      expect(await linked(0, session, "rooms", PIER)).toBeNull();
      fake.state.put = null;
      for (const _ of [1, 2, 3]) {
        expect(await linked(6_000, session, "people", ANA)).toMatch(NOT_BACK);
      }
      expect(puts(fake)).toHaveLength(1);
      fake.edit(README, `---\nrooms: ["${PIER}"]\n---\n`);
      expect(await linked(0, session, "people", ANA)).toBeNull();
      expect(fake.at(README)).toBe(`---\nrooms: ["${PIER}"]\npeople: ["${ANA}"]\n---\n`);
    });

    it("knows it of each README, whichever was written last", async () => {
      const BOAT = "60-sessions/active/2026-12-21-boat/README.md";
      const readme = (path: string) => ({ domain: "harbor", path, title: "S", text: before });
      const fake = drives(readme(README), readme(BOAT));
      const boat = { ...session, node: `n:harbor:${BOAT}` };
      fake.state.put = late;
      expect(await linked(0, session, "rooms", PIER)).toBeNull();
      expect(await linked(0, boat, "rooms", PIER)).toBeNull();
      fake.state.put = null;
      expect(await linked(6_000, session, "rooms", "matrix:roomid/quay:h")).toMatch(NOT_BACK);
      expect(await linked(6_000, boat, "rooms", "matrix:roomid/quay:h")).toMatch(NOT_BACK);
      expect(puts(fake)).toHaveLength(2);
    });

    it("goes on once another device wrote the README, though its text is the one from before", async () => {
      const fake = harbor();
      fake.state.put = late;
      expect(await linked(0, session, "rooms", PIER)).toBeNull();
      fake.state.put = null;
      // Both arrived at once: ours, and another device's that took it back.
      fake.edit(README, before);
      expect(await linked(0, session, "people", ANA)).toBeNull();
      expect(fake.at(README)).toContain(`people: ["${ANA}"]`);
    });

    it("is not held back for good by one the drive refused after it had waited in the queue", async () => {
      const fake = harbor();
      fake.state.put = () => ({ outcome: "queued" });
      expect(await linked(0, session, "rooms", PIER)).toBeNull();
      fake.state.put = null;
      expect(await linked(6_000, session, "people", ANA)).toMatch(NOT_BACK);
      expect(await linked(0, session, "people", ANA)).toBeNull();
      expect(fake.at(README)).toContain(`people: ["${ANA}"]`);
    });

    it("remembers no more than the last of them", async () => {
      const paths = Array.from(
        { length: MOST_SENT + 1 },
        (_, at) => `60-sessions/active/2026-12-20-s${at}/README.md`,
      );
      const fake = drives(
        ...paths.map((path) => ({ domain: "harbor", path, title: "S", text: before })),
      );
      const of = (at: number) => ({ ...session, node: `n:harbor:${paths[at]}` });
      fake.state.put = late;
      for (const at of paths.keys()) {
        expect(await linked(0, of(at), "rooms", PIER)).toBeNull();
      }
      fake.state.put = null;
      expect(await linked(6_000, of(1), "rooms", "!x:h")).toMatch(NOT_BACK);
      expect(await linked(0, of(0), "rooms", "!x:h")).toBeNull();
    });
  });

  describe("where others can read it", () => {
    const AT = { server: "https://hq.example", domain: "harbor", drive: "harbor" };
    const one = (id: string, name: string, agent = false) => ({ id, name, agent });
    const [anaReads, scribe] = [one("a1", "Ana"), one("g1", "Scribe", true)];
    const question = () => readersStore.getState().question;
    const comes = () => vi.waitFor(() => expect(question()).not.toBeNull());
    let leave = () => {};
    beforeEach(() => {
      const release = hostReaders();
      leave = () => {
        leave = () => {};
        release();
      };
      vi.mocked(driveReaders).mockResolvedValue({ readers: [anaReads, scribe], agreed: false });
    });
    afterEach(() => leave());

    it.each([
      ["rooms", ROOM.roomId, PIER],
      ["people", ANA, ANA],
    ] as const)("names who reads the drive before it writes %s, and writes on the yes", async (key, value, entry) => {
      const fake = harbor();
      const writes = linkToSession(session, key, value);
      await comes();
      expect(question()).toMatchObject({
        domain: "harbor",
        drive: "harbor",
        session: "Harbor",
        key,
        entry,
        readers: [anaReads, scribe],
        moved: false,
      });
      expect(puts(fake)).toEqual([]);
      question()?.answer(true);
      expect(await writes).toBeNull();
      // The yes is to those who were named, on that very drive.
      expect(vi.mocked(driveReadersAgree).mock.calls).toEqual([[AT, ["a1", "g1"]]]);
      expect(vi.mocked(driveReaders).mock.calls).toEqual([[AT]]);
      expect(fake.at(README)).toContain(`${key}: ["${entry}"]`);
      expect(question()).toBeNull();
    });

    it("writes nothing on a no, and remembers none", async () => {
      const fake = harbor();
      const writes = linkToSession(session, "rooms", PIER);
      await comes();
      question()?.answer(false);
      expect(await writes).toBe(NOT_WANTED);
      expect(puts(fake)).toEqual([]);
      expect(driveReadersAgree).not.toHaveBeenCalled();
    });

    it("asks nobody who said yes to them already, and nobody about what is taken out", async () => {
      const fake = harbor();
      vi.mocked(driveReaders).mockResolvedValue({ readers: [anaReads], agreed: true });
      expect(await linkToSession(session, "rooms", PIER)).toBeNull();
      // Listed already: nothing is written, so nothing is asked.
      vi.mocked(driveReaders).mockResolvedValue({ readers: [anaReads, scribe], agreed: false });
      expect(await linkToSession(session, "rooms", PIER)).toBeNull();
      expect(await linkToSession(session, "rooms", PIER, true)).toBeNull();
      expect(driveReaders).toHaveBeenCalledTimes(1);
      expect(puts(fake)).toHaveLength(2);
    });

    it("asks again, of those who read it now, when they changed under the question", async () => {
      const fake = harbor();
      vi.mocked(driveReadersAgree).mockResolvedValueOnce(false);
      const writes = linkToSession(session, "rooms", PIER);
      await comes();
      const bo = one("b1", "Bo");
      vi.mocked(driveReaders).mockResolvedValue({ readers: [anaReads, bo], agreed: false });
      question()?.answer(true);
      await comes();
      expect(question()).toMatchObject({ readers: [anaReads, bo], moved: true });
      expect(puts(fake)).toEqual([]);
      question()?.answer(true);
      expect(await writes).toBeNull();
      expect(vi.mocked(driveReadersAgree).mock.lastCall).toEqual([AT, ["a1", "b1"]]);
    });

    it.each([
      ["rejects", () => Promise.reject({ message: "no directory of harbor" })],
      ["is not known", () => Promise.resolve({ readers: null, agreed: false })],
    ])("says so and asks each time while who reads it %s", async (_, answers) => {
      const fake = harbor();
      vi.mocked(driveReaders).mockImplementation(answers);
      for (const room of [PIER, "matrix:roomid/quay:h"]) {
        const writes = linkToSession(session, "rooms", room);
        await comes();
        expect(question()?.readers).toBeNull();
        question()?.answer(true);
        expect(await writes).toBeNull();
      }
      expect(puts(fake)).toHaveLength(2);
      expect(driveReadersAgree).not.toHaveBeenCalled();
    });

    it("looks at the README once more after the yes", async () => {
      const fake = harbor();
      const writes = linkToSession(session, "rooms", PIER);
      await comes();
      fake.edit(README, `${before}more\n`);
      question()?.answer(true);
      expect(await writes).toMatch(/has just changed/);
      expect(puts(fake)).toEqual([]);
    });

    it.each([
      ["the account", () => accountsStore.getState().clear()],
      ["the domains", () => shellRegistryStore.setState({ registry: null })],
      ["whoever asks", () => leave()],
    ])("takes the names off the screen, and writes nothing, when %s went", async (_, goes) => {
      const fake = harbor();
      const writes = linkToSession(session, "rooms", PIER);
      await comes();
      goes();
      expect(question()).toBeNull();
      expect(await writes).toBe(NOT_WANTED);
      expect(puts(fake)).toEqual([]);
    });

    it("names nobody whose account went while they were looked up", async () => {
      const fake = harbor();
      let tell = (_: { readers: (typeof anaReads)[]; agreed: boolean }) => {};
      vi.mocked(driveReaders).mockReturnValue(
        new Promise((resolve) => {
          tell = resolve;
        }),
      );
      const writes = linkToSession(session, "rooms", PIER);
      await vi.waitFor(() => expect(driveReaders).toHaveBeenCalled());
      accountsStore.getState().clear();
      tell({ readers: [anaReads], agreed: true });
      expect(await writes).toBe(NOT_WANTED);
      expect(puts(fake)).toEqual([]);
      expect(question()).toBeNull();
    });

    it("writes nothing where the person cannot be asked", async () => {
      const fake = harbor();
      leave();
      expect(await linkToSession(session, "rooms", PIER)).toMatch(/could not ask you/);
      expect(puts(fake)).toEqual([]);
    });
  });

  it("puts no word of a drive's own into the log, only what kind of failure it was", async () => {
    const fake = harbor();
    vi.mocked(frontendErrorReport).mockClear();
    fake.away.add("harbor");
    // One it has not said before: a failure is logged once.
    fake.says = { reason: "graph_closed", words: "60-sessions/active/secret of harbor" };
    expect((await sessionsOfRoom(ROOM.roomId)).unread).toEqual(["harbor"]);
    const logged = JSON.stringify(vi.mocked(frontendErrorReport).mock.calls);
    expect(logged).toContain("UNAVAILABLE/graph_closed");
    expect(logged).not.toContain("secret");
  });

  it("adds nothing that leads nowhere, and no note of another drive", async () => {
    const fake = drives(
      note("harbor", ANA, "Ana"),
      sessionReadme("harbor", HARBOR, {}),
      sessionReadme("harbor", "", {}, { path: "10-notes/README.md" }),
    );
    expect(await linkToSession(session, "rooms", "#pier:h")).toBe("This is no room's address.");
    // Another file of the drive, though it is called README.md.
    const notes = { ...session, node: "n:harbor:10-notes/README.md" };
    expect(await linkToSession(notes, "rooms", PIER)).toMatch(/not find/);
    for (const path of ["../x.md", "/x.md", "20-people/gone.md", "20-people"]) {
      expect(await linkToSession(session, "people", path)).toMatch(/only a note of .* harbor/);
    }
    expect(await linkToSession({ ...session, node: "n:other" }, "rooms", PIER)).toMatch(/not find/);
    expect(await linkToSession({ ...session, domain: "gone" }, "rooms", PIER)).toMatch(/not find/);
    expect(puts(fake)).toEqual([]);
  });

  it("takes out what leads nowhere, and offers to put back only what leads somewhere", async () => {
    const fake = harbor(`---\nrooms: ["${PIER}", "#old:h"]\npeople: ["../x.md"]\n---\n`);
    expect(await takeOut(session, "people", "../x.md", false)).toBeNull();
    expect(await takeOut(session, "rooms", "#old:h", false)).toBeNull();
    expect(vi.mocked(toast).mock.lastCall?.[1]).toEqual({ action: undefined });
    expect(await takeOut(session, "rooms", PIER, true)).toBeNull();
    expect(fake.at(README)).toBe("---\nrooms: []\npeople: []\n---\n");
    const { action } = vi.mocked(toast).mock.lastCall?.[1] as unknown as {
      action: { onClick(): void };
    };
    action.onClick();
    await vi.waitFor(() => expect(fake.at(README)).toContain(`rooms: ["${PIER}"]`));
    // Another device took it out meanwhile, and the map does not know.
    fake.edit(README, "---\nrooms: []\n---\n");
    expect(await takeOut(session, "rooms", PIER, true)).toMatch(/does not list it any more/);
  });

  it("says why in keeper's own words, and that the map is behind when only that failed", async () => {
    const fake = harbor();
    fake.state.maps = false;
    expect(await linkToSession(session, "rooms", PIER)).toBeNull();
    expect(toast).toHaveBeenCalledWith(expect.stringContaining("the map does not show it"));
    vi.mocked(sessionLinksEdit).mockRejectedValue({ message: "keeper cannot change `rooms`." });
    expect(await linkToSession(session, "rooms", PIER)).toBe("keeper cannot change `rooms`.");
  });

  it("offers the active sessions of the drives that may be written, the newest first", async () => {
    drives(
      sessionReadme("harbor", HARBOR, {}),
      sessionReadme("harbor", "archive/2026/2026-12-21-was", {}),
      sessionReadme("harbor", "active/_template", {}),
      { domain: "harbor", path: "60-sessions/active/2026-12-24-bare/notes.md" },
      { domain: "family", path: "60-sessions/active/2026-12-23-boat/README.md", unmapped: true },
      sessionReadme("closed", "active/2026-12-25-no", {}),
    );
    vi.mocked(filesReadonlyRoots).mockResolvedValue(
      ["harbor", "family", "closed"].map((domain) => ({
        domain,
        drive: domain,
        write: { writable: domain !== "closed", reason: null },
      })) as ReadOnlyRootVm[],
    );
    const { choices, unread } = await activeSessions();
    expect(unread).toEqual([]);
    expect(choices.map(({ name }) => name)).toEqual([
      "2026-12-24-bare",
      "2026-12-23-boat",
      "2026-12-20-harbor",
    ]);
    expect((await activeSessions("family")).choices).toHaveLength(1);
    expect(await sessionAt(choices[0])).toMatch(/has no README/);
    expect(await sessionAt(choices[1])).toMatch(/not on the map yet/);
    expect(await sessionAt(choices[2])).toMatchObject({ node: `n:harbor:${README}` });
  });
});
