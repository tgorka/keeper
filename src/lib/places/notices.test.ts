import { describe, expect, it } from "vitest";
import type { AgentApprovalVm, AgentSessionRowVm, JobVm, WireProposalVm } from "@/lib/ipc/client";
import type { DeviceSourceVm } from "@/lib/ipc/gen/DeviceSourceVm";
import type { ProposedFolderVm } from "@/lib/ipc/gen/ProposedFolderVm";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  putFixture,
  queueFixture,
} from "@/test/drives-sync-fixture";
import { NO_SOURCE } from "./device-source";
import { isFresh, type Notice, type NoticeSignals, noticesOf } from "./notices";
import { NOT_READ, type SyncRead } from "./sync-state";

const NOW = new Date(2026, 11, 22, 12).getTime();
const HOUR = 60 * 60_000;

const NOTHING: NoticeSignals = {
  nowMs: NOW,
  agents: { value: [], failed: null },
  approvals: { value: [], failed: null },
  proposals: { value: { entries: [] }, failed: null },
  texts: { value: { folders: [], elsewhere: 0, unread: [] }, failed: null },
  drafts: { value: [], failed: null },
  sync: { ...NOT_READ, vm: overviewFixture(domainFixture("neuradrive")) },
  jobs: { value: { domains: [] }, failed: null },
  recordings: [],
  source: NO_SOURCE,
  update: { kind: "upToDate" },
  failures: [],
  faults: [],
  diskEncryption: null,
  hidden: [],
};
const of = (over: Partial<NoticeSignals>) => noticesOf({ ...NOTHING, ...over });
const said = (notices: Notice[]) => notices.map(({ title }) => title);

const approval = (id: string, sessionId: string, summary: string, createdAtMs = NOW - HOUR) =>
  ({ id, database: "neuradrive", sessionId, summary, createdAtMs }) as AgentApprovalVm;
const session = (sessionId: string, over: Partial<AgentSessionRowVm> = {}) =>
  ({
    database: "neuradrive",
    sessionId,
    agentName: "Nixi",
    title: "Harbor plan",
    handle: sessionId,
    archived: false,
    lastActivityMs: NOW - HOUR,
    ...over,
  }) as AgentSessionRowVm;
const proposal = (proposalId: string, over: Partial<WireProposalVm> = {}) =>
  ({
    proposalId,
    domain: "neuradrive",
    status: "open",
    madeAtMs: NOW - HOUR,
    ...over,
  }) as WireProposalVm;
const failedJob = (id: string, endedAtMs = NOW - HOUR, over: Partial<JobVm> = {}) =>
  ({
    id,
    kind: "files.import",
    state: "failed",
    endedAtMs,
    updatedAtMs: endedAtMs,
    failure: { code: "x", sentence: "The folder moved." },
    ...over,
  }) as JobVm;
const jobs = (...all: JobVm[]): NoticeSignals["jobs"] => ({
  value: {
    domains: [{ domain: "neuradrive", freshness: "current", asOfMs: NOW, jobs: all, pending: [] }],
  },
  failed: null,
});
const COPY = "10-projects/brief.sync-conflict-20261222-080000-mac2.md";
const conflicted = (...conflicts: string[]): SyncRead => ({
  ...NOT_READ,
  vm: overviewFixture(
    domainFixture("neuradrive", { drives: [driveFixture("main", { conflicts })] }),
  ),
});

