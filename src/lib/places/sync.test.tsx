import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesSyncOverview: vi.fn(),
  filesSyncNow: vi.fn(),
  filesRemoveDeletedHere: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesReadonlyRoots: vi.fn(),
  graphNodeOfEntry: vi.fn(),
  // What the drives follow is `sync-connections.test.tsx`'s.
  connectionsSubscribe: vi.fn(async () => "c1"),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { SYNC_CONFLICT_LEAD, SYNC_CONFLICT_LEAD_LEFT } from "@/components/sync/conflict-copies";
import {
  filesReadonlyList,
  filesReadonlyRoots,
  filesRemoveDeletedHere,
  filesSyncNow,
  filesSyncOverview,
  frontendErrorReport,
  graphNodeOfEntry,
} from "@/lib/ipc/client";
import type { DriveSyncVm } from "@/lib/ipc/gen/DriveSyncVm";
import { filesTargetStore } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  putFixture,
  queueFixture,
  SYNC_SERVER,
  versionThere,
} from "@/test/drives-sync-fixture";
import { homeVm } from "@/test/home-vm";
import { followedStore, SAID_MS } from "./followed";
import { publishedStore, showPlaces } from "./published";
import { requestedNodeStore } from "./requested-place";
import { SYNC_EVERY_MS, syncSignal } from "./signals";
import { SyncPlace, syncVm } from "./sync";
import { syncSettings } from "./sync-settings";
import { NOT_READ, type SyncRead } from "./sync-state";
import { versionsWith } from "./two-versions";

/** What every keeper but a Mac's answers a question to its own graph with. */
const NO_GRAPH = {
  code: "unsupported",
  message: "the graph is not part of this build",
  accountId: null,
  retriable: false,
};
const BRIEF = "10-projects/harbor/brief.sync-conflict-20261221-101500-mac2.md";
const BRIEF_KEY = "neuradrive/main/10-projects/harbor/brief.md";
const BRIEF_NODE = "keeper://d/neuradrive/node/n-brief";

const conflicted = (...conflicts: string[]) =>
  overviewFixture(
    domainFixture("tgdrive"),
    domainFixture("neuradrive", { drives: [driveFixture("main", { conflicts })] }),
  );

const place = (): PlaceVm | undefined =>
  publishedStore.getState().places.find(({ id }) => id === "sync");
const row = (title: string) => place()?.face.rows.find((one) => one.title === title);
const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

