/**
 * The index of the recordings on this disk and the drives' rows as one list (graph-modules E03 S2):
 * E03-REQ-08 to E03-REQ-10 over what Rust answers.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RecordingHitVm, RecordingsInDriveVm } from "@/lib/ipc/client";
import type { DriveRecordingVm } from "@/lib/ipc/gen/DriveRecordingVm";
import type { DriveMeetings, RecordingOf } from "@/lib/meetings";
import { openEvent, openedEventStore } from "./calendar-open";
import type { MeetingGo } from "./recordings-meetings";
import { followSaved, joined, ROWS_READ, readIndex, withMeetings } from "./recordings-saved";

const device = vi.hoisted(() => ({
  searchRecordings: vi.fn(),
  recordingDestinationProfiles: vi.fn(),
  recordingsInDrives: vi.fn(),
  recordingsSorted: vi.fn(),
  listenRecordingsReconciled: vi.fn(async () => () => {}),
  listenRecordingRemoved: vi.fn(async () => () => {}),
  recordingsReconcileNow: vi.fn(async () => true),
}));
const calendar = vi.hoisted(() => {
  const looks = new Set<(domain: string) => unknown>();
  return {
    /** The ties of `domain` are others now. */
    tell: (domain: string) => Promise.all([...looks].map((look) => look(domain))),
    onTied: (look: (domain: string) => unknown) => {
      looks.add(look);
      return () => void looks.delete(look);
    },
    readMeetings: vi.fn(),
    tieTo: vi.fn(async () => null as string | null),
    untie: vi.fn(async () => null as string | null),
  };
});
vi.mock("@/lib/meetings", () => calendar);
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...device,
}));
vi.mock("@/lib/failure", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

const KEPT = "media/recordings";
const PROFILES = ["alpha", "beta"].map((domain) => ({
  id: `files-${domain}`,
  name: "main",
  recordingsRoot: `/home/ada/${domain}/${KEPT}`,
  subfolder: KEPT,
}));

/** A recording as its drive's rows tell it: `2026-12-20 0905 harbor-walk`. */
const row = (name: string, parts: Partial<DriveRecordingVm> = {}): DriveRecordingVm => {
  const [date, clock, ...title] = name.split(" ");
  return {
    folder: `${KEPT}/2026/${name}`,
    folderId: `folder ${name}`,
    mediaIds: ["sound"],
    sizeBytes: 4_000_000,
    title: title.join(" ") || null,
    recordedAt: `${date}T${clock.slice(0, 2)}:${clock.slice(2)}`,
    changedMs: null,
    here: false,
    ...parts,
  };
};
const drive = (
  domain: string,
  recordings: DriveRecordingVm[],
  parts: Partial<RecordingsInDriveVm> = {},
): RecordingsInDriveVm => ({
  domain,
  drive: "main",
  profileId: `files-${domain}`,
  recordings,
  total: recordings.length,
  unread: false,
  ...parts,
});
const at = (said: string) => new Date(said).getTime();
/** The same recording as the index of this disk has it. */
const hit = (domain: string, name: string, parts: Partial<RecordingHitVm> = {}): RecordingHitVm => {
  const { recordedAt } = row(name);
  return {
    sessionId: `session ${name}`,
    relativePath: `2026/${name}`,
    absolutePath: `/home/ada/${domain}/${KEPT}/2026/${name}`,
    title: "Harbor walk, the long way",
    startedTs: at(recordedAt ?? "") + 12_000,
    endedTs: at(recordedAt ?? "") + 2_892_000,
    durationMs: 2_880_000,
    totalBytes: 4_000_000,
    durability: "pushed",
    tags: [],
    playablePath: `/home/ada/${domain}/${KEPT}/2026/${name}/audio-0000.m4a`,
    transcript: null,
    transcribable: true,
    ...parts,
  };
};

let index: RecordingHitVm[];
let drives: RecordingsInDriveVm[] | null;
/** How many the index holds in all, where that is more than it lists. */
let more: number;

beforeEach(() => {
  index = [];
  drives = [];
  more = 0;
  device.searchRecordings.mockReset().mockImplementation(async ({ profileId }) => {
    const root = PROFILES.find(({ id }) => id === profileId)?.recordingsRoot ?? "";
    const rows = index.filter(({ absolutePath }) => absolutePath.startsWith(root));
    return { rows, total: rows.length + more };
  });
});

const both = async (profiles = PROFILES) => joined(await readIndex(profiles), drives, profiles);
const read = async (profiles = PROFILES) => (await both(profiles)).saved;

describe("the recordings of every drive (E03-REQ-08)", () => {
  it("lists two of alpha and one of beta, newest first, each in its drive", async () => {
    drives = [
      drive("alpha", [row("2026-12-22 1403 omi"), row("2026-12-20 0905 harbor-walk")]),
      drive("beta", [row("2026-12-21 1000")]),
    ];
    const { rows, total, unread } = await read();
    expect(rows.map(({ domain, title, startedTs }) => [domain, title, startedTs])).toEqual([
      ["alpha", "omi", at("2026-12-22T14:03")],
      ["beta", null, at("2026-12-21T10:00")],
      ["alpha", "harbor-walk", at("2026-12-20T09:05")],
    ]);
    expect(total).toBe(3);
    expect(unread).toBeUndefined();
  });

  it("has one row for what the index and the rows both know, with the index's title and length", async () => {
    index = [hit("alpha", "2026-12-20 0905 harbor-walk")];
    drives = [drive("alpha", [row("2026-12-20 0905 harbor-walk", { here: true })])];
    const { rows, total } = await read();
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      ...index[0],
      domain: "alpha",
      profileId: "files-alpha",
      elsewhere: false,
    });
    expect(total).toBe(1);
  });

  it("says where the drive has each, by which it opens (D-77)", async () => {
    const name = "2026-12-20 0905 harbor-walk";
    index = [hit("alpha", name)];
    drives = [
      drive("alpha", [row(name, { mediaIds: ["one", "two"] }), row("2026-12-19 0905")], {
        drive: "papers",
      }),
    ];
    const folder = `${KEPT}/2026`;
    expect((await read()).rows.map(({ inDrive }) => inDrive)).toEqual([
      { drive: "papers", folder: `${folder}/${name}`, media: ["one", "two"] },
      { drive: "papers", folder: `${folder}/2026-12-19 0905`, media: ["sound"] },
    ]);
  });

  it("keeps two drives' recordings of one name apart", async () => {
    index = [hit("alpha", "2026-12-20 0905")];
    drives = ["alpha", "beta"].map((domain) => drive(domain, [row("2026-12-20 0905")]));
    const { rows, total } = await read();
    expect(rows.map(({ domain, durationMs }) => [domain, durationMs])).toEqual([
      ["alpha", 2_880_000],
      ["beta", null],
    ]);
    expect(total).toBe(2);
  });

  it("matches a folder whose accents the disk writes apart, and by where it lies when the index does not say its drive", async () => {
    const name = "2026-12-20 0905 łódź-é";
    index = [hit("alpha", name.normalize("NFD"))];
    drives = [drive("alpha", [row(name.normalize("NFC"))])];
    expect((await read()).rows).toHaveLength(1);
    const search = device.searchRecordings.getMockImplementation();
    device.searchRecordings.mockImplementation(async (filter) => {
      if (filter.profileId !== null) throw new Error("locked");
      return search?.(filter);
    });
    const { rows, total } = await read();
    expect(rows.map(({ profileId }) => profileId)).toEqual(["files-alpha"]);
    expect(total).toBe(1);
    // Nor when the drives that keep recordings could not be read at all.
    const unknown = await read([]);
    expect(unknown.rows.map(({ domain, durationMs }) => [domain, durationMs])).toEqual([
      ["alpha", 2_880_000],
    ]);
    expect(unknown.total).toBe(1);
  });

  it("counts what is on this disk alone: not sent yet, or in a plain folder", async () => {
    index = [
      hit("alpha", "2026-12-23 0800 just-made"),
      hit("alpha", "2026-12-20 0905 harbor-walk"),
      hit("plain", "2026-12-19 0905"),
    ];
    drives = [
      drive("alpha", [row("2026-12-21 1000 elsewhere"), row("2026-12-20 0905 harbor-walk")]),
    ];
    const { rows, total } = await read();
    expect(rows.map(({ relativePath }) => relativePath.split("/").pop())).toEqual([
      "2026-12-23 0800 just-made",
      "2026-12-21 1000 elsewhere",
      "2026-12-20 0905 harbor-walk",
      "2026-12-19 0905",
    ]);
    expect(rows[3].domain).toBeUndefined();
    expect(total).toBe(4);
  });

  it("lists the newest of all drives together, with the whole count beside it", async () => {
    const page = (day: number) =>
      Array.from({ length: ROWS_READ }, (_, n) =>
        row(`2026-12-${day} ${String(23 - Math.floor(n / 60)).padStart(2, "0")}${59 - (n % 60)}`),
      );
    drives = [drive("alpha", page(20), { total: 70 }), drive("beta", page(21), { total: 90 })];
    const { rows, total } = await read();
    expect(rows).toHaveLength(ROWS_READ);
    expect(new Set(rows.map(({ domain }) => domain))).toEqual(new Set(["beta"]));
    expect(total).toBe(160);
    // One of the index that is older than a full page is among those counted already.
    index = [hit("beta", "2026-12-01 0905")];
    expect((await read()).total).toBe(160);
  });

  it("puts one whose folder says no time where its manifest's change does", async () => {
    const loose = row("2026-12-01 0000", {
      folder: `${KEPT}/harbor`,
      title: "harbor",
      recordedAt: null,
      changedMs: at("2026-12-21T12:00"),
    });
    drives = [drive("alpha", [row("2026-12-22 1403"), loose, row("2026-12-20 0905")])];
    const { rows } = await read();
    expect(rows.map(({ title, startedTs }) => [title, startedTs === null])).toEqual([
      [null, false],
      ["harbor", true],
      [null, false],
    ]);
  });
});

