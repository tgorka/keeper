/**
 * The index of the recordings on this disk and the drives' rows as one list (graph-modules E03 S2):
 * E03-REQ-08 to E03-REQ-10 over what Rust answers.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RecordingHitVm, RecordingsInDriveVm } from "@/lib/ipc/client";
import type { DriveRecordingVm } from "@/lib/ipc/gen/DriveRecordingVm";
import { joined, ROWS_READ, readIndex } from "./recordings-saved";

const device = vi.hoisted(() => ({ searchRecordings: vi.fn() }));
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
