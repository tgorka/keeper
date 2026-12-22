import { describe, expect, it } from "vitest";
import type { DomainSyncVm } from "@/lib/ipc/gen/DomainSyncVm";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  putFixture,
  queueFixture,
} from "@/test/drives-sync-fixture";
import {
  conflictsOf,
  copiedAtMs,
  driveState,
  longOffline,
  NOT_READ,
  OFFLINE_AFTER_MS,
  type OfflineRun,
  offlineRuns,
  originalsOf,
  stateWords,
  syncReading,
} from "./sync-state";

const said = (domain: DomainSyncVm) => stateWords(driveState(domain, domain.drives[0]));
const reading = (...domains: DomainSyncVm[]) =>
  syncReading({ ...NOT_READ, vm: overviewFixture(...domains) });

const COPY = "10-projects/brief.sync-conflict-20261221-101500-mac2.md";
const problem = (path: string, kind: "failed" | "waitingForNetwork" | "unlistable") => ({
  path,
  escaped: null,
  problem: kind,
  sentence: `why ${path}`,
});

describe("the state of a drive", () => {
  const conflicted = driveFixture("tgdrive", { conflicts: [COPY] });

  it.each<[string, Partial<DomainSyncVm>, string]>([
    ["a connected drive with nothing under way", {}, "Up to date"],
    ["a link being made", { link: "connecting" }, "Connecting"],
    ["a lost link", { link: "offline" }, "Offline"],
    [
      "a lost link with changes and a file waiting",
      { link: "offline", outbox: 3, queue: queueFixture(putFixture("tgdrive", "a.pdf")) },
      "Offline, 4 changes wait",
    ],
    [
      "a domain that does not sync",
      { link: "stopped", linkSentence: "No server is set." },
      "Not checked. No server is set.",
    ],
    [
      "a domain that could not be opened",
      { error: "Its key is gone." },
      "Not checked. Its key is gone.",
    ],
    ["changes the server has not taken", { outbox: 1 }, "Sending 1 change"],
    [
      "rows still arriving",
      { drives: [driveFixture("tgdrive", {}, { arriving: "Still arriving from the server." })] },
      "Receiving",
    ],
    [
      "a refused put",
      { queue: queueFixture(putFixture("tgdrive", "plan.pdf", true)) },
      "1 file not sent",
    ],
    ["a file in two versions", { drives: [conflicted] }, "1 conflict"],
    [
      "a folder whose disk is away",
      { drives: [driveFixture("tgdrive", { warning: "The disk is not here." })] },
      "Not checked. The disk is not here.",
    ],
    [
      "a folder keeper cannot look into",
      { drives: [driveFixture("tgdrive", { problems: [problem("Private", "unlistable")] })] },
      "Not checked. why Private",
    ],
  ])("says %s", (_, over, words) => {
    expect(said(domainFixture("tgdrive", over))).toBe(words);
  });

  it("tells what matters most first", () => {
    const everything = domainFixture("tgdrive", {
      error: "Not read.",
      link: "offline",
      outbox: 2,
      queue: queueFixture(putFixture("tgdrive", "plan.pdf", true), putFixture("tgdrive", "a.md")),
      drives: [conflicted],
    });
    const { error: _error, ...read } = everything;
    const at = { ...read, error: null };
    expect(said(everything)).toBe("Not checked. Not read.");
    expect(said(at)).toBe("Offline, 3 changes wait");
    expect(said({ ...at, link: "connected" })).toBe("1 conflict");
    const settled = { ...at, link: "connected" as const, drives: [driveFixture("tgdrive")] };
    expect(said(settled)).toBe("1 file not sent");
    expect(said({ ...settled, queue: queueFixture(putFixture("tgdrive", "a.md")) })).toBe(
      "Sending 1 file",
    );
  });

  it("counts each file on its way once, and says how far the upload is", () => {
    const upload = {
      path: "video/walk.mov",
      done: 41,
      total: 100,
      percent: 41,
      sentence: "Uploading.",
    };
    const drive = driveFixture(
      "tgdrive",
      { settling: ["notes/today.md"], problems: [problem("notes/b.md", "waitingForNetwork")] },
      { upload },
    );
    const queue = queueFixture(putFixture("tgdrive", "walk.mov"), putFixture("other", "x.md"));
    expect(said(domainFixture("tgdrive", { drives: [drive], queue }))).toBe(
      "Sending 3 files: walk.mov, 41%",
    );
  });

  it("names a refused file once, though its folder's card names it too", () => {
    const drive = driveFixture("tgdrive", {
      problems: [problem("docs/plan.pdf", "failed"), problem("docs/two.pdf", "failed")],
    });
    const queue = queueFixture(putFixture("tgdrive", "plan.pdf", true));
    expect(said(domainFixture("tgdrive", { drives: [drive], queue }))).toBe("2 files not sent");
  });
});