describe("where the two do not agree", () => {
  it("counts what the index holds beyond its page, though none of it was sent", async () => {
    index = [hit("alpha", "2026-12-20 0905")];
    more = 79;
    drives = [drive("alpha", [])];
    expect((await read([PROFILES[0]])).total).toBe(80);
  });

  it("matches a folder that the role names in other capitals", async () => {
    index = [hit("alpha", "2026-12-20 0905 harbor-walk")];
    drives = [drive("alpha", [row("2026-12-20 0905 harbor-walk")])];
    const capitals = PROFILES.map((one) => ({ ...one, subfolder: "Media/Recordings" }));
    expect((await read(capitals)).rows).toHaveLength(1);
  });

  it("does not give one drive's recording the other's title when the index says no drive", async () => {
    index = [hit("beta", "2026-12-20 0905")];
    drives = ["alpha", "beta"].map((domain) => drive(domain, [row("2026-12-20 0905")]));
    const search = device.searchRecordings.getMockImplementation();
    device.searchRecordings.mockImplementation(async (filter) => {
      if (filter.profileId !== null) throw new Error("locked");
      return search?.(filter);
    });
    const { rows } = await read();
    expect(rows.map(({ domain, durationMs }) => [domain, durationMs])).toEqual([
      ["beta", 2_880_000],
      ["alpha", null],
    ]);
  });

  it("doubts what only one side has: renamed or removed there, or fetched and not in the index", async () => {
    index = [hit("alpha", "2026-12-20 0905 harbor-walk"), hit("plain", "2026-12-19 0905")];
    drives = [
      drive("alpha", [
        row("2026-12-22 1403 fetched", { here: true }),
        row("2026-12-20 0905 renamed"),
        row("2026-12-18 0905 only-there"),
      ]),
    ];
    expect((await both()).doubtful).toEqual([
      `files-alpha/${KEPT}/2026/2026-12-22 1403 fetched`,
      `files-alpha/${KEPT}/2026/2026-12-20 0905 harbor-walk`,
    ]);
    // Of a drive that was not read nothing can be doubted.
    drives = [drive("alpha", [], { unread: true })];
    expect((await both()).doubtful).toEqual([]);
  });

  it("does not doubt a second drive or trigger reconcile when the first drive fills the global top page", async () => {
    const names = (date: string) =>
      Array.from(
        { length: ROWS_READ },
        (_, n) => `${date} ${String(23 - Math.floor(n / 60)).padStart(2, "0")}${59 - (n % 60)}`,
      );
    const alphaNames = names("2026-12-21");
    const betaNames = names("2026-11-20");
    const alphaHits = alphaNames.map((name) => hit("alpha", name, { sessionId: `alpha-${name}` }));
    const betaHits = betaNames.map((name) => hit("beta", name, { sessionId: `beta-${name}` }));
    const allHits = [...alphaHits, ...betaHits].sort(
      (a, b) => (b.startedTs ?? 0) - (a.startedTs ?? 0),
    );
    const totals = new Map<string | null, number>([
      [null, 165],
      ["files-alpha", 70],
      ["files-beta", 95],
    ]);
    device.searchRecordings.mockImplementation(async ({ profileId, limit }) => {
      const root = PROFILES.find(({ id }) => id === profileId)?.recordingsRoot ?? "";
      const matched = allHits.filter(({ absolutePath }) => absolutePath.startsWith(root));
      return {
        rows: matched.slice(0, limit ?? ROWS_READ),
        total: totals.get(profileId ?? null) ?? matched.length,
      };
    });
    drives = [
      drive(
        "alpha",
        alphaNames.map((name) => row(name, { here: true })),
        { total: 70 },
      ),
      drive(
        "beta",
        betaNames.map((name) => row(name, { here: true })),
        { total: 95 },
      ),
    ];

    const first = await both();
    expect(first.doubtful).toEqual([]);
    expect(first.saved.total).toBe(165);
    expect(first.saved.rows).toHaveLength(ROWS_READ);
    expect(new Set(first.saved.rows.map(({ sessionId }) => sessionId)).size).toBe(ROWS_READ);
    expect(new Set(first.saved.rows.map(({ domain }) => domain))).toEqual(new Set(["alpha"]));

    // An older indexed recording of beta pushed below beta's drive page by a newer remote one
    // stays neither unsent nor doubtful, and total reflects the remote addition.
    drives = [
      drives[0],
      drive(
        "beta",
        [
          row("2026-11-21 1000 elsewhere", { here: false }),
          ...betaNames.slice(0, ROWS_READ - 1).map((name) => row(name, { here: true })),
        ],
        { total: 96 },
      ),
    ];
    const withRemote = await both();
    expect(withRemote.doubtful).toEqual([]);
    expect(withRemote.saved.total).toBe(166);

    // Through followSaved: recordingsReconcileNow is never called for this two-drive archive.
    drives = [
      drive(
        "alpha",
        alphaNames.map((name) => row(name, { here: true })),
        { total: 70 },
      ),
      drive(
        "beta",
        betaNames.map((name) => row(name, { here: true })),
        { total: 95 },
      ),
    ];
    device.recordingDestinationProfiles.mockResolvedValue(PROFILES);
    device.recordingsInDrives.mockResolvedValue(drives);
    device.recordingsReconcileNow.mockClear();
    calendar.readMeetings.mockResolvedValue([]);
    let latest: { total: number } | "failed" | null = null;
    const follow = followSaved(
      () => {},
      (next) => {
        latest = next(latest as never) as typeof latest;
      },
    );
    await vi.waitFor(() => expect(latest).toMatchObject({ total: 165 }));
    expect(device.recordingsReconcileNow).not.toHaveBeenCalled();
    follow.stop();
  });

  it("lists one kind as the drives say it, and what the index alone has only where silence is hidden", () => {
    const talk = "2026-12-22 1403 talk";
    const quiet = "2026-12-22 1503 quiet";
    const unsent = "2026-12-22 1603 unsent";
    const index = {
      rows: [unsent, quiet, talk].map((name) => ({
        ...hit("alpha", name),
        profileId: "files-alpha",
      })),
      total: 3,
      inDrive: new Map([["files-alpha", 3]]),
    };
    const elsewhere = { ...hit("gamma", "2026-12-22 1703 plain"), profileId: null };
    const asked = (only: "conversation" | "spoken", names: string[]) =>
      joined(
        { ...index, rows: [elsewhere, ...index.rows], total: 4 },
        [
          drive(
            "alpha",
            names.map((name) => row(name, { here: true })),
            { sorted: true, leftOut: [{ folder: `${KEPT}/2026/${quiet}` }], ofAll: 2 },
          ),
        ],
        PROFILES,
        only,
      );
    const named = ({ saved }: ReturnType<typeof joined>) =>
      saved.rows.map(({ relativePath }) => relativePath.slice(5));

    const talks = asked("conversation", [talk]);
    expect(named(talks)).toEqual([talk]);
    // Of all there are the two in the drive, the one not sent yet and the one in no drive.
    expect(talks.saved).toMatchObject({ total: 1, all: 4, sorted: true });
    // What plays it is still the index's to say.
    expect(talks.saved.rows[0]).toMatchObject({ durationMs: 2_880_000, elsewhere: false });
    expect(talks.doubtful).toEqual([]);

    const spoken = asked("spoken", [talk]);
    expect(named(spoken)).toEqual(["2026-12-22 1703 plain", unsent, talk]);
    expect(spoken.saved).toMatchObject({ total: 3, all: 4 });

    // The drives alone know kinds: without them nothing is of one and nothing is silent, and that is said.
    const none = joined(index, null, PROFILES, "conversation");
    expect(none.saved).toMatchObject({ rows: [], total: 0, all: 3 });
    expect(none.saved.unread).toContain("could not be read");
    const unasked = joined(index, null, PROFILES, "spoken");
    expect(unasked.saved).toMatchObject({ total: 3, all: 3 });
    expect(unasked.saved.rows).toHaveLength(3);
  });

  it("hides a silent one the index took from another folder, and counts what lies in no drive past its page", () => {
    const heard = "2026-12-22 1403 heard";
    const copy = "2026-12-22 1403 heard (2)";
    const taken = { ...hit("alpha", copy), sessionId: "outside.heard", profileId: "files-alpha" };
    const plain = { ...hit("gamma", "2026-12-22 1703 plain"), profileId: null };
    const { saved } = joined(
      // 120 lie in plain folders, of which the index's page lists one.
      { rows: [plain, taken], total: 121, inDrive: new Map([["files-alpha", 1]]) },
      [
        drive("alpha", [], {
          sorted: true,
          leftOut: [{ folder: `${KEPT}/2026/${heard}`, sessionId: "outside.heard" }],
          ofAll: 1,
        }),
      ],
      PROFILES,
      "spoken",
    );
    expect(saved.rows.map(({ relativePath }) => relativePath)).toEqual([
      "2026/2026-12-22 1703 plain",
    ]);
    expect(saved).toMatchObject({ total: 120, all: 121 });
  });

  it("counts what the index has of a drive that is behind, also where silence is hidden", () => {
    const rows = [{ ...hit("alpha", "2026-12-22 1403 one"), profileId: "files-alpha" }];
    const index = { rows, total: 120, inDrive: new Map([["files-alpha", 120]]) };
    const behind = drive("alpha", [], { unread: true, ofAll: 0, leftOut: [] });
    const { saved } = joined(index, [behind], PROFILES, "spoken");
    expect(saved).toMatchObject({ total: 120, all: 120 });
  });

  it("asks the index for its newest without the silent ones, as the drives call them now, and counts all", async () => {
    device.recordingDestinationProfiles.mockResolvedValue(PROFILES);
    device.recordingsInDrives.mockResolvedValue([drive("alpha", [], { sorted: true })]);
    const told = (...names: string[]) => ({
      sorted: true,
      stay: false,
      drives: [
        {
          profileId: PROFILES[0].id,
          recordings: names.map((name) => ({ folder: `${KEPT}/2026/${name}` })),
        },
      ],
      unread: false,
    });
    device.recordingsSorted.mockResolvedValue(told("quiet"));
    type Asked = { folders?: { of: string[] }; profileId: string | null; limit: number };
    const asked: Asked[] = [];
    device.searchRecordings.mockImplementation(async (filter: Asked) => {
      asked.push(filter);
      return { rows: [], total: filter.folders === undefined && filter.profileId === null ? 7 : 0 };
    });
    calendar.readMeetings.mockResolvedValue([]);
    let latest: unknown = null;
    const follow = followSaved(
      () => {},
      (next) => {
        latest = next(latest as never);
      },
    );
    await vi.waitFor(() => expect(latest).toMatchObject({ total: 7 }));
    expect(asked.some(({ folders }) => folders !== undefined)).toBe(false);

    const narrowed = () =>
      asked.flatMap(({ folders }) => (folders === undefined ? [] : [folders.of]));
    follow.only("spoken");
    // How many there are is said of all of them.
    await vi.waitFor(() => expect(latest).toMatchObject({ only: "spoken", all: 7 }));
    expect(narrowed()[0]).toEqual([`${PROFILES[0].id}/2026/quiet`]);
    // One more is silent by now, and nothing told the index.
    device.recordingsSorted.mockResolvedValue(told("quiet", "later"));
    follow.only(undefined);
    follow.only("spoken");
    await vi.waitFor(() => expect(narrowed().slice(-1)[0]).toHaveLength(2));
    follow.only(undefined);
    await vi.waitFor(() => expect(latest).not.toHaveProperty("only"));
    follow.stop();
  });

  it("counts of every kind also where a drive has half arrived and most of it is silent", () => {
    // 1000 in the index, 400 of them silent; of the drive 500 rows are here, 200 of those silent.
    const rows = [{ ...hit("alpha", "2026-12-22 1403 one"), profileId: "files-alpha" }];
    const index = { rows, total: 1000, inDrive: new Map([["files-alpha", 1000]]) };
    const half = drive("alpha", [], { unread: true, total: 300, ofAll: 500, leftOut: [] });
    expect(joined(index, [half], PROFILES, "spoken").saved).toMatchObject({
      all: 1000,
      total: 800,
    });
  });

  it("asks for a kind at once, and goes on saying how many there are of all", async () => {
    device.recordingDestinationProfiles.mockResolvedValue(PROFILES);
    const [talk, quiet] = ["2026-12-22 1403 talk", "2026-12-22 1503 quiet"];
    device.recordingsInDrives.mockImplementation(async (only?: string) => [
      drive(
        "alpha",
        (only === undefined ? [quiet, talk] : [talk]).map((name) => row(name)),
        {
          sorted: true,
          ...(only === undefined ? {} : { ofAll: 2, leftOut: [] }),
        },
      ),
    ]);
    calendar.readMeetings.mockResolvedValue([]);
    let latest: unknown = null;
    const follow = followSaved(
      () => {},
      (next) => {
        latest = next(latest as never);
      },
    );
    await vi.waitFor(() => expect(latest).toMatchObject({ total: 2 }));
    expect(latest).not.toHaveProperty("only");
    follow.only("conversation");
    await vi.waitFor(() =>
      expect(latest).toMatchObject({ total: 1, only: "conversation", all: 2, sorted: true }),
    );
    expect(device.recordingsInDrives).toHaveBeenLastCalledWith("conversation");
    follow.only(undefined);
    await vi.waitFor(() => expect(latest).toMatchObject({ total: 2 }));
    expect(latest).not.toHaveProperty("only");
    follow.stop();
  });

  it("does not mark the drive's trailing page row doubtful when an unsent local row shifts a truncated index page", async () => {
    // 95 rows in beta's index (1 newest unsent + 49 synced on page 1, plus 45 older);
    // 94 synced rows on beta's drive (page 1 has the 49 synced + 1 older trailing row).
    const syncedNames = Array.from(
      { length: ROWS_READ },
      (_, n) =>
        `2026-11-20 ${String(23 - Math.floor(n / 60)).padStart(2, "0")}${String(59 - (n % 60)).padStart(2, "0")}`,
    );
    const unsentName = "2026-12-22 1000";
    // Page 1 of beta's index: the unsent row + the first 49 synced rows; give the oldest
    // indexed row +30s within its minute to verify minute-granularity boundary handling.
    const oldestSynced = syncedNames[ROWS_READ - 2];
    const betaPage = [
      hit("beta", unsentName, { sessionId: "beta-unsent" }),
      ...syncedNames.slice(0, ROWS_READ - 1).map((name, i) =>
        hit("beta", name, {
          sessionId: `beta-${name}`,
          ...(i === ROWS_READ - 2 ? { startedTs: at("2026-11-20T23:11") + 30_000 } : {}),
        }),
      ),
    ];
    expect(oldestSynced).toBe("2026-11-20 2311");
    device.searchRecordings.mockImplementation(async (filter) => {
      if (filter.profileId === "files-beta") return { rows: betaPage, total: 95 };
      if (filter.profileId === "files-alpha") return { rows: [], total: 0 };
      return { rows: betaPage, total: 95 };
    });
    drives = [
      drive(
        "beta",
        syncedNames.map((name) => row(name, { here: true })),
        { total: 94 },
      ),
    ];

    const joinedOne = await both();
    expect(joinedOne.doubtful).toEqual([`files-beta/media/recordings/2026/${unsentName}`]);
    expect(joinedOne.saved.total).toBe(95);

    // A row genuinely missing in the middle of the indexed page's time range is still doubtful,
    // while a same-minute boundary row stays outside the page.
    const sameMinuteBoundary = `${oldestSynced} extra`;
    const missingInMiddle = "2026-11-20 2330 missing-here";
    drives = [
      drive(
        "beta",
        [
          row(missingInMiddle, { here: true }),
          ...syncedNames.slice(0, ROWS_READ - 1).map((name) => row(name, { here: true })),
          row(sameMinuteBoundary, { here: true }),
        ],
        { total: 95 },
      ),
    ];
    const joinedTwo = await both();
    expect(joinedTwo.doubtful).toEqual([
      `files-beta/media/recordings/2026/${missingInMiddle}`,
      `files-beta/media/recordings/2026/${unsentName}`,
    ]);
  });
});

