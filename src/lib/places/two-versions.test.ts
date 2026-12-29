/** The rows of a file in two versions: whose each is, what opens it, and when a copy may go (`two-versions.ts`). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesReadonlyList: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
const land = vi.hoisted(() => vi.fn(() => true));
vi.mock("./requested-place", async (original) => ({
  ...(await original<typeof import("./requested-place")>()),
  landOnRiverNodeNow: land,
}));

import type { FileToDelete } from "@/components/graph-journey/drive-actions";
import type { PlaceRow } from "@/components/graph-journey/places/contract";
import { filesReadonlyList } from "@/lib/ipc/client";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { platformStore } from "@/lib/stores/platform";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  SYNC_SERVER,
  versionThere,
} from "@/test/drives-sync-fixture";
import { followedStore, SAID_MS } from "./followed";
import { owedStore } from "./owed-deletes";
import { listedDrives, NOT_READ, type SyncRead, type VersionThere } from "./sync-state";
import {
  ANOTHER_VERSION,
  CHANGED,
  DELETED_ALREADY,
  LAST_LEFT,
  NO_SERVER,
  NOT_ANSWERED,
  NOT_LOOKED,
  UNSENT,
  versionFrom,
  versionsWith,
  WENT,
} from "./two-versions";
import { NEWEST_NOT_READ, NOT_HERE_NOT_READ, pairOf, UNSENT_NOT_READ } from "./version-pair";

const device = (clientId: string, name: string, thisDevice = false): HqDeviceVm => ({
  clientId,
  name,
  thisDevice,
  addedAtMs: null,
  revoked: false,
  sharing: "off" as HqDeviceVm["sharing"],
  figures: null,
});
const DEVICES = [
  device("ana.0a1b2c3d", "harbor laptop", true),
  device("ana.9f8e7d6c", "Ana's Mac"),
  // An id longer than what a name takes of it.
  device("01kxharborofaverylongname.5e6f7a8b", "the shed"),
];
const PLAN = "plans/week 1.md";
const copyOf = (from: string, stamp = "20261221-101500") =>
  `plans/week 1.sync-conflict-${stamp}-${from}.md`;
const HERE = copyOf("ana.0a1b2c3d");
const THERE = copyOf("ana.9f8e7d6c", "20261222-080000");

const there = (path: string, link: string | null = null) => versionThere(path, { link });
const readOf = (conflicts: string[], versions?: VersionThere[], writable = true): SyncRead => ({
  ...NOT_READ,
  vm: overviewFixture(
    domainFixture("alpha", {
      writable,
      writesSentence: writable ? "Writable." : "Read-only copy.",
      drives: [driveFixture("main", { conflicts })],
    }),
  ),
  originals: {
    [`alpha/main/${PLAN}`]: {
      title: "Week 1",
      link: null,
      folderLink: null,
      entry: null,
      there: versions,
    },
  },
});
const rowsOf = (read: SyncRead, most = 9): PlaceRow[] =>
  versionsWith(DEVICES).rows(read, listedDrives(read)[0], most);
const act = (row: PlaceRow, id: string) => row.acts?.find((one) => one.id === id);
/** What the folder has now. */
const lies = (...now: (string | Partial<ReadOnlyEntryVm>)[]) =>
  vi.mocked(filesReadonlyList).mockResolvedValue({
    entries: now.map((one) =>
      typeof one === "string" ? there(one).entry : { ...there(one.path ?? "").entry, ...one },
    ),
  } as never);
const refused = () => followedStore.getState().refused?.text ?? null;

const phone = platformStore.getState().disclosure;
beforeEach(() => void land.mockClear());
afterEach(() => {
  platformStore.setState({ disclosure: phone });
  owedStore.setState({}, true);
});