describe("the reading of every drive", () => {
  const offline = domainFixture("neuradrive", { link: "offline" });

  it("never says up to date of what was not checked", () => {
    const failed = "keeper did not answer.";
    expect(syncReading({ ...NOT_READ, failed })).toMatchObject({
      tone: "warn",
      text: "Not checked",
    });
    const known = { ...NOT_READ, vm: overviewFixture(domainFixture("tgdrive")), failed };
    expect(syncReading(known)).toMatchObject({ tone: "warn", text: "Not checked" });
  });

  it("names the drive that is off while the others are not", () => {
    expect(reading(offline)).toMatchObject({ tone: "warn", text: "Offline" });
    expect(reading(domainFixture("tgdrive"), offline).text).toBe("neuradrive offline");
    expect(reading(domainFixture("tgdrive"), offline, { ...offline, domain: "b" }).text).toBe(
      "2 drives offline",
    );
  });

  it("adds up conflicts and files over the drives", () => {
    const one = domainFixture("tgdrive", {
      drives: [driveFixture("tgdrive", { conflicts: [COPY] })],
    });
    expect(reading(one, { ...one, domain: "b" })).toMatchObject({
      tone: "warn",
      text: "2 conflicts",
    });
    const sending = (domain: string, ...names: string[]) =>
      domainFixture(domain, {
        queue: queueFixture(...names.map((name) => putFixture(domain, name))),
      });
    expect(reading(sending("a", "1", "2"), sending("b", "3"))).toMatchObject({
      tone: "live",
      text: "Sending 3 files",
    });
    expect(reading(domainFixture("tgdrive"))).toMatchObject({ tone: "quiet", text: "Up to date" });
  });
});

describe("a conflict copy's name", () => {
  // What `keeper_paths::conflict::originals_of` answers for the same names.
  it.each([
    ["a.sync-conflict-20260101-000000-mac.txt", ["a.txt", "a"]],
    ["dir/sub/a.sync-conflict-20260101-000000-mac-2.txt", ["dir/sub/a.txt", "dir/sub/a"]],
    ["Makefile.sync-conflict-20260101-000000-mac", ["Makefile"]],
    ["a.sync-conflict-20260101-000000-my.box", ["a.box", "a"]],
    ["plain.txt", []],
    [".sync-conflict-20260101-000000-mac.txt", []],
  ])("leads from %s to its original", (copy, originals) => {
    expect(originalsOf(copy)).toEqual(originals);
  });

  it("says when it was made", () => {
    expect(copiedAtMs(COPY)).toBe(Date.UTC(2026, 11, 21, 10, 15, 0));
    expect(copiedAtMs("plain.txt")).toBeNull();
  });

  it("is one file with the other copies of the same original", () => {
    const later = "10-projects/brief.sync-conflict-20261221-120000-nas.md";
    const older = "a.sync-conflict-20261101-120000-nas.md";
    const conflicts = conflictsOf(
      "tgdrive",
      driveFixture("tgdrive", { conflicts: [older, COPY, later] }),
    );
    expect(conflicts.map(({ path, copies }) => [path, copies.length])).toEqual([
      ["10-projects/brief.md", 2],
      ["a.md", 1],
    ]);
    expect(conflicts[0].atMs).toBe(copiedAtMs(later));
  });
});

describe("offline for long enough", () => {
  const vm = (link: DomainSyncVm["link"]) => overviewFixture(domainFixture("tgdrive", { link }));
  /** Read every 5 s from `fromMs` to `toMs`. */
  function watch(
    runs: Record<string, OfflineRun>,
    link: DomainSyncVm["link"],
    fromMs: number,
    toMs: number,
  ) {
    let next = runs;
    for (let at = fromMs; at <= toMs; at += 5_000) next = offlineRuns(next, vm(link), at);
    return next;
  }

  it("is said after five minutes, and a try to connect does not start them over", () => {
    let runs = watch({}, "offline", 0, 120_000);
    runs = watch(runs, "connecting", 125_000, 125_000);
    runs = watch(runs, "offline", 130_000, OFFLINE_AFTER_MS - 5_000);
    expect(longOffline(runs, vm("offline"), OFFLINE_AFTER_MS - 5_000)).toEqual({});
    runs = watch(runs, "offline", OFFLINE_AFTER_MS, OFFLINE_AFTER_MS);
    expect(longOffline(runs, vm("offline"), OFFLINE_AFTER_MS)).toEqual({ tgdrive: 0 });
  });

  it("ends with the link, and starts over with the next loss", () => {
    const runs = watch(watch({}, "offline", 0, 400_000), "connected", 405_000, 405_000);
    expect(runs).toEqual({});
    expect(longOffline(watch(runs, "offline", 410_000, 420_000), vm("offline"), 420_000)).toEqual(
      {},
    );
  });

  it("gives the link a moment to come back after the computer slept", () => {
    const slept = 8 * 60 * 60_000;
    let runs = watch({}, "offline", 0, 60_000);
    runs = watch(runs, "offline", slept, slept + 5_000);
    expect(longOffline(runs, vm("offline"), slept + 5_000)).toEqual({});
    runs = watch(runs, "offline", slept + 10_000, slept + 30_000);
    expect(longOffline(runs, vm("offline"), slept + 30_000)).toEqual({ tgdrive: 0 });
  });

  it("is said of every drive at once when their server is out of reach", () => {
    const at = (tgdrive: DomainSyncVm["link"], neuradrive: DomainSyncVm["link"]) =>
      overviewFixture(
        domainFixture("tgdrive", { link: tgdrive }),
        domainFixture("neuradrive", { link: neuradrive }),
        domainFixture("archive", { link: "stopped" }),
      );
    // The second link is lost 40 s after the first.
    let runs: Record<string, OfflineRun> = {};
    for (let now = 0; now <= OFFLINE_AFTER_MS; now += 5_000) {
      runs = offlineRuns(runs, at("offline", now < 40_000 ? "connected" : "offline"), now);
    }
    const both = { tgdrive: 0, neuradrive: 40_000 };
    expect(longOffline(runs, at("offline", "offline"), OFFLINE_AFTER_MS)).toEqual(both);
    // Another that is in reach: it is not the server, and the second is not offline for long yet.
    const back = at("offline", "offline");
    back.domains.push(domainFixture("makidrive"));
    expect(longOffline(runs, back, OFFLINE_AFTER_MS)).toEqual({ tgdrive: 0 });
  });
});