describe("where its files are (E03-REQ-09)", () => {
  it("is elsewhere by the rows, though the index still names what played it", async () => {
    index = [hit("alpha", "2026-12-20 0905 harbor-walk")];
    drives = [
      drive("alpha", [
        row("2026-12-22 1403 omi", { here: true }),
        row("2026-12-20 0905 harbor-walk"),
      ]),
    ];
    const { rows } = await read();
    expect(rows.map(({ elsewhere }) => elsewhere)).toEqual([false, true]);
    // Nothing on this disk to show of one the index does not know.
    expect(rows[0]).toMatchObject({ absolutePath: "", playablePath: null });
  });
});

describe("a recording another program made (graph-modules E13 S1)", () => {
  const outside = {
    source: "omi",
    device: "Omi",
    timeUncertain: false,
    revision: 1,
    here: false,
  };
  const ID = "outside.omi.one";
  const made = (name: string, parts: Partial<DriveRecordingVm> = {}) =>
    row(name, {
      title: null,
      recordedAt: "2026-12-21T09:05:00.000+02:00",
      sessionId: ID,
      durationMs: 1_200_000,
      outside,
      ...parts,
    });

  it("stands at the moment its document says, whatever zone that was in (E13-REQ-02)", async () => {
    drives = [
      drive("alpha", [
        made("2024-01-01 0000 omi"),
        row("2026-12-20 0905 not-fetched", { title: "2026-12-20 0905 omi", recordedAt: null }),
      ]),
    ];
    const { saved, doubtful } = await both();
    const { rows } = saved;
    expect(rows[0]).toMatchObject({
      title: null,
      startedTs: Date.UTC(2026, 11, 21, 7, 5),
      durationMs: 1_200_000,
      elsewhere: true,
      outside,
    });
    // Before its document is here its folder's name is a name, and no time.
    expect(rows[1]).toMatchObject({ title: "2026-12-20 0905 omi", startedTs: null });
    // The index can list what a document says before the sound is here, and knows nothing of the other.
    expect(doubtful).toEqual([`files-alpha/${KEPT}/2026/2024-01-01 0000 omi`]);
  });

  it("is one row where each side took another of its two folders (INV-2)", async () => {
    index = [hit("alpha", "2026-12-21 0905 omi", { sessionId: ID, outside })];
    drives = [drive("alpha", [made("2026-12-21 0905 omi (2)")])];
    const { saved, doubtful } = await both();
    expect(saved.rows.map(({ sessionId }) => sessionId)).toEqual([ID]);
    expect(saved.total).toBe(1);
    // Or the folder has another name now, and what the index would play is gone: it reads it again.
    expect(doubtful).toEqual([`files-alpha/${KEPT}/2026/2026-12-21 0905 omi (2)`]);
  });

  it("plays what the index has in its own folder, though the other's audio is not here", async () => {
    const own = { ...outside, here: true };
    index = [hit("alpha", "2026-12-21 0905 omi", { sessionId: ID, outside: own })];
    drives = [drive("alpha", [made("2026-12-21 0905 omi (2)")])];
    expect((await read()).rows).toMatchObject([{ elsewhere: false }]);
  });

  it("has the index read again once the audio it did not find has come", async () => {
    const name = "2026-12-21 0905 omi";
    index = [hit("alpha", name, { sessionId: ID, playablePath: null, outside })];
    drives = [drive("alpha", [made(name)])];
    expect((await both()).doubtful).toEqual([]);
    drives = [drive("alpha", [made(name, { here: true })])];
    expect((await both()).doubtful).toEqual([`files-alpha/${KEPT}/2026/${name} came`]);
  });

  it("is none where the drive has no audio for its document (E13-REQ-03)", async () => {
    const name = "2026-12-21 0905 omi";
    index = [hit("alpha", name, { sessionId: ID, playablePath: null, outside })];
    drives = [drive("alpha", [])];
    expect(await read()).toMatchObject({ rows: [], total: 0 });
    // What could not be read whole says nothing of what is missing.
    drives = [drive("alpha", [], { unread: true })];
    expect(await read()).toMatchObject({ rows: [{ sessionId: ID }], total: 1 });
  });

  it("is a row of each drive that holds it, and no two rows share an id (INV-1)", async () => {
    const name = "2026-12-21 0905 omi";
    index = [hit("alpha", name, { sessionId: ID, outside })];
    drives = ["alpha", "beta"].map((domain) => drive(domain, [made(name)]));
    const { rows, total } = await read();
    expect(rows.map(({ domain }) => domain).sort()).toEqual(["alpha", "beta"]);
    expect(new Set(rows.map(({ sessionId }) => sessionId)).size).toBe(2);
    expect(total).toBe(2);
  });

  it("has the index read a folder again whose document is of another revision", async () => {
    const name = "2026-12-21 0905 omi";
    index = [hit("alpha", name, { sessionId: ID, outside: { ...outside, here: true } })];
    drives = [drive("alpha", [made(name, { here: true })])];
    expect((await both()).doubtful).toEqual([]);
    const second = { ...outside, revision: 2 };
    drives = [drive("alpha", [made(name, { here: true, outside: second })])];
    const { saved, doubtful } = await both();
    expect(doubtful).toEqual([`files-alpha/${KEPT}/2026/${name}@2`]);
    expect(saved.rows).toHaveLength(1);
  });
});

