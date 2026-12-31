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
  deletedStillHereLabel,
  deletedStillHereOf,
  driveState,
  listedDrives,
  longOffline,
  NOT_READ,
  OFFLINE_AFTER_MS,
  type OfflineRun,
  offlineRuns,
  originalOf,
  stateWords,
  syncReading,
} from "./sync-state";

const said = (domain: DomainSyncVm) => stateWords(driveState(domain, domain.drives[0]));
const reading = (...domains: DomainSyncVm[]) =>
  syncReading({ ...NOT_READ, vm: overviewFixture(...domains) });

const COPY = "10-projects/brief.sync-conflict-20261221-101500-mac2.md";
const problem = (
  path: string,
  kind: "failed" | "waitingForNetwork" | "unlistable" | "openUnknown",
) => ({
  path,
  escaped: null,
  problem: kind,
  sentence: `why ${path}`,
});

describe("the state of a drive", () => {
  const conflicted = driveFixture("main", { conflicts: [COPY] });

  it.each<[string, Partial<DomainSyncVm>, string]>([
    ["a connected drive with nothing under way", {}, "Up to date"],
    ["a link being made", { link: "connecting" }, "Connecting"],
    ["a lost link", { link: "offline" }, "Offline"],
    [
      "a lost link with changes and a file waiting",
      { link: "offline", outbox: 3, queue: queueFixture(putFixture("main", "a.pdf")) },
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
      { drives: [driveFixture("main", {}, { arriving: "Still arriving from the server." })] },
      "Receiving",
    ],
    [
      "a refused put",
      { queue: queueFixture(putFixture("main", "plan.pdf", true)) },
      "1 file not sent",
    ],
    ["a file in two versions", { drives: [conflicted] }, "1 conflict"],
    [
      "a folder whose disk is away",
      { drives: [driveFixture("main", { warning: "The disk is not here." })] },
      "Not checked. The disk is not here.",
    ],
    [
      "a folder keeper cannot look into",
      { drives: [driveFixture("main", { problems: [problem("Private", "unlistable")] })] },
      "Not checked. why Private",
    ],
    [
      "a disk keeper could not mark",
      {
        drives: [
          driveFixture("main", {
            warning:
              "/Volumes/Stick: keeper could not mark this disk (it may be read-only). Files missing from this disk are not deleted from the drive until it can be marked, or until you delete them in keeper. Changed files are still sent.",
          }),
        ],
      },
      "Not checked. /Volumes/Stick: keeper could not mark this disk (it may be read-only). Files missing from this disk are not deleted from the drive until it can be marked, or until you delete them in keeper. Changed files are still sent.",
    ],
  ])("says %s", (_, over, words) => {
    expect(said(domainFixture("tgdrive", over))).toBe(words);
  });

  it("tells what matters most first", () => {
    const everything = domainFixture("tgdrive", {
      error: "Not read.",
      link: "offline",
      outbox: 2,
      queue: queueFixture(putFixture("main", "plan.pdf", true), putFixture("main", "a.md")),
      drives: [conflicted],
    });
    const { error: _error, ...read } = everything;
    const at = { ...read, error: null };
    expect(said(everything)).toBe("Not checked. Not read.");
    expect(said(at)).toBe("Offline, 3 changes wait");
    expect(said({ ...at, link: "connected" })).toBe("1 conflict");
    const settled = { ...at, link: "connected" as const, drives: [driveFixture("main")] };
    expect(said(settled)).toBe("1 file not sent");
    expect(said({ ...settled, queue: queueFixture(putFixture("main", "a.md")) })).toBe(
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
    const queue = queueFixture(putFixture("main", "walk.mov"), putFixture("other", "x.md"));
    expect(said(domainFixture("tgdrive", { drives: [drive], queue }))).toBe(
      "Sending 3 files: walk.mov, 41%",
    );
  });

  it("names a refused file once, though its folder's card names it too", () => {
    const drive = driveFixture("main", {
      problems: [problem("docs/plan.pdf", "failed"), problem("docs/two.pdf", "failed")],
    });
    const queue = queueFixture(putFixture("main", "plan.pdf", true));
    expect(said(domainFixture("tgdrive", { drives: [drive], queue }))).toBe("2 files not sent");
  });

  it("does not say up to date when files deleted elsewhere remain on disk (openUnknown)", () => {
    const drive = driveFixture("main", {
      problems: [problem("notes/gone.md", "openUnknown"), problem("notes/other.md", "failed")],
    });
    const domain = domainFixture("tgdrive", { drives: [drive] });
    expect(said(domain)).toBe("2 files not sent");
    expect(reading(domain)).toMatchObject({ tone: "warn", text: "2 files not sent" });
    expect(deletedStillHereOf("tgdrive", drive)).toEqual([
      {
        domain: "tgdrive",
        drive: "main",
        path: "notes/gone.md",
        escaped: null,
        sentence: "why notes/gone.md",
      },
    ]);
    expect(deletedStillHereLabel(1)).toBe("1 file deleted elsewhere is still on this computer");
    expect(deletedStillHereLabel(3)).toBe("3 files deleted elsewhere are still on this computer");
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
    const unmarkable = domainFixture("tgdrive", {
      drives: [
        driveFixture("main", {
          warning: "/Volumes/Stick: keeper could not mark this disk (it may be read-only).",
        }),
      ],
    });
    expect(reading(unmarkable)).toMatchObject({
      tone: "warn",
      icon: "warning",
      text: "Not checked",
    });
    const unlistable = domainFixture("tgdrive", {
      drives: [driveFixture("main", { problems: [problem("Private", "unlistable")] })],
    });
    expect(reading(unlistable)).toMatchObject({
      tone: "warn",
      icon: "warning",
      text: "Not checked",
    });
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
      drives: [driveFixture("main", { conflicts: [COPY] })],
    });
    expect(reading(one, { ...one, domain: "b" })).toMatchObject({
      tone: "warn",
      text: "2 conflicts",
    });
    const sending = (domain: string, ...names: string[]) =>
      domainFixture(domain, {
        queue: queueFixture(...names.map((name) => putFixture("main", name))),
      });
    expect(reading(sending("a", "1", "2"), sending("b", "3"))).toMatchObject({
      tone: "live",
      text: "Sending 3 files",
    });
    expect(reading(domainFixture("tgdrive"))).toMatchObject({ tone: "quiet", text: "Up to date" });
  });
});