describe("what each cause says, and where it leads", () => {
  it("has nothing to say when nothing needs the person", () => {
    expect(of({})).toEqual([]);
  });

  it("an agent asks: one row a conversation, leading to it", () => {
    const [notice, ...others] = of({
      agents: { value: [session("s1", { attention: "needsYou" })], failed: null },
      approvals: {
        value: [approval("a1", "s1", "may I edit the brief?"), approval("a2", "s1", "Run git log")],
        failed: null,
      },
    });
    expect(others).toEqual([]);
    expect(notice).toMatchObject({
      title: "Nixi asks: may I edit the brief?",
      detail: "and 1 more, in Harbor plan",
      tone: "warn",
      lead: { to: "session", database: "neuradrive", sessionId: "s1" },
      covers: ["approval:a1", "approval:a2"],
    });
  });

  it("an agent waits for an answer that is no approval", () => {
    const rows = [
      session("s1", { attention: "needsYou" }),
      session("s2", { attention: "working" }),
      session("s3", { attention: "needsYou", archived: true }),
    ];
    expect(said(of({ agents: { value: rows, failed: null } }))).toEqual(["Nixi needs you"]);
  });

  it("messages a program drafted wait together, lead to where they are read, and none of their words are here", () => {
    const draft = (id: string, atMs: number) =>
      ({ id, atMs, text: "SENTINEL", from: "SENTINEL", room: "matrix:roomid/SENTINEL" }) as never;
    const drafts = { value: [draft("d1", NOW - HOUR), draft("d2", NOW)], failed: null };
    const [notice, ...others] = of({ drafts });
    expect(others).toEqual([]);
    expect(notice).toMatchObject({
      title: "2 messages wait for you to send",
      tone: "warn",
      atMs: NOW,
      // Of several the person picks; one is opened.
      lead: { to: "drafts", id: null },
      covers: ["draft:d1", "draft:d2"],
    });
    expect(of({ drafts: { value: [draft("d1", NOW)], failed: null } })[0].lead).toEqual({
      to: "drafts",
      id: "d1",
    });
    expect(JSON.stringify(notice)).not.toContain("SENTINEL");
    expect(said(of({ drafts: { value: [draft("d1", NOW)], failed: null } }))).toEqual([
      "1 message waits for you to send",
    ]);
    // Where Approvals is not on this device there is nowhere to send one.
    expect(of({ drafts, hidden: ["approval"] })).toEqual([]);
  });

  it("says of each folder how many texts wait, and leads to them", () => {
    const folder = (id: string, over: Partial<ProposedFolderVm> = {}): ProposedFolderVm => ({
      server: "https://hq.example",
      domain: "neuradrive",
      id,
      link: `keeper://d/neuradrive/node/${id}`,
      title: id,
      count: 20,
      newest: "job-9",
      newestAtMs: NOW - HOUR,
      ...over,
    });
    const texts = (...folders: ProposedFolderVm[]): NoticeSignals["texts"] => ({
      value: { folders, elsewhere: 0, unread: [] },
      failed: null,
    });
    const study = folder("study");
    const [notice, other] = of({ texts: texts(study, folder("logs", { count: 1 })) });
    expect(notice).toMatchObject({
      title: "20 texts wait for you in study",
      tone: "warn",
      domain: study.domain,
      lead: {
        to: "texts",
        folder: study.id,
        domain: study.domain,
        server: study.server,
        link: study.link,
        title: study.title,
      },
    });
    expect(other.title).toBe("1 text waits for you in logs");
    // Seen until a newer one is proposed there.
    const seen = { [notice.covers[0]]: NOW };
    expect(isFresh(notice, seen)).toBe(false);
    // Deciding some of a run brings nothing new; another run does.
    expect(isFresh(of({ texts: texts(folder("study", { count: 2 })) })[0], seen)).toBe(false);
    const again = folder("study", { newest: "job-10" });
    expect(isFresh(of({ texts: texts(again) })[0], seen)).toBe(true);
    // Many folders are few rows.
    const many = ["a", "b", "c", "d", "e", "f"].map((id) => folder(id));
    const all = of({ texts: texts(...many) });
    expect(all).toHaveLength(5);
    expect(all[4]).toMatchObject({
      title: "Texts wait for you in 2 more folders",
      lead: { to: "section", section: "local-api" },
    });
  });
  it("proposals wait together, and lead to Changes (or straight to the one open change); a decided one does not wait", () => {
    const entries = [proposal("p1"), proposal("p2"), proposal("p3", { status: "approved" })];
    const [notice] = of({ proposals: { value: { entries }, failed: null } });
    expect(notice).toMatchObject({
      title: "2 changes wait for you",
      // Of several the person picks.
      lead: { to: "changes", id: null },
    });
    const one = of({ proposals: { value: { entries: [proposal("p1")] }, failed: null } });
    expect(said(one)).toEqual(["1 change waits for you"]);
    expect(one[0]).toMatchObject({ icon: "pencil", lead: { to: "changes", id: "p1" } });
  });

  it("a file in two versions leads to it on the map", () => {
    const link = "keeper://d/neuradrive/node/n-brief";
    const originals = {
      "neuradrive/main/10-projects/brief.md": {
        title: "Harbor project brief",
        link,
        folderLink: null,
        entry: null,
      },
    };
    expect(of({ sync: { ...conflicted(COPY), originals } })[0]).toMatchObject({
      title: "Two versions of Harbor project brief",
      covers: [`sync:conflict:neuradrive:${COPY}`],
      lead: { to: "file", link },
      atMs: Date.UTC(2026, 11, 22, 8),
    });
  });

  it("a refused file, a drive offline for long and a failed job lead to where they are settled", () => {
    const queue = queueFixture(putFixture("main", "plan.pdf", true));
    const vm = overviewFixture(domainFixture("neuradrive", { queue }));
    const sync = { ...NOT_READ, vm, offline: { neuradrive: NOW - HOUR } };
    const notices = of({ sync, jobs: jobs(failedJob("j1")) });
    expect(notices.map(({ title, lead }) => [title, lead])).toEqual([
      ["neuradrive is offline", { to: "place", id: "sync" }],
      ["Files import failed", { to: "section", section: "jobs" }],
      ["plan.pdf could not be sent", { to: "place", id: "sync" }],
    ]);
    expect(notices[1].detail).toBe("The folder moved.");
  });

  it("a failed job is told for a day, and no longer once the same job succeeded", () => {
    const day = 24 * HOUR;
    const told = of({
      jobs: jobs(
        failedJob("today", NOW - day + 1),
        failedJob("yesterday", NOW - day),
        failedJob("again", NOW - HOUR, { madeGood: true }),
        failedJob("gave-up", NOW - HOUR, { state: "dead", failure: null }),
      ),
    });
    expect(told.map(({ id }) => id).sort()).toEqual(["job:gave-up", "job:today"]);
  });

  it("names a drive by its domain, in the row that stands for many of its files too", () => {
    const conflicts = Array.from({ length: 8 }, (_, at) => {
      return `n${at}.sync-conflict-20261222-080000-nas.md`;
    });
    const drives = [driveFixture("main", { conflicts })];
    const vm = overviewFixture(domainFixture("neuradrive", { drives }), domainFixture("tgdrive"));
    const more = of({ sync: { ...NOT_READ, vm } }).find(({ id }) => id.includes("conflicts"));
    expect(more?.detail).toBe("In neuradrive");
  });

  it("a server out of reach is one notice, and names how many drives it took", () => {
    const lost = (...names: string[]) =>
      names.map((name) => domainFixture(name, { link: "offline", linkSentence: "No answer." }));
    const since = (...names: string[]) =>
      Object.fromEntries(names.map((name, at) => [name, NOW - HOUR + at * 5_000]));
    const three = {
      ...NOT_READ,
      vm: overviewFixture(...lost("tgdrive", "neuradrive", "makidrive")),
      offline: since("tgdrive", "neuradrive", "makidrive"),
    };
    const all = of({ sync: three });
    expect(all).toHaveLength(1);
    expect(all[0]).toMatchObject({
      title: "All 3 drives are offline",
      detail: "keeper can't reach hq.example.org, and keeps trying",
      atMs: NOW - HOUR,
      domain: null,
      lead: { to: "place", id: "sync" },
    });
    // One is back: the others are named, and are no news to who saw them all.
    const seen = Object.fromEntries(all[0].covers.map((id) => [id, NOW]));
    const [, ...rest] = three.vm.domains;
    const vm = overviewFixture(domainFixture("tgdrive"), ...rest);
    const two = of({ sync: { ...three, vm, offline: since("-", "neuradrive", "makidrive") } });
    expect(said(two)).toEqual(["neuradrive is offline", "makidrive is offline"].reverse());
    expect(two.filter((notice) => isFresh(notice, seen))).toEqual([]);
    const both = { ...three, vm: overviewFixture(...rest) };
    expect(said(of({ sync: both }))).toEqual(["Both drives are offline"]);
  });

  it("a recording was saved or failed", () => {
    const moment = { id: "2026-12-22 call", title: "Tuesday call", sentence: null, atMs: NOW };
    const recordings = [
      { ...moment, saved: true },
      {
        id: "x",
        title: "The recording",
        saved: false,
        sentence: "The disk is full.",
        atMs: NOW - HOUR,
      },
    ];
    expect(of({ recordings }).map(({ title, tone, lead }) => [title, tone, lead])).toEqual([
      ["The recording failed", "warn", { to: "place", id: "recordings" }],
      ["Tuesday call was saved", "quiet", { to: "place", id: "recordings" }],
    ]);
  });

  it("an update is one piece of news from found to installed", () => {
    const [found] = of({ update: { kind: "available", version: "0.14.5" } });
    const [installed] = of({
      update: { kind: "installedNeedsRestart", version: "0.14.5", atMs: NOW },
    });
    expect(found.title).toBe("keeper 0.14.5 is ready");
    expect(installed).toMatchObject({ covers: found.covers, detail: "Restart keeper to finish" });
    expect(found.lead).toEqual({ to: "section", section: "about" });
    expect(of({ update: { kind: "downloading", version: "0.14.5" } })).toEqual([]);
  });

  it("what stopped in the background, and a setting that was not applied", () => {
    const notices = of({
      failures: [
        { surface: "push", operation: "pushRegistration", account: null, sentence: "Refused." },
        {
          surface: "voice",
          operation: "voiceSyncedSettings",
          account: null,
          sentence: "Could not apply voice settings.",
        },
        {
          surface: "voice",
          operation: "voiceRearm",
          account: null,
          sentence: "Microphone stopped.",
        },
      ],
      faults: [{ domain: "makidrive", key: "keeper/home.toml", sentence: "Line 3 is not TOML." }],
    });
    expect(notices.map(({ title, lead }) => [title, lead])).toEqual([
      ["Push does not reach this device", { to: "section", section: "notifications" }],
      ["Your voice settings were not applied", { to: "section", section: "voice" }],
      ["keeper does not listen for its phrase", { to: "section", section: "voice" }],
      ["A setting of makidrive was not applied", { to: "place", id: "settings" }],
    ]);
  });

  it("warns when keeper's data directory lies on an unencrypted disk, and stays silent when null (E08-REQ-02)", () => {
    expect(of({ diskEncryption: null })).toEqual([]);
    const raw = {
      id: "disk-encryption:1",
      title: "This disk is not encrypted",
      detail: "Turn on LUKS disk encryption to protect keeper's files at rest.",
    };
    const [notice, ...rest] = of({ diskEncryption: raw });
    expect(rest).toEqual([]);
    expect(notice).toMatchObject({
      id: raw.id,
      covers: [raw.id],
      title: raw.title,
      detail: raw.detail,
      icon: "warning",
      tone: "warn",
      atMs: null,
      domain: null,
      lead: { to: "section", section: "storage" },
      from: "settings",
    });
    expect(of({ diskEncryption: raw, hidden: ["settings"] })[0].lead).toBeNull();
    // Seen once marked, and fresh again only if Rust reports a new unencrypted episode.
    const seen = { [raw.id]: NOW };
    expect(isFresh(notice, seen)).toBe(false);
    const [again] = of({ diskEncryption: { ...raw, id: "disk-encryption:2" } });
    expect(isFresh(again, seen)).toBe(true);
  });

  it("never leads to a place this device hides", () => {
    const queue = queueFixture(putFixture("main", "plan.pdf", true));
    const sync = { ...NOT_READ, vm: overviewFixture(domainFixture("neuradrive", { queue })) };
    const approvals = { value: [approval("a1", "s1", "?")], failed: null };
    const notices = of({ sync, approvals, hidden: ["sync", "agents"] });
    expect(notices.map(({ title, lead }) => [title, lead])).toEqual([
      ["plan.pdf could not be sent", null],
    ]);
  });

  it("makes one row of what is too many", () => {
    const copies = Array.from(
      { length: 40 },
      (_, at) => `f${at}.sync-conflict-20261222-08${String(at).padStart(2, "0")}00-mac2.md`,
    );
    const notices = of({ sync: conflicted(...copies) });
    expect(notices).toHaveLength(5);
    expect(notices.map(({ title }) => title)).toContain("36 more files have two versions");
    // All of them are marked by the five: what comes next is the only news.
    const seen = Object.fromEntries(notices.flatMap(({ covers }) => covers).map((id) => [id, NOW]));
    const one = "new.sync-conflict-20261222-090000-mac2.md";
    const next = of({ sync: conflicted(one, ...copies) });
    expect(said(next.filter((notice) => isFresh(notice, seen)))).toEqual([
      "Two versions of new.md",
    ]);
    const settled = of({ sync: conflicted(...copies.slice(3, 38)) });
    expect(settled.filter((notice) => isFresh(notice, seen))).toEqual([]);
  });
});