describe("a drive that cannot be read (E03-REQ-10)", () => {
  it("is named, and the others are listed", async () => {
    index = [hit("beta", "2026-12-19 0905")];
    drives = [
      drive("alpha", [row("2026-12-20 0905 harbor-walk")]),
      drive("beta", [], { unread: true }),
      drive("gamma", [], { drive: null, profileId: null, unread: true }),
    ];
    const { rows, total, unread } = await read();
    // What this disk has of it is there all the same.
    expect(rows.map(({ domain }) => domain)).toEqual(["alpha", "beta"]);
    expect(total).toBe(2);
    expect(unread).toBe(
      "The recordings of beta and gamma could not be read, so some may be missing here.",
    );
  });

  it("is told apart from another drive of its domain", async () => {
    drives = [drive("beta", []), drive("beta", [], { drive: "second", unread: true })];
    expect((await read()).unread).toMatch(/^The recordings of beta, second could not be read/);
  });

  it("lists this disk's when no drive answers, and says so", async () => {
    index = [hit("alpha", "2026-12-20 0905 harbor-walk")];
    drives = null;
    expect(await read()).toMatchObject({
      rows: [{ profileId: "files-alpha" }],
      total: 1,
      unread: expect.stringContaining("of your drives could not be read"),
    });
  });

  it("is a failure of the whole only where the index cannot be read", async () => {
    device.searchRecordings.mockRejectedValue(new Error("locked"));
    await expect(read()).rejects.toThrow("locked");
  });
});

