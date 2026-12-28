/** Which entries of a folder are versions of one file, and when they are looked at again (`signals.ts`), over the one signal of the drives. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesSyncOverview: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesReadonlyRoots: vi.fn(async () => []),
  graphNodeOfEntry: vi.fn(async () => null),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { FileToDelete } from "@/components/graph-journey/drive-actions";
import { SYNC_CONFLICT_LEAD_LEFT } from "@/components/sync/conflict-copies";
import { filesReadonlyList, filesSyncOverview } from "@/lib/ipc/client";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  versionThere,
} from "@/test/drives-sync-fixture";
import { showPlaces } from "./published";
import { lookAgain, SYNC_EVERY_MS, syncSignal } from "./signals";
import { listedDrives, type SyncRead } from "./sync-state";
import { CHANGED, LAST_LEFT, versionsWith } from "./two-versions";

const NODE = { title: "Plan", lifecycle: "active", kind: "Resource", titleGenerated: false };
const entry = (path: string, more: Partial<ReadOnlyEntryVm> = {}) => versionThere(path, more).entry;
const lies = (...entries: ReadOnlyEntryVm[]) =>
  vi.mocked(filesReadonlyList).mockResolvedValue({ entries } as never);
const overview = (...conflicts: string[]) =>
  vi
    .mocked(filesSyncOverview)
    .mockResolvedValue(
      overviewFixture(domainFixture("alpha", { drives: [driveFixture("main", { conflicts })] })),
    );
const rowsOf = (read: SyncRead) => versionsWith([]).rows(read, listedDrives(read)[0], 3);
const copyOf = (at: string) => `${at}.sync-conflict-20261221-101500-ana.9f8e7d6c`;

let stop = () => {};
/** What stands under the drive once its folder was read. Each test has a folder of its own: what is found outlives the signal. */
async function read(): Promise<SyncRead> {
  stop = syncSignal.subscribe(() => {});
  await vi.waitFor(() => expect(Object.keys(syncSignal.get().originals)).toHaveLength(1));
  return syncSignal.get();
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  primaryViewStore.setState({ view: RIVER_VIEW });
  showPlaces(["sync"]);
});
afterEach(() => {
  stop();
  showPlaces([]);
  document.body.replaceChildren();
  vi.mocked(filesReadonlyList).mockReset();
  vi.useRealTimers();
});

describe("a version of a file", () => {
  it.each([
    ["a folder that has its name without the ending", "one", { kind: "folder" as const }],
    ["another file that has none", "two", {}],
    // Nobody makes such a folder often, and it is no version either.
    ["a folder that has its very name", "three", { kind: "folder" as const, ends: ".md" }],
  ])("is not %s, so the copy that is left stays", async (_, folder, {
    ends = "",
    ...more
  }: Partial<ReadOnlyEntryVm> & { ends?: string }) => {
    const copy = `${copyOf(`${folder}/week 1`)}.md`;
    overview(copy);
    lies(entry(`${folder}/week 1${ends}`, more), entry(copy));
    const now = await read();
    const [file, only] = rowsOf(now);
    expect(file).toMatchObject({ title: "week 1.md", detail: `Not here any more, in ${folder}` });
    expect(only.acts).toEqual([]);
    expect(versionsWith([]).lead(now, listedDrives(now))).toBe(SYNC_CONFLICT_LEAD_LEFT);
  });

  it("is not another file whose name is the beginning of its own", async () => {
    // The ending is a day, which looks like the end of a device's id.
    const copy = `${copyOf("nine/backup")}.20261228`;
    overview(copy);
    lies(entry("nine/backup"), entry(copy));
    const [file, only] = rowsOf(await read());
    expect(file).toMatchObject({ title: "backup.20261228", detail: "Not here any more, in nine" });
    expect(only.acts).toEqual([]);
  });

  it("is known by its entry: what took the name of the one that went does not count", async () => {
    const copy = `${copyOf("four/week 1")}.md`;
    overview(copy);
    lies(entry("four/week 1.md"), entry(copy));
    const target = rowsOf(await read())[1].acts?.find(({ id }) => id === "delete")?.target;
    const { check } = (target as { request: { file: FileToDelete } }).request.file;
    expect(await check()).toEqual({ stays: "“week 1.md” stays." });
    lies(entry("four/week 1.md", { id: "a folder", kind: "folder" }), entry(copy));
    expect(await check()).toEqual({ refusal: LAST_LEFT });
  });

  it("is found for a file without an ending, by the end of a device's id", async () => {
    overview(copyOf("five/Makefile"));
    lies(entry("five/Makefile"), entry(copyOf("five/Makefile")));
    expect(rowsOf(await read())[0]).toMatchObject({
      title: "Makefile",
      detail: "Kept its name, in five",
    });
  });
});

describe("the look at the versions", () => {
  const looks = () => vi.mocked(filesReadonlyList).mock.calls.length;
  /** So long that whoever is looked at each minute was, and a poll more. */
  const minute = () => vi.advanceTimersByTimeAsync(60_000 + 2 * SYNC_EVERY_MS);
  const stands = (id: string) => {
    const row = document.createElement("li");
    row.dataset.placeRow = id;
    document.body.append(row);
  };

  it("comes each minute while they stand before the person, and else only for a file without a node", async () => {
    const [plan, copy] = ["six/plan.md", `${copyOf("six/plan")}.md`];
    overview(copy);
    lies(entry(plan, { node: { id: "n-plan", ...NODE } as never }), entry(copy));
    expect((await read()).originals[`alpha/main/${plan}`].link).not.toBeNull();
    const before = looks();
    // On the flag, or beside another row of the stone.
    stands("drive:alpha/main");
    await minute();
    expect(looks()).toBe(before);
    stands(`conflict:alpha/main/${plan}`);
    await minute();
    expect(looks()).toBeGreaterThan(before);
  });

  it("goes on for a file without a node wherever the person is, for one may have been made", async () => {
    const copy = `${copyOf("seven/plan")}.md`;
    overview(copy);
    lies(entry("seven/plan.md"), entry(copy));
    await read();
    const before = looks();
    await minute();
    expect(looks()).toBeGreaterThan(before);
  });

  it("comes at once where a version is not what its row says", async () => {
    const [plan, copy] = ["eight/plan.md", `${copyOf("eight/plan")}.md`];
    overview(copy);
    const node = { id: "n-plan", ...NODE } as never;
    lies(entry(plan, { node }), entry(copy));
    const row = rowsOf(await read())[1];
    const file = () => syncSignal.get().originals[`alpha/main/${plan}`].there?.[1].entry;
    lies(entry(plan, { node }), entry(copy, { revision: "4" }));
    const target = row.acts?.find(({ id }) => id === "delete")?.target;
    const { check } = (target as { request: { file: FileToDelete } }).request.file;
    expect(await check()).toEqual({ refusal: CHANGED });
    await vi.waitFor(() => expect(file()?.revision).toBe("4"));
    // Of a file nobody has found yet there is nothing to look at again.
    await expect(lookAgain("alpha/main/nowhere.md")).resolves.toBeUndefined();
  });
});