describe("whose a copy is", () => {
  it.each([
    ["ana.0a1b2c3d", "The version from this device"],
    ["ana.9f8e7d6c", "The version from Ana's Mac"],
    // The second copy of one second has its number behind.
    ["ana.9f8e7d6c-2", "The version from Ana's Mac"],
    ["01kxharborofaverylongname.5e6f7a", "The version from the shed"],
    // Somebody else's, or one the directory has forgotten.
    ["bea.77aa88bb", ANOTHER_VERSION],
    // The editor of notes writes a device's name, over what lay there: that may be anybody's words.
    ["harbor-laptop", "The version that was on this device"],
    ["Ana-s-Mac", "The version that was on Ana's Mac"],
    ["shed-pc", "The version that was on shed-pc"],
    ["Ana-s-Mac-2", "The version that was on Ana-s-Mac-2"],
  ])("%s is said as %s", (label, said) => {
    expect(versionFrom(copyOf(label), PLAN, DEVICES)).toBe(said);
  });

  it("is said of a file without an ending, and of a page", () => {
    const from = (copy: string, kept: string) => versionFrom(copy, kept, DEVICES);
    const mark = "sync-conflict-20261221-101500-ana.9f8e7d6c";
    expect(from(`Makefile.${mark}`, "Makefile")).toBe("The version from Ana's Mac");
    expect(from(`Ridge.page.${mark}.html`, "Ridge.page.html")).toBe("The version from Ana's Mac");
  });

  it("is nobody's while the devices are not known, or two have one name", () => {
    expect(versionFrom(HERE, PLAN, [])).toBe(ANOTHER_VERSION);
    const twins = [device("ana.1", "mac"), device("ana.2", "mac")];
    expect(versionFrom(copyOf("mac"), PLAN, twins)).toBe("The version that was on mac");
  });
});

describe("a file in two versions", () => {
  it("stands with its versions under it, the newest first, each opened over the stone", async () => {
    const link = "keeper://d/alpha/node/n-1";
    const rows = rowsOf(readOf([HERE, THERE], [there(PLAN), there(HERE), there(THERE, link)]));
    expect(rows.map(({ title, detail, inset }) => [title, detail, inset])).toEqual([
      ["Week 1", "Kept its name, in plans", true],
      ["The version from Ana's Mac", "Beside Week 1", 2],
      ["The version from this device", "Beside Week 1", 2],
    ]);
    expect(rows.map(({ atMs }) => atMs)).toEqual([
      5,
      Date.UTC(2026, 11, 22, 8),
      Date.UTC(2026, 11, 21, 10, 15),
    ]);
    expect(rows[1].target).toMatchObject({ to: "file", link });
    // Without a node it opens as the entry it is, and the map goes nowhere for it.
    lies(PLAN, HERE, THERE);
    const { target } = rows[2];
    if (target?.to !== "elsewhere") throw new Error("it opens nothing");
    target.run("the row");
    await vi.waitFor(() => expect(land).toHaveBeenCalledOnce());
    expect(land).toHaveBeenCalledWith(
      "",
      expect.objectContaining({
        open: true,
        bare: { domain: "alpha", entryId: `e:${HERE}`, path: HERE, row: "the row" },
      }),
    );
  });

  it("tells two copies of one device apart by the hour", () => {
    const later = copyOf("ana.0a1b2c3d", "20261221-150000");
    const rows = rowsOf(readOf([HERE, later], [there(PLAN), there(HERE), there(later)]));
    expect(rows[1].title).toBe(rows[2].title);
    expect(rows[1].detail).toMatch(/^Set aside at .+, beside Week 1$/);
    expect(rows[1].detail).not.toBe(rows[2].detail);
  });

  it("says no more than is known before anybody looked", () => {
    const rows = rowsOf(readOf([HERE]));
    expect(rows[0].detail).toBe("Two versions, in plans");
    // To Files, as long as nobody knows where it lies.
    expect(rows.map(({ target, acts }) => [target?.to, acts ?? []])).toEqual([
      ["elsewhere", []],
      [undefined, []],
    ]);
  });

  it("lists as many files as it is asked for", () => {
    const conflicts = [1, 2, 3, 4].map(
      (n) => `plans/week ${n}.sync-conflict-2026122${n}-101500-ana.9f8e7d6c.md`,
    );
    const rows = rowsOf(readOf(conflicts), 3);
    expect(rows.map(({ id }) => id).filter((id) => !id.includes("sync-conflict"))).toEqual(
      [4, 3, 2].map((n) => `conflict:alpha/main/plans/week ${n}.md`),
    );
    expect(rows).toHaveLength(6);
  });
});