const SERVER = "https://hq.example";
const PLAN = { folder: "work", calendar: "primary", id: "plan", on: "2026-12-23" };
const WHEN = "Wednesday 23 December, 10:00–10:45";
const planning = {
  at: PLAN,
  title: "Planning",
  when: WHEN,
  node: "event-plan",
  edge: "tie-1",
  by_time: true,
  waiting: false,
};
const TALK = "2026-12-23 1002 planning-talk";
const of = (parts: Partial<RecordingOf> = {}): RecordingOf => ({
  at: { domain: "beta", server: SERVER },
  entry: `folder ${TALK}`,
  folder: `${KEPT}/2026/${TALK}`,
  meeting: planning,
  offered: [],
  ...parts,
});

describe("the meeting a recording is of (E10-REQ-14, E10-REQ-15)", () => {
  const go = (): MeetingGo => ({ tie: vi.fn(async () => null), untie: vi.fn(async () => null) });
  const under = async (meeting: RecordingOf, deeds = go()) => {
    drives = [drive("alpha", [row(TALK)]), drive("beta", [row(TALK)])];
    const { rows } = withMeetings(
      await read(),
      new Map([[`${meeting.at.domain}/${meeting.entry}`, meeting]]),
      deeds,
    );
    // The other drive has a folder of that name too, and it is of no meeting.
    expect(rows.find(({ domain }) => domain === "alpha")?.under).toBeUndefined();
    return rows.find(({ domain }) => domain === "beta")?.under ?? [];
  };

  it("stands under it and leads to the event on the calendar's own stone", async () => {
    openEvent(null);
    const deeds = go();
    const [meeting, ...more] = await under(of(), deeds);
    expect(more).toEqual([]);
    expect(meeting).toMatchObject({
      title: "Planning",
      detail: `Its meeting by time, ${WHEN}`,
      inset: true,
      target: { to: "place", id: "calendar", own: true },
    });
    if (meeting.target?.to !== "place") throw new Error("it leads to the calendar");
    meeting.target.first?.();
    expect(openedEventStore.getState().of).toEqual({
      at: { domain: "beta", server: SERVER },
      event: PLAN,
    });
    expect(meeting.acts?.map(({ label }) => label)).toEqual(["Not this meeting"]);
    await meeting.acts?.[0].run();
    expect(deeds.untie).toHaveBeenCalledWith(of(), "tie-1");
  });

  it("is not taken away from here when a person said so, nor before it is on the server", async () => {
    const [said] = await under(of({ meeting: { ...planning, by_time: false } }));
    expect([said.detail, said.acts]).toEqual([`Its meeting, ${WHEN}`, []]);
    const [waits] = await under(of({ meeting: { ...planning, waiting: true } }));
    expect(waits.detail).toBe(`Its meeting by time, waiting to sync, ${WHEN}`);
    expect(waits.acts?.[0].off).toMatch(/not on the server yet/);
  });

  it("stands under a recording from elsewhere whose other folder the index took", async () => {
    const outside = {
      source: "omi",
      device: "Omi",
      timeUncertain: false,
      revision: 1,
      here: true,
    };
    const sessionId = "outside.omi.talk";
    const counts = row(TALK, { sessionId, outside: { ...outside, revision: 2, here: false } });
    drives = [drive("beta", [counts])];
    index = [hit("beta", "2026-12-23 1001 omi", { sessionId, outside })];
    const { rows } = withMeetings(await read(), new Map([[`beta/${of().entry}`, of()]]), go());
    expect(rows.map(({ under }) => under?.map(({ title }) => title))).toEqual([["Planning"]]);
  });

  it("leads to the node of an event the calendar has no more", async () => {
    const [gone] = await under(of({ meeting: { ...planning, at: null, when: null } }));
    expect(gone).toMatchObject({
      title: "Planning",
      detail: "Its meeting by time",
      target: { to: "node", link: "keeper://d/beta/node/event-plan" },
    });
  });

  it("asks which of several it is, and ties none by itself", async () => {
    const deeds = go();
    const near = { ...planning, node: null, edge: null, by_time: false };
    const standup = { ...near, title: "Standup", at: { ...PLAN, id: "standup" } };
    const meeting = of({ meeting: null, offered: [near, standup] });
    const rows = await under(meeting, deeds);
    expect(rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["Planning", `This meeting? ${WHEN}`],
      ["Standup", `This meeting? ${WHEN}`],
    ]);
    expect(new Set(rows.map(({ id }) => id)).size).toBe(2);
    await rows[1].acts?.[0].run();
    expect(deeds.tie).toHaveBeenCalledWith(meeting, standup);
  });
});