describe("a conflict copy's name", () => {
  it.each([
    ["a.sync-conflict-20260101-000000-mac.txt", "a.txt"],
    ["dir/sub/a.sync-conflict-20260101-000000-mac-2.txt", "dir/sub/a.txt"],
    ["dir.d/a.page.sync-conflict-20260101-000000-ana.9f8e7d6c-2.html", "dir.d/a.page.html"],
    [".bashrc.sync-conflict-20260101-000000-mac", ".bashrc"],
    // An ending can be nothing but hexadecimal digits, and shorter than what ends an id.
    ["harbor.sync-conflict-20260101-000000-ana.9f8e7d6c.db", "harbor.db"],
    // What ends the id of a device is no ending of the file, also where the id was too long for a name.
    ["Makefile.sync-conflict-20260101-000000-ana.9f8e7d6c", "Makefile"],
    ["Makefile.sync-conflict-20260101-000000-ana.9f8e7d6c-2", "Makefile"],
    ["Makefile.sync-conflict-20260101-000000-01kxharborofaverylongname.5e6f7a", "Makefile"],
    ["Makefile.sync-conflict-20260101-000000-01kxharborofaverylongname.5e6f7a-12", "Makefile"],
    // One id stands in a name: what follows it is the file's ending, though it looks like another.
    ["backup.sync-conflict-20261221-101500-ana.9f8e7d6c.20261228", "backup.20261228"],
    ["backup.sync-conflict-20261221-101500-ana.9f8e7d6c-2.20261228", "backup.20261228"],
    ["core.sync-conflict-20261221-101500-ana.9f8e7d6c.deadbeef", "core.deadbeef"],
    [
      "core.sync-conflict-20261221-101500-01kxharborofaverylongname.5e6f7a.deadbeef",
      "core.deadbeef",
    ],
    ["harbor.sync-conflict-20261221-101500-ana.9f8e7d6c.workbook", "harbor.workbook"],
    ["plain.txt", null],
    [".sync-conflict-20260101-000000-mac.txt", null],
    ["dir/.sync-conflict-20260101-000000-mac.txt", null],
  ])("leads from %s to its original", (copy, original) => {
    expect(originalOf(copy)).toBe(original);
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
      driveFixture("main", { conflicts: [older, COPY, later] }),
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

describe("unreadable drafts and copies on Sync state", () => {
  const damagedDraft = {
    id: "cut.json",
    domain: "tgdrive",
    kind: "draft" as const,
    drive: "main",
    entryId: "e-1",
    path: "diary.md",
    byteLen: 90,
    size: "90 B",
    sentence: "keeper holds words for this file that it cannot read.",
  };

  const zeroCopy = {
    id: "zeros.copy",
    domain: "old",
    kind: "copy" as const,
    drive: null,
    entryId: null,
    path: null,
    byteLen: 256,
    size: "256 B",
    sentence: "keeper holds a copy set aside in this domain that it cannot read.",
  };

  it("never calls a drive up to date while keeper holds words it cannot read", () => {
    const drive = driveFixture("main");
    drive.card.unreadableDrafts = [damagedDraft];
    const domain = domainFixture("tgdrive", { drives: [drive] });
    expect(said(domain)).toBe("Not checked. keeper holds words it cannot read.");
    expect(reading(domain).tone).toBe("warn");
  });

  it("never calls a drive up to date when unsent live drafts could not be scanned", () => {
    const warning = "keeper could not check its unsent live drafts here.";
    const drive = driveFixture("main");
    drive.card.warning = warning;
    const domain = domainFixture("tgdrive", { drives: [drive] });
    expect(driveState(domain, drive)).toEqual({ kind: "unread", sentence: warning });
    expect(said(domain)).toBe(`Not checked. ${warning}`);
    expect(reading(domain)).toMatchObject({ tone: "warn", icon: "warning", text: "Not checked" });
  });

  it("lists a left domain that still holds an unreadable copy even when it has no drives", () => {
    const left = domainFixture("old", {
      link: "stopped",
      linkSentence: "You left this domain. keeper still holds words from it that it cannot read.",
      drives: [],
      unreadableDrafts: [zeroCopy],
      left: true,
    });
    const read = { ...NOT_READ, vm: overviewFixture(left) };
    const listed = listedDrives(read);
    expect(listed).toHaveLength(1);
    expect(listed[0].domain.domain).toBe("old");
    expect(listed[0].drive).toBeNull();
    expect(listed[0].state).toEqual({
      kind: "unread",
      sentence: "You left this domain. keeper still holds words from it that it cannot read.",
    });
    expect(reading(left).tone).toBe("warn");
  });
});