describe("the order", () => {
  it("is the newest day first, and what needs the person before the rest within a day", () => {
    // The day before, and yet within the day a failed job is told for.
    const yesterday = NOW - 23 * HOUR;
    const saved = (id: string, atMs: number) => ({
      id,
      title: id,
      saved: true,
      sentence: null,
      atMs,
    });
    const notices = of({
      jobs: jobs(failedJob("today", NOW - 3 * HOUR), failedJob("yesterday", yesterday)),
      recordings: [saved("Just now", NOW), saved("Late yesterday", yesterday + HOUR)],
      update: { kind: "available", version: "0.14.5" },
    });
    expect(notices.map(({ id }) => id)).toEqual([
      "job:today",
      "recording:Just now",
      "update:0.14.5",
      "job:yesterday",
      "recording:Late yesterday",
    ]);
  });
});

describe("new, seen, gone", () => {
  const fresh = (over: Partial<NoticeSignals>, seen: Record<string, number>) =>
    said(of(over).filter((notice) => isFresh(notice, seen)));
  const approvals = (...ids: string[]) => ({
    approvals: { value: ids.map((id) => approval(id, "s1", id)), failed: null },
  });

  it("is new again only when one of its ids is", () => {
    const seen = { "approval:a1": NOW, "approval:a2": NOW };
    expect(fresh(approvals("a1", "a2"), {})).toHaveLength(1);
    expect(fresh(approvals("a1", "a2"), seen)).toEqual([]);
    // One was decided: nothing new. It is gone, and the other comes back as it was: nothing new.
    expect(fresh(approvals("a2"), seen)).toEqual([]);
    expect(of(approvals())).toEqual([]);
    expect(fresh(approvals("a1"), seen)).toEqual([]);
    expect(fresh(approvals("a1", "a3"), seen)).toHaveLength(1);
  });

  it("is new when an agent asks again, and when a drive is lost again", () => {
    const asks = (lastActivityMs: number) => ({
      agents: {
        value: [session("s1", { attention: "needsYou", lastActivityMs })],
        failed: null,
      },
    });
    const seen = Object.fromEntries(of(asks(NOW - HOUR))[0].covers.map((id) => [id, NOW]));
    expect(fresh(asks(NOW - HOUR), seen)).toEqual([]);
    expect(fresh(asks(NOW), seen)).toEqual(["Nixi needs you"]);
    const lost = (since: number) => ({
      sync: { ...NOTHING.sync, offline: { neuradrive: since } },
    });
    const known = Object.fromEntries(of(lost(1))[0].covers.map((id) => [id, NOW]));
    expect(fresh(lost(1), known)).toEqual([]);
    expect(fresh(lost(2), known)).toEqual(["neuradrive is offline"]);
  });
});