describe("the list and the calendars", () => {
  /** What the drive answers. */
  const says = (...recordings: RecordingOf[]): DriveMeetings[] => [
    { at: { domain: "beta", server: SERVER }, recordings },
  ];
  /** The list as it was said last, and what it says under each recording. */
  const following = () => {
    let saved: Parameters<Parameters<typeof followSaved>[1]>[0] extends (now: infer S) => unknown
      ? S
      : never = null;
    const follow = followSaved(
      () => {},
      (next) => {
        saved = next(saved);
      },
    );
    const under = () =>
      saved === null || saved === "failed"
        ? []
        : saved.rows.flatMap((hit) => hit.under?.map(({ title }) => title) ?? []);
    return { follow, under, rows: () => (saved === null || saved === "failed" ? [] : saved.rows) };
  };
  beforeEach(() => {
    device.recordingDestinationProfiles.mockResolvedValue(PROFILES);
    device.recordingsInDrives.mockImplementation(async () => drives);
    calendar.readMeetings.mockReset().mockResolvedValue(says(of()));
    drives = [drive("beta", [row(TALK)])];
  });

  it("shows the recordings before their meetings, and asks once for the same ones", async () => {
    let answer: (said: DriveMeetings[]) => void = () => {};
    calendar.readMeetings.mockReturnValueOnce(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    const { follow, under, rows } = following();
    await vi.waitFor(() => expect(rows()).toHaveLength(1));
    expect(under()).toEqual([]);
    answer(says(of()));
    await vi.waitFor(() => expect(under()).toEqual(["Planning"]));
    follow.look(true);
    follow.stop();
    expect(calendar.readMeetings).toHaveBeenCalledOnce();
  });

  it("takes away and ties what is pressed, and reads that drive again", async () => {
    const { follow, under, rows } = following();
    await vi.waitFor(() => expect(under()).toEqual(["Planning"]));
    calendar.readMeetings.mockResolvedValue(says());
    calendar.untie.mockImplementationOnce(async () => {
      await calendar.tell("beta");
      return null;
    });
    await rows()[0].under?.[0].acts?.[0].run();
    expect(calendar.untie).toHaveBeenCalledWith({ domain: "beta", server: SERVER }, "tie-1");
    expect(calendar.readMeetings).toHaveBeenLastCalledWith(new Set(["beta"]));
    expect(under()).toEqual([]);
    follow.stop();
  });

  it("shows what was tied elsewhere, whatever was still being read before", async () => {
    let before: (said: DriveMeetings[]) => void = () => {};
    calendar.readMeetings.mockReturnValueOnce(
      new Promise((resolve) => {
        before = resolve;
      }),
    );
    const { follow, under } = following();
    await vi.waitFor(() => expect(calendar.readMeetings).toHaveBeenCalledOnce());
    // The rule by time tied it meanwhile: the older answer does not take that back.
    const told = calendar.tell("beta");
    before(says());
    await told;
    expect(under()).toEqual(["Planning"]);
    follow.stop();
    calendar.readMeetings.mockClear();
    await calendar.tell("beta");
    expect(calendar.readMeetings).not.toHaveBeenCalled();
  });

  it("keeps what was read of a drive that gives no answer now", async () => {
    const { follow, under } = following();
    await vi.waitFor(() => expect(under()).toEqual(["Planning"]));
    calendar.readMeetings.mockResolvedValue([]);
    await calendar.tell("beta");
    expect(under()).toEqual(["Planning"]);
    follow.stop();
  });

  it("lists them all the same when no calendar answers", async () => {
    calendar.readMeetings.mockRejectedValue(new Error("no calendars"));
    const { follow, under, rows } = following();
    await vi.waitFor(() => expect(calendar.readMeetings).toHaveBeenCalled());
    expect([rows().length, under()]).toEqual([1, []]);
    follow.stop();
  });
});