describe("syncVm", () => {
  const vmOf = (read: Partial<SyncRead>) =>
    syncVm({ ...NOT_READ, ...read }, [], () => null, { versions: versionsWith([]) });

  it("says that it is loading before the first answer, and is not there where no drive is kept in step", () => {
    expect(vmOf({})?.reading).toMatchObject({ text: "Loading", unknown: "yet" });
    expect(vmOf({ vm: overviewFixture() })).toBeNull();
  });

  it("says that nothing was checked when the first read failed", () => {
    const vm = vmOf({ failed: "keeper did not answer." });
    expect(vm?.reading.text).toBe("Not checked");
    expect(vm?.face).toMatchObject({ lead: "keeper did not answer.", rows: [] });
    expect(vm?.face.empty).not.toContain("No drive");
  });

  it("lists a file in two versions under its drive, with its versions under it", () => {
    const original = {
      title: "Harbor project brief",
      link: BRIEF_NODE,
      folderLink: null,
      entry: null,
      there: [
        versionThere("10-projects/harbor/brief.md", { link: BRIEF_NODE, mtimeMs: 7 }),
        versionThere(BRIEF),
      ],
    };
    const vm = vmOf({ vm: conflicted(BRIEF), originals: { [BRIEF_KEY]: original } });
    expect(vm?.reading).toMatchObject({ tone: "warn", text: "1 conflict" });
    expect(vm?.face.rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["tgdrive", "Up to date"],
      ["neuradrive", "1 conflict"],
      ["Harbor project brief", "Kept its name, in 10-projects/harbor"],
      ["The version that was on mac2", "Beside Harbor project brief"],
    ]);
    // Each stands under what it belongs to, and does not look like that.
    expect(vm?.face.rows.map(({ inset }) => inset ?? false)).toEqual([false, false, true, 2]);
    expect(vm?.face.rows[2]).toMatchObject({
      target: { to: "file", link: BRIEF_NODE },
      drive: { domain: "neuradrive", server: SYNC_SERVER },
      atMs: 7,
    });
    expect(vm?.face.rows[3].atMs).toBe(Date.UTC(2026, 11, 21, 10, 15));
    expect(vm?.ties).toEqual([{ link: BRIEF_NODE, verb: "Two versions" }]);
    expect(vm?.face.links[0]).toMatchObject({
      verb: "Two versions",
      title: "Harbor project brief",
    });
  });

  it("tells drives that are all called main apart, and adds that name where a domain has two", () => {
    const sent = "The server took none of it.";
    const upload = { path: "a.md", done: 1, total: 2, percent: 50, sentence: sent };
    const vm = vmOf({
      vm: overviewFixture(
        domainFixture("tgdrive", {
          drives: [driveFixture("main"), driveFixture("archive", {}, { upload })],
        }),
        domainFixture("neuradrive", { link: "offline", linkSentence: "No answer." }),
        domainFixture("makidrive", { drives: [], error: "The store is locked." }),
      ),
    });
    expect(vm?.face.rows.map(({ title }) => title)).toEqual([
      "tgdrive, main",
      "tgdrive, archive",
      "neuradrive",
      // What could not be opened stands for its drives, by the same name.
      "makidrive",
    ]);
    expect(vm?.reading.text).toBe("makidrive not checked");
  });

  it("says over them what happened and what to do, and else whose server it is", () => {
    const lead = (read: SyncRead, of?: string[]) =>
      of === undefined ? vmOf(read)?.face.lead : vmOf(read)?.within?.(of)?.face.lead;
    const twice = { ...NOT_READ, vm: conflicted(BRIEF) };
    expect(lead(twice)).toBe(SYNC_CONFLICT_LEAD);
    expect(SYNC_CONFLICT_LEAD).toMatch(/both versions are kept/);
    // Where the file itself is gone, nothing over its copy speaks of deleting that.
    const gone = { title: "brief.md", link: null, folderLink: null, entry: null };
    const left = (there: string[]) => ({
      ...twice,
      originals: { [BRIEF_KEY]: { ...gone, there: there.map((path) => versionThere(path)) } },
    });
    expect(lead(left([BRIEF]))).toBe(SYNC_CONFLICT_LEAD_LEFT);
    expect(SYNC_CONFLICT_LEAD_LEFT).not.toMatch(/delete/);
    expect(lead(left(["10-projects/harbor/brief.md", BRIEF]))).toBe(SYNC_CONFLICT_LEAD);
    // On the stone of a drive without any, nothing is said of another's.
    expect(lead(twice, ["tgdrive"])).not.toBe(SYNC_CONFLICT_LEAD);
    expect(lead({ ...NOT_READ, vm: conflicted() })).toBe(twice.vm.serverSentence);
    expect(lead({ ...twice, failed: "keeper did not answer." })).toBe("keeper did not answer.");
  });

  it("opens a file that has no node all the same, and draws no edge to it", () => {
    const there = [versionThere("10-projects/harbor/brief.md")];
    const original = { title: "brief.md", link: null, folderLink: null, entry: null, there };
    const vm = vmOf({ vm: conflicted(BRIEF), originals: { [BRIEF_KEY]: original } });
    expect(vm?.face.rows[2].target).toMatchObject({ to: "elsewhere" });
    expect(vm?.ties).toEqual([]);
  });

  it("lists the newest three files in two versions, and where the rest is", () => {
    const copy = (n: number) => `plans/week ${n}.sync-conflict-2026122${n}-101500-ana.9f8e7d6c.md`;
    const go = { open: vi.fn(), back: vi.fn(), leave: vi.fn() };
    const read = { ...NOT_READ, vm: conflicted(...[1, 2, 3, 4, 5].map(copy)) };
    const versions = versionsWith([]);
    const rows = syncVm(read, [], () => null, { go, versions })?.face.rows ?? [];
    expect(rows.filter(({ inset }) => inset === true).map(({ title }) => title)).toEqual([
      "week 5.md",
      "week 4.md",
      "week 3.md",
      "2 more files in two versions",
    ]);
    const { target } = rows[rows.length - 1];
    if (target?.to === "elsewhere") target.run();
    expect(go.open).toHaveBeenCalledExactlyOnceWith(
      { domain: "neuradrive", drive: "main", file: null, conflicts: true },
      "conflicts:neuradrive/main",
    );
    // Before that code is here the drive's own row says how many there are.
    expect(syncVm(read, [], () => null, { go })?.face.rows).toHaveLength(2);
  });

  it("lists a refused file with its reason, and the first twenty of many", () => {
    const queue = queueFixture(
      ...Array.from({ length: 23 }, (_, at) => putFixture("main", `scan-${at}.pdf`, true)),
    );
    const vm = vmOf({ vm: overviewFixture(domainFixture("tgdrive", { queue })) });
    expect(vm?.reading.text).toBe("23 files not sent");
    expect(vm?.face.rows).toHaveLength(22);
    expect(vm?.face.rows[1].detail).toContain("The server refused it (too large)");
    expect(vm?.face.rows[21].title).toBe("3 more files not sent");
  });

  it("offers no sync where none can run", () => {
    const stopped = domainFixture("tgdrive", {
      link: "stopped",
      linkSentence: "No server is set.",
    });
    expect(vmOf({ vm: overviewFixture(stopped) })?.face.acts[0].off).toBe(
      "No drive can be synced now.",
    );
    expect(vmOf({ vm: conflicted() })?.face.acts[0].off).toBeNull();
  });

  it("publishes a folder node tie for files deleted elsewhere still on disk (1 and many)", async () => {
    const sentence =
      "This file was deleted on another device. keeper cannot tell on this system whether another program has it open, so it stays on this disk until you delete it here.";
    const openUnknown = (path: string) => ({
      path,
      escaped: null,
      problem: "openUnknown" as const,
      sentence,
    });
    const removeDeleted = vi.fn(async () => null);
    const rootLink = "keeper://d/tgdrive/node/n-root";
    const one = overviewFixture(
      domainFixture("tgdrive", {
        drives: [driveFixture("main", { problems: [openUnknown("notes/gone.md")] })],
      }),
    );
    const vmOne = syncVm(
      { ...NOT_READ, vm: one, driveFolders: { "tgdrive/main": rootLink } },
      [],
      () => null,
      { versions: versionsWith([]), removeDeleted },
    );
    expect(vmOne?.reading).toMatchObject({ tone: "warn", text: "1 file not sent" });
    expect(vmOne?.ties).toHaveLength(1);
    expect(vmOne?.ties[0]).toMatchObject({
      link: rootLink,
      verb: "Deleted elsewhere",
      says: "1 file deleted elsewhere is still on this computer",
    });
    expect(vmOne?.ties[0].items).toHaveLength(1);
    expect(vmOne?.ties[0].items?.[0]).toMatchObject({
      title: "notes/gone.md",
      detail: sentence,
      actLabel: "Remove it here",
    });
    await vmOne?.ties[0].items?.[0].run();
    expect(removeDeleted).toHaveBeenCalledWith("tgdrive", "main", "notes/gone.md");

    const two = overviewFixture(
      domainFixture("tgdrive", {
        drives: [
          driveFixture("main", {
            problems: [openUnknown("notes/a.md"), openUnknown("notes/b.md")],
          }),
        ],
      }),
    );
    const vmTwo = syncVm(
      { ...NOT_READ, vm: two, driveFolders: { "tgdrive/main": rootLink } },
      [],
      () => null,
      { versions: versionsWith([]), removeDeleted },
    );
    expect(vmTwo?.ties[0]).toMatchObject({
      link: rootLink,
      says: "2 files deleted elsewhere are still on this computer",
    });
    expect(vmTwo?.ties[0].items?.map(({ title }) => title)).toEqual(["notes/a.md", "notes/b.md"]);
  });
});