describe("a version that is no more what its row says", () => {
  const link = "keeper://d/alpha/node/n-2";
  const press = async (rows: PlaceRow[], at: number) => {
    const { target } = rows[at];
    if (target?.to === "file") return await target.sure?.();
    if (target?.to === "elsewhere") target.run();
    await new Promise((done) => setTimeout(done));
    return land.mock.calls.length > 0;
  };
  it.each([
    ["with a node", link],
    ["without one", null],
  ])("is not opened, %s, and that is said for a while", async (_, its) => {
    const rows = rowsOf(readOf([HERE], [there(PLAN), there(HERE, its)]));
    lies(PLAN, HERE);
    expect(await press(rows, 1)).toBe(true);
    expect(refused()).toBeNull();
    land.mockClear();
    lies(PLAN, { path: HERE, revision: "4" });
    expect(await press(rows, 1)).toBe(false);
    expect(refused()).toBe(CHANGED);
    lies(PLAN);
    expect(await press(rows, 1)).toBe(false);
    expect(refused()).toBe(WENT);
    vi.mocked(filesReadonlyList).mockRejectedValue(new Error("offline"));
    expect(await press(rows, 1)).toBe(false);
    expect(refused()).toBe(NOT_LOOKED);
    // The next press begins without it, and it goes by itself.
    lies(PLAN, HERE);
    await press(rows, 0);
    expect(refused()).toBeNull();
    vi.useFakeTimers();
    lies();
    const pressed = press(rows, 1);
    await vi.advanceTimersByTimeAsync(1);
    await pressed;
    expect(refused()).toBe(WENT);
    await vi.advanceTimersByTimeAsync(SAID_MS);
    expect(refused()).toBeNull();
    vi.useRealTimers();
  });
});