describe("a recording device a program serves", () => {
  const source = (...warnings: DeviceSourceVm["warnings"]): NoticeSignals["source"] => ({
    answer: { device: { name: "Omi", warnings } as DeviceSourceVm, problem: null },
    nowMs: NOW,
  });
  const missing = (atMs: number, sentence = "About 40 minutes did not arrive. They are lost.") => ({
    kind: "missing" as const,
    atMs,
    sentence,
  });

  it("tells what it lost, and tells it anew when a run adds to it", () => {
    const [notice, ...rest] = of({ source: source(missing(NOW - HOUR)) });
    expect(rest).toEqual([]);
    expect(notice).toMatchObject({
      title: "Omi: about 40 minutes did not arrive",
      detail: "They are lost.",
      tone: "warn",
      atMs: NOW - HOUR,
      lead: { to: "place", id: "devices" },
    });
    const seen = Object.fromEntries(notice.covers.map((id) => [id, NOW]));
    expect(isFresh(notice, seen)).toBe(false);
    const [later] = of({ source: source(missing(NOW)) });
    expect(isFresh(later, seen)).toBe(true);
  });

  it("does not say its name twice, and is quiet where there is nothing", () => {
    const connected = {
      kind: "connected" as const,
      atMs: NOW,
      sentence: "Omi is still connected. Turn Bluetooth off and on.",
    };
    expect(said(of({ source: source(connected) }))).toEqual(["Omi is still connected"]);
    expect(of({ source: source() })).toEqual([]);
  });
});