describe("Sync on one drive's node (E05-REQ-07)", () => {
  const read: SyncRead = {
    ...NOT_READ,
    vm: overviewFixture(
      domainFixture("alpha"),
      domainFixture("beta", { drives: [driveFixture("main", { conflicts: [BRIEF] })] }),
    ),
  };
  const run = vi.fn(() => null);
  const at = [{ domain: "alpha", server: SYNC_SERVER, node: "a-sync" }];

  it("has no row and no word of another drive", () => {
    const vm = syncVm(read, [], run, { at, versions: versionsWith([]) });
    expect(vm?.folders).toEqual(["keeper://d/alpha/node/a-sync"]);
    expect(vm?.reading.text).toBe("1 conflict");
    expect(vm?.face.rows.map(({ drive }) => drive?.domain)).toEqual([
      "alpha",
      "beta",
      "beta",
      "beta",
    ]);
    const alone = vm?.within?.(["alpha"]);
    expect(alone?.reading).toMatchObject({ tone: "quiet", text: "Up to date" });
    expect(alone?.face.rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["alpha", "Up to date"],
    ]);
    expect(JSON.stringify(alone)).not.toContain("beta");
    expect(vm?.within?.(["gamma"])).toBeNull();
  });

  it("syncs that drive alone, and does not tell what another sent", () => {
    const sent = { running: false, said: "Sent 2 waiting files.", of: ["beta"] };
    const vm = syncVm(read, [sent], run, { at });
    expect(vm?.face.note).toBe("Sent 2 waiting files.");
    const alone = vm?.within?.(["alpha"]);
    expect(alone?.face.note).toBeNull();
    void alone?.face.acts[0].run();
    expect(run).toHaveBeenLastCalledWith([{ domain: "alpha" }]);
    expect(vm?.within?.(["beta"])?.face.note).toBe("Sent 2 waiting files.");
    // What was sent for both is one count, and none of alpha's alone.
    const both = syncVm(read, [{ ...sent, of: ["alpha", "beta"] }], run, { at });
    expect(both?.face.note).toBe("Sent 2 waiting files.");
    expect(both?.within?.(["alpha"])?.face.note).toBeNull();
  });

  it("does not tell that another drive is syncing now, and can sync meanwhile", () => {
    const vm = syncVm(read, [{ running: true, said: null, of: ["beta"] }], run, { at });
    expect(vm?.face.acts[0].off).toBe("Syncing now.");
    expect(vm?.within?.(["beta"])?.face.acts[0].off).toBe("Syncing now.");
    expect(vm?.within?.(["alpha"])?.face.acts[0].off).toBeNull();
  });

  it("says that a drive was not checked, never that it is in step (E05-REQ-06)", () => {
    const vm = syncVm({ ...read, failed: "No answer." }, [], run);
    const alone = vm?.within?.(["alpha"]);
    expect(alone?.reading).toMatchObject({ tone: "warn", text: "Not checked" });
    expect(alone?.face.rows[0].detail).toBe("Not checked. No answer.");
  });
});