describe("what can be done with a copy", () => {
  const read = readOf([HERE], [there(PLAN), there(HERE)]);
  const fileOf = (of: SyncRead, row = 1): FileToDelete => {
    const target = act(rowsOf(of)[row], "delete")?.target;
    if (target?.to !== "delete" || target.request.file === undefined) throw new Error("no file");
    return target.request.file;
  };

  it("compares it with the file, but no pages", () => {
    const target = act(rowsOf(read)[1], "compare")?.target;
    if (target?.to !== "open") throw new Error("it compares nothing");
    expect(target.what).toMatchObject({ module: "sync", title: "Week 1" });
    expect(pairOf(target.what.id)).toEqual({
      domain: "alpha",
      drive: "main",
      kept: { path: PLAN, id: `e:${PLAN}` },
      copy: { path: HERE, id: `e:${HERE}` },
      from: "The version from this device",
    });
    const page = "plans/Ridge.page.html";
    const copy = "plans/Ridge.page.sync-conflict-20261221-101500-ana.9f8e7d6c.html";
    const pages = readOf([copy]);
    pages.originals = {
      [`alpha/main/${page}`]: {
        title: "Ridge",
        link: null,
        folderLink: null,
        entry: null,
        there: [there(page), there(copy)],
      },
    };
    expect(rowsOf(pages)[1].acts?.map(({ id }) => id)).toEqual(["delete"]);
  });

  it("asks the map's own question, of the drive's file and its node where it has one", () => {
    const target = act(rowsOf(read)[1], "delete")?.target;
    if (target?.to !== "delete") throw new Error("it asks nothing");
    const { kind, places, file } = target.request;
    expect(kind).toBe("delete");
    expect(places?.[0].drive).toEqual({ server: SYNC_SERVER, domain: "alpha" });
    expect(file).toMatchObject({
      entryId: `e:${HERE}`,
      drive: "main",
      path: HERE,
      revision: "3",
      bare: true,
    });
    const noded = readOf([HERE], [there(PLAN), there(HERE, "keeper://d/alpha/node/n-2")]);
    const its = act(rowsOf(noded)[1], "delete")?.target;
    expect(its).toMatchObject({ request: { places: [{ id: "n-2" }], file: { bare: false } } });
  });

  it("lets no last version go: by what was read, and by what is there as it is asked", async () => {
    const alone = rowsOf(readOf([HERE], [there(HERE)]));
    expect(alone[0]).toMatchObject({ detail: "Not here any more, in plans", target: undefined });
    expect(alone[1].acts).toEqual([]);
    expect(alone[1].target).toBeDefined();

    lies(PLAN, HERE);
    expect(await fileOf(read).check()).toEqual({ stays: "“week 1.md” stays." });
    // Something else has the name of the one that went.
    lies({ path: PLAN, id: "another entry of that name" }, HERE);
    expect(await fileOf(read).check()).toEqual({ refusal: LAST_LEFT });
    // The other was deleted meanwhile, wherever that was.
    lies(HERE, "plans/week 2.md");
    expect(await fileOf(read).check()).toEqual({ refusal: LAST_LEFT });
    vi.mocked(filesReadonlyList).mockRejectedValue(new Error("offline"));
    await expect(fileOf(read).check()).rejects.toThrow(NOT_LOOKED);
  });

  it("counts none that stays whose delete was sent, answered or not, and offers nothing of it", async () => {
    // The file itself is gone, and two copies are left.
    const two = readOf([HERE, THERE], [there(HERE), there(THERE)]);
    lies(HERE, THERE);
    const [here, other] = [fileOf(two, 2), fileOf(two, 1)];
    expect(await other.check()).toEqual({ stays: "“The version from this device” stays." });
    for (const is of ["asked", "deleted"] as const) {
      here.sent(is);
      // The listing has both still, also as the question of the other one stands.
      expect(await other.check()).toEqual({ refusal: LAST_LEFT });
      expect(await here.check()).toEqual({
        refusal: is === "asked" ? NOT_ANSWERED : DELETED_ALREADY,
      });
      const rows = rowsOf(two);
      expect(rows[2]).toMatchObject({ title: "The version from this device", icon: "clock" });
      expect(rows[2].detail).toMatch(is === "asked" ? /no answer yet/ : /^Deleted/);
      expect([rows[2].target, rows[2].acts]).toEqual([undefined, undefined]);
      expect(act(rows[1], "delete")).toBeUndefined();
      expect(rows[1].target).toBeDefined();
    }
    // It was refused: both are versions again.
    here.sent("refused");
    expect(await other.check()).toEqual({ stays: "“The version from this device” stays." });
    expect(rowsOf(two)[2].acts?.map(({ id }) => id)).toEqual(["delete"]);
    // The delete was of the version it had. Another one was written since, so this one was not deleted by it.
    here.sent("asked");
    const [kept, newer] = [there(THERE), versionThere(HERE, { revision: "4" })];
    const later = rowsOf(readOf([HERE, THERE], [newer, kept]));
    expect(later[2].acts?.map(({ id }) => id)).toEqual(["delete"]);
    here.sent("refused");
  });

  it("is looked for anew where its folder has another name, and is not told to try again", async () => {
    const gone = (...folders: string[]) =>
      vi.mocked(filesReadonlyList).mockImplementation(async (_domain, _drive, folder) => {
        if (folder !== "" && !folders.includes(folder)) throw new Error(`not found: ${folder}`);
        const entries = folders.map((path) => versionThere(path, { kind: "folder" }).entry);
        return { entries: folder === "" ? entries : [] } as never;
      });
    gone("plans of the week");
    expect(await fileOf(read).check()).toEqual({ refusal: WENT });
    // Nobody answers for the drive at all: that is no word of the folder.
    vi.mocked(filesReadonlyList).mockRejectedValue(new Error("not found: plans"));
    await expect(fileOf(read).check()).rejects.toThrow(NOT_LOOKED);
    // The folder is there, and could not be read.
    vi.mocked(filesReadonlyList).mockImplementation(async (_domain, _drive, folder) => {
      if (folder !== "") throw new Error("storage: busy");
      return { entries: [versionThere("plans", { kind: "folder" }).entry] } as never;
    });
    await expect(fileOf(read).check()).rejects.toThrow(NOT_LOOKED);
  });

  it("is off while its server cannot be reached", () => {
    const away = readOf([HERE], [there(PLAN), there(HERE)]);
    const vm = overviewFixture(
      domainFixture("alpha", {
        link: "offline",
        drives: [driveFixture("main", { conflicts: [HERE] })],
      }),
    );
    expect(act(rowsOf({ ...away, vm })[1], "delete")?.off).toBe(NO_SERVER);
  });

  it("says which of the others stay", async () => {
    const versions = [there(PLAN), there(HERE), there(THERE)];
    const three = readOf([HERE, THERE], versions);
    lies(PLAN, HERE, THERE);
    // The newest is the first copy.
    expect(await fileOf(three).check()).toEqual({
      stays: "“week 1.md” and “The version from this device” stay.",
    });
    lies(HERE, THERE);
    expect(await fileOf(three).check()).toEqual({ stays: "“The version from this device” stays." });
  });

  it("asks by the name its row has, with the hour where two have one, and the file's beside it", async () => {
    expect(fileOf(read).question).toBe("Delete “The version from this device” of “week 1.md”?");
    const later = copyOf("ana.0a1b2c3d", "20261221-150000");
    const alike = readOf([HERE, later], [there(PLAN), there(HERE), there(later)]);
    const hours = rowsOf(alike)
      .slice(1)
      .map(({ detail }) => /^Set aside at (.+), beside Week 1$/.exec(detail ?? "")?.[1]);
    expect(new Set(hours).size).toBe(2);
    expect(fileOf(alike).question).toBe(
      `Delete “The version from this device”, set aside at ${hours[0]}, of “week 1.md”?`,
    );
    lies(PLAN, HERE, later);
    expect(await fileOf(alike).check()).toEqual({
      stays: `“week 1.md” and “The version from this device”, set aside at ${hours[1]}, stay.`,
    });
  });

  it("deletes nothing that is another than the row says", async () => {
    // An agent's edit has no time, and may be as long as what was there: only the revision tells.
    lies(PLAN, { path: HERE, revision: "4" });
    expect(await fileOf(read).check()).toEqual({ refusal: CHANGED });
    // What was saved here and waits to be sent is in no revision.
    lies(PLAN, { path: HERE, unsent: true });
    expect(await fileOf(read).check()).toEqual({ refusal: UNSENT });
    lies(PLAN, { path: HERE, id: "another entry of that name" });
    expect(await fileOf(read).check()).toEqual({ refusal: CHANGED });
    lies(PLAN);
    expect(await fileOf(read).check()).toEqual({ refusal: WENT });
  });

  it("compares no version that is not on this device, and a private one as any other", () => {
    const off = (kept: Partial<ReadOnlyEntryVm>, copy: Partial<ReadOnlyEntryVm> = {}) =>
      act(
        rowsOf(readOf([HERE], [versionThere(PLAN, kept), versionThere(HERE, copy)]))[1],
        "compare",
      )?.off;
    expect(off({})).toBeNull();
    expect(off({ tags: ["private"] }, { tags: ["private"] })).toBeNull();
    const away = { ...there(HERE).entry.local, state: { kind: "virtual" as const } };
    expect(off({}, { local: away })).toBe(NOT_HERE_NOT_READ);
    expect(off({ local: away })).toBe(NOT_HERE_NOT_READ);
  });

  it("says on the row that the newest text of a version is not here, or not sent, and compares neither", () => {
    const said = (kept: Partial<ReadOnlyEntryVm>, copy: Partial<ReadOnlyEntryVm>) => {
      const rows = rowsOf(readOf([HERE], [versionThere(PLAN, kept), versionThere(HERE, copy)]));
      return [rows[0].detail, rows[1].detail, act(rows[1], "compare")?.off];
    };
    const [kept, copy] = ["Kept its name, in plans", "Beside Week 1"];
    expect(said({}, {})).toEqual([kept, copy, null]);
    expect(said({}, { behind: "2" })).toEqual([
      kept,
      `${copy}, its newest text not here yet`,
      NEWEST_NOT_READ,
    ]);
    expect(said({ unsent: true }, {})).toEqual([
      `${kept}, not all of it sent yet`,
      copy,
      UNSENT_NOT_READ,
    ]);
  });

  it("is off with its reason where the drive is only read, and is not there on a phone", () => {
    const only = readOf([HERE], [there(PLAN), there(HERE)], false);
    expect(act(rowsOf(only)[1], "delete")?.off).toBe("Read-only copy.");
    expect(act(rowsOf(read)[1], "delete")?.off).toBeNull();
    platformStore.setState({ disclosure: {} as never });
    expect(rowsOf(read)[1].acts?.map(({ id }) => id)).toEqual(["compare"]);
  });
});