describe("what this device keeps of each drive (E05-REQ-04)", () => {
  const kept = driveFixture("main");
  const loose = driveFixture(
    "main",
    {},
    {
      hasFolder: false,
      folderLine: "No folder on this device.",
      card: {
        ...driveFixture("main").card,
        pinned: 0,
        mode: { mode: "manual" },
      },
      releaseSentence: "Release: only when you ask",
    },
  );
  const read: SyncRead = {
    ...NOT_READ,
    vm: overviewFixture(
      domainFixture("alpha", { drives: [kept] }),
      domainFixture("beta", { drives: [loose] }),
    ),
  };

  it("is said with whose choice each is", () => {
    const { settings, note } = syncSettings(read);
    expect(settings?.map(({ label, value, layer }) => [label, value, layer])).toEqual([
      ["Folder of alpha", "/home/ana/Drives/main", "this device"],
      ["Kept of alpha", "12 files on this device (3.4 MB) · 2 pinned", "this device"],
      ["Release in alpha", "Automatic", "keeper's own"],
      ["Folder of beta", "No folder on this device.", "keeper's own"],
      ["Kept of beta", "12 files on this device (3.4 MB) · 2 pinned", "keeper's own"],
      ["Release in beta", "Only when you ask", "this device"],
    ]);
    expect(settings?.every(({ control, off }) => control === null && off)).toBe(true);
    expect(note).toBeNull();
  });

  it("does not call a choice keeper's that does not read, and says when it is old", () => {
    const card = { ...kept.card, modeSentence: "This drive's choice could not be read." };
    const vm = overviewFixture(domainFixture("alpha", { drives: [{ ...kept, card }] }));
    const { settings, note } = syncSettings({ ...NOT_READ, vm, failed: "No answer." });
    expect(settings?.[2]).toMatchObject({
      value: "This drive's choice could not be read.",
      layer: "not known",
    });
    expect(note).toBe("This could not be read again: it is as it was read last.");
    expect(syncSettings({ ...NOT_READ, failed: "No answer." })).toMatchObject({
      settings: [],
      note: "The drives on this device could not be read.",
    });
  });

  it("stands on a drive's node with that drive's alone", () => {
    const face = { ...syncSettings(read), acts: [], rows: [], empty: "" };
    const settings = { act: { id: "settings", label: "Settings", run: () => null }, face };
    const vm = syncVm(read, [], () => null, { settings });
    expect(vm?.face.settings).toHaveLength(6);
    const alone = vm?.within?.(["alpha"])?.face;
    expect(alone?.settings?.map(({ label }) => label)).toEqual([
      "Folder of alpha",
      "Kept of alpha",
      "Release in alpha",
    ]);
  });

  it("routes drive rows from a folder's within to Sync's own stone and computes more from undrilled drives", () => {
    const open = vi.fn();
    const go = { open, back: vi.fn(), leave: vi.fn() };
    const vm = syncVm(read, [], () => null, {
      open: { domain: "alpha", drive: "main", file: null },
      go,
    });
    expect(vm?.face.crumb).toBe("alpha");
    const sub = vm?.within?.(["alpha"]);
    expect(sub?.more).toBe(true);
    const drive = sub?.face.rows.find(({ id }) => id === "drive:alpha/main");
    expect(drive?.target).toMatchObject({ to: "place", id: "sync", own: true });
    if (drive?.target?.to === "place") drive.target.first?.();
    expect(open).toHaveBeenCalledWith(
      { domain: "alpha", drive: "main", file: null, conflicts: false },
      "drive:alpha/main",
    );
    expect(vm?.within?.(["alpha", "beta"])?.more).toBe(false);
  });
});

describe("SyncPlace", () => {
  let visibility: DocumentVisibilityState = "visible";

  beforeEach(() => {
    vi.useFakeTimers();
    visibility = "visible";
    vi.spyOn(document, "visibilityState", "get").mockImplementation(() => visibility);
    vi.mocked(filesSyncOverview).mockReset().mockResolvedValue(conflicted());
    vi.mocked(filesSyncNow).mockReset();
    vi.mocked(filesRemoveDeletedHere).mockReset();
    vi.mocked(filesReadonlyList).mockReset();
    vi.mocked(filesReadonlyRoots).mockReset();
    vi.mocked(graphNodeOfEntry).mockReset();
    publishedStore.setState({ places: [] });
    showPlaces(["sync"]);
    primaryViewStore.getState().setView("home");
    // Its code comes once a map has drawn, and there is none here.
    followedStore.setState({ versions: versionsWith([]) });
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  const entry = (path: string, node: { id: string; title: string; lifecycle?: string } | null) => ({
    ...versionThere(path).entry,
    node: node === null ? null : { lifecycle: "active", kind: "Resource", ...node },
  });
  /** The drive's listings, by folder. */
  const listings = (folders: Record<string, ReturnType<typeof entry>[]>) =>
    vi
      .mocked(filesReadonlyList)
      .mockImplementation(
        async (_domain, _drive, folder) => ({ entries: folders[folder] }) as never,
      );

  it("publishes while it is on screen, and takes its place away when it leaves", async () => {
    const { unmount } = render(<SyncPlace />);
    expect(place()?.reading.text).toBe("Loading");
    await later(0);
    expect(place()?.reading.text).toBe("Up to date");
    unmount();
    expect(place()).toBeUndefined();
    await later(60_000);
    expect(filesSyncOverview).toHaveBeenCalledTimes(1);
  });

  it("is not there on a device that hides Sync", async () => {
    homeStore.setState({ home: homeVm({ hiddenViews: ["home", "sync"] }), settled: true });
    render(<SyncPlace />);
    await later(0);
    expect(place()).toBeUndefined();
  });

  it("asks once for all who listen, one question at a time, and never while hidden", async () => {
    const others = [syncSignal.subscribe(() => {}), syncSignal.subscribe(() => {})];
    render(<SyncPlace />);
    await later(0);
    expect(filesSyncOverview).toHaveBeenCalledTimes(1);
    vi.mocked(filesSyncOverview).mockReturnValueOnce(new Promise(() => {}));
    await later(SYNC_EVERY_MS * 3);
    expect(filesSyncOverview).toHaveBeenCalledTimes(2);
    for (const leave of others) leave();
  });

  it("goes on for those who still listen when one leaves", async () => {
    const heard = vi.fn();
    const leave = syncSignal.subscribe(heard);
    const { unmount } = render(<SyncPlace />);
    await later(0);
    unmount();
    vi.mocked(filesSyncOverview).mockResolvedValue(conflicted(BRIEF));
    vi.mocked(filesReadonlyList).mockRejectedValue({ message: "The folder is gone." });
    heard.mockClear();
    await later(SYNC_EVERY_MS);
    expect(heard).toHaveBeenCalled();
    expect(syncSignal.get().vm?.domains[1].drives[0].card.writeBack?.conflicts).toEqual([BRIEF]);
    leave();
    expect(syncSignal.get().vm).toBeNull();
  });

  it("reads nothing while the window is hidden, and at once when it is shown", async () => {
    visibility = "hidden";
    render(<SyncPlace />);
    await later(SYNC_EVERY_MS * 4);
    expect(filesSyncOverview).not.toHaveBeenCalled();
    visibility = "visible";
    document.dispatchEvent(new Event("visibilitychange"));
    await later(0);
    expect(place()?.reading.text).toBe("Up to date");
  });

  it("reads once to know its place, then only while a person sees it or the notices", async () => {
    showPlaces([]);
    render(<SyncPlace />);
    await later(SYNC_EVERY_MS * 3);
    expect(place()?.reading.text).toBe("Up to date");
    expect(filesSyncOverview).toHaveBeenCalledTimes(1);
    act(() => showPlaces(["recordings", "notifications"]));
    await later(0);
    expect(filesSyncOverview).toHaveBeenCalledTimes(2);
    await later(SYNC_EVERY_MS);
    expect(filesSyncOverview).toHaveBeenCalledTimes(3);
    act(() => showPlaces(["recordings"]));
    await later(SYNC_EVERY_MS * 3);
    expect(filesSyncOverview).toHaveBeenCalledTimes(3);
  });

  it("says Not checked after a read that failed or never came back, and keeps the drives", async () => {
    render(<SyncPlace />);
    await later(0);
    vi.mocked(filesSyncOverview).mockRejectedValueOnce({ message: "The store is locked." });
    await later(SYNC_EVERY_MS);
    expect(place()?.reading.text).toBe("Not checked");
    expect(row("tgdrive")?.detail).toBe("Not checked. The store is locked.");
    await later(SYNC_EVERY_MS);
    expect(place()?.reading.text).toBe("Up to date");
    vi.mocked(filesSyncOverview).mockReturnValueOnce(new Promise(() => {}));
    await later(45_000);
    expect(place()?.reading.text).toBe("Not checked");
  });

  it("finds the original of a conflict by the listing's mark", async () => {
    vi.mocked(filesSyncOverview).mockResolvedValue(conflicted(BRIEF));
    listings({
      "10-projects/harbor": [
        entry("10-projects/harbor/brief.md", { id: "n-brief", title: "Harbor project brief" }),
        entry(BRIEF, null),
      ],
    });
    render(<SyncPlace />);
    await later(0);
    expect(row("Harbor project brief")?.target).toMatchObject({ to: "file", link: BRIEF_NODE });
    expect(graphNodeOfEntry).not.toHaveBeenCalled();
    // The same conflicts are looked up once, however often the overview is read.
    await later(SYNC_EVERY_MS * 3);
    expect(filesReadonlyList).toHaveBeenCalledTimes(1);
    // With another copy of the file it is another question.
    vi.mocked(filesSyncOverview).mockResolvedValue(
      conflicted(BRIEF, BRIEF.replace("101500", "111500")),
    );
    await later(SYNC_EVERY_MS);
    expect(filesReadonlyList).toHaveBeenCalledTimes(2);
  });

  it("asks the graph for a file the listing does not mark, then for its folder", async () => {
    vi.mocked(filesSyncOverview).mockResolvedValue(
      conflicted("notes/a.sync-conflict-20261221-101500-nas.md"),
    );
    listings({
      notes: [entry("notes/a.md", null)],
      "": [entry("notes", null)],
    });
    vi.mocked(graphNodeOfEntry).mockImplementation(async (_domain, id) => {
      const node =
        id === "e:notes"
          ? { id: "n-notes", title: "Notes", lifecycle: "active" }
          : // Archived: it is not on the map.
            { id: "n-a", title: "A", lifecycle: "archived" };
      return { node } as never;
    });
    render(<SyncPlace />);
    await later(0);
    // The file itself opens all the same; its folder is where a notice of it leads.
    expect(row("a.md")?.target).toMatchObject({ to: "elsewhere" });
    expect(syncSignal.get().originals["neuradrive/main/notes/a.md"]).toMatchObject({
      link: null,
      folderLink: "keeper://d/neuradrive/node/n-notes",
    });
    expect(place()?.ties).toEqual([]);
    // It is looked for again after a minute, not with every read: a node may have been made.
    vi.mocked(graphNodeOfEntry).mockClear();
    await later(SYNC_EVERY_MS * 5);
    expect(graphNodeOfEntry).not.toHaveBeenCalled();
    const node = { id: "n-a", title: "A", lifecycle: "active" };
    vi.mocked(graphNodeOfEntry).mockResolvedValue({ node } as never);
    await later(60_000);
    expect(row("A")?.target).toMatchObject({
      to: "file",
      link: "keeper://d/neuradrive/node/n-a",
    });
  });

  it.each([
    ["over the map, as the entry it is,", []],
    ["in Files, without a River,", [RIVER_VIEW]],
  ])("opens the file %s where neither it nor its folder has a node", async (_, hiddenViews) => {
    homeStore.setState({ home: homeVm({ hiddenViews }), settled: true });
    primaryViewStore.getState().setView(RIVER_VIEW);
    filesTargetStore.setState({ target: null });
    vi.mocked(filesSyncOverview).mockResolvedValue(
      conflicted("a.sync-conflict-20261221-101500-nas.md"),
    );
    listings({ "": [entry("a.md", null)] });
    vi.mocked(filesReadonlyRoots).mockResolvedValue([]);
    // That there is no graph to ask is no failure.
    vi.mocked(graphNodeOfEntry).mockRejectedValue(NO_GRAPH);
    vi.mocked(frontendErrorReport).mockClear();
    render(<SyncPlace />);
    await later(0);
    expect(frontendErrorReport).not.toHaveBeenCalled();
    const target = row("a.md")?.target;
    if (target?.to !== "elsewhere") throw new Error("expected to leave the map");
    act(() => target.run());
    await later(0);
    if (hiddenViews.length === 0) {
      expect(requestedNodeStore.getState().link).toBe("");
      expect(filesTargetStore.getState().target).toBeNull();
      return;
    }
    expect(primaryViewStore.getState().view).toBe("files");
    expect(filesTargetStore.getState().target).toMatchObject({
      domain: "neuradrive",
      drive: "main",
      folder: "",
      entryId: "e:a.md",
    });
  });

  it("syncs every drive now, says what was sent, and answers a refusal", async () => {
    const drive: DriveSyncVm = driveFixture("main");
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(
        domainFixture("tgdrive", { drives: [drive] }),
        domainFixture("neuradrive"),
        domainFixture("closed", { error: "Not read." }),
      ),
    );
    render(<SyncPlace />);
    await later(0);
    const done = { sent: 2, waiting: 0, refused: 0, dropped: 0, sentence: "" };
    let finish = () => {};
    vi.mocked(filesSyncNow).mockImplementation(async (domain) => {
      if (domain === "neuradrive") throw { message: "The person left this domain." };
      await new Promise<void>((resolve) => {
        finish = resolve;
      });
      return { ...done, domain };
    });
    const running = place()?.face.acts[0].run();
    await later(0);
    expect(place()?.face.acts[0].off).toBe("Syncing now.");
    finish();
    await later(0);
    expect(await running).toBe("neuradrive: The person left this domain.");
    expect(vi.mocked(filesSyncNow).mock.calls.flat()).toEqual(["tgdrive", "neuradrive"]);
    expect(filesSyncOverview).toHaveBeenCalledTimes(2);
    expect(place()?.face).toMatchObject({ note: "Sent 2 waiting files." });
    expect(place()?.face.acts[0].off).toBeNull();
    // It stays long enough to read, though an upload moves with every read of the drives.
    let sent = 10;
    vi.mocked(filesSyncOverview).mockImplementation(async () => {
      sent += 7;
      const upload = { path: "walk.mov", done: sent, total: 100, percent: sent, sentence: "" };
      const drives = [driveFixture("main", {}, { upload })];
      return overviewFixture(domainFixture("tgdrive", { drives }));
    });
    const before = place();
    await later(SYNC_EVERY_MS * 3);
    expect(place()).not.toBe(before);
    expect(row("tgdrive")?.detail).toBe("Sending 1 file: walk.mov, 31%");
    expect(place()?.face.note).toBe("Sent 2 waiting files.");
    await later(SAID_MS - SYNC_EVERY_MS * 3);
    expect(place()?.face.note).toBeNull();
  });

  it("keeps two runs apart: one that ends does not end the other's", async () => {
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(domainFixture("alpha"), domainFixture("beta")),
    );
    render(<SyncPlace />);
    await later(0);
    const finish = new Map<string, () => void>();
    vi.mocked(filesSyncNow).mockImplementation(async (domain) => {
      await new Promise<void>((resolve) => finish.set(domain, resolve));
      return { sent: 1, waiting: 0, refused: 0, dropped: 0, sentence: "", domain };
    });
    const act0 = (domain: string) => place()?.within?.([domain])?.face.acts[0];
    const note = (domain: string) => place()?.within?.([domain])?.face.note;
    void act0("alpha")?.run();
    await later(0);
    expect([act0("alpha")?.off, act0("beta")?.off]).toEqual(["Syncing now.", null]);
    void act0("beta")?.run();
    await later(0);
    finish.get("alpha")?.();
    await later(0);
    expect([act0("alpha")?.off, act0("beta")?.off]).toEqual([null, "Syncing now."]);
    expect([note("alpha"), note("beta")]).toEqual(["Sent 1 waiting file.", null]);
    finish.get("beta")?.();
    await later(0);
    expect(note("beta")).toBe("Sent 1 waiting file.");
    await later(SAID_MS);
    expect([note("alpha"), note("beta")]).toEqual([null, null]);
  });

  it("resolves a drive's folder node for openUnknown files and removes on Remove it here", async () => {
    const sentence =
      "This file was deleted on another device. keeper cannot tell on this system whether another program has it open, so it stays on this disk until you delete it here.";
    const withStuck = overviewFixture(
      domainFixture("tgdrive", {
        drives: [
          driveFixture("main", {
            problems: [{ path: "notes/gone.md", escaped: null, problem: "openUnknown", sentence }],
          }),
        ],
      }),
    );
    const cleaned = overviewFixture(domainFixture("tgdrive"));
    vi.mocked(filesSyncOverview).mockResolvedValueOnce(withStuck).mockResolvedValueOnce(cleaned);
    vi.mocked(filesReadonlyRoots).mockResolvedValue([
      { domain: "tgdrive", drive: "main", rootId: "e-root" } as never,
    ]);
    vi.mocked(graphNodeOfEntry).mockResolvedValue({
      node: { id: "n-root", title: "Tgdrive", lifecycle: "active" },
    } as never);
    vi.mocked(filesRemoveDeletedHere).mockResolvedValue(true);

    render(<SyncPlace />);
    await later(0);

    const tie = place()?.ties.find(
      ({ says }) => says === "1 file deleted elsewhere is still on this computer",
    );
    expect(tie).toMatchObject({
      link: "keeper://d/tgdrive/node/n-root",
      verb: "Deleted elsewhere",
      says: "1 file deleted elsewhere is still on this computer",
    });
    expect(tie?.items?.[0]).toMatchObject({
      title: "notes/gone.md",
      detail: sentence,
      actLabel: "Remove it here",
    });

    const refusal = await act(async () => await tie?.items?.[0].run());
    expect(refusal).toBeNull();
    expect(filesRemoveDeletedHere).toHaveBeenCalledWith("tgdrive", "main", "notes/gone.md");
    await later(0);
    expect(place()?.ties).toEqual([]);
    expect(place()?.reading.text).toBe("Up to date");
  });
});
