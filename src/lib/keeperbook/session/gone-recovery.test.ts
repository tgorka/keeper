/**
 * K1-REQ-24: an open page whose file seems gone looks again when the row is back,
 * without closing and reopening the page, while keeping INV-1 (no stroke lost).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { parsePage } from "../format";
import type { PageSessionState } from "../types";
import { type FakeDrive, TARGET } from "./fake-drive";
import { ownerOf } from "./journal-store";
import { type FollowLink, type Link, OFFLINE_AFTER_MS } from "./link";
import { PAGE_MAX_BYTES } from "./page-files";
import { band, page, pid, stroke, strokeElement, words } from "./page-fixture";
import { TIMES } from "./page-session";
import { Device, pass, type Window, write } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const PATH = `${FOLDER}/One.page.html`;
const first = page([band("b1", stroke("s1"), words("t1", "red")), band("b2")]);
const having = (text: string, ...ids: string[]) =>
  text.replace("</section>", () => `${ids.map((id) => stroke(id)).join("\n")}\n</section>`);

let device: Device;
let drive: FakeDrive;
let window: Window;

const onDrive = () => drive.files.get("p1")?.text ?? "";
const liveText = () => drive.live.get("p1")?.text ?? "";

/** Restores `p1` with `text` at `revision` (updating the server's versions and local replica). */
const restoreRow = (
  text: string,
  revision: number,
  versions?: { revision: number; text: string }[],
) => {
  const history = versions ?? [
    { revision: 1, text: first },
    ...(revision > 1 ? [{ revision, text }] : []),
  ];
  drive.files.set("p1", {
    id: "p1",
    drive: "main",
    path: PATH,
    text,
    revision,
    versions: history,
  });
  drive.replicate("p1");
};

beforeEach(async () => {
  vi.useFakeTimers();
  device = new Device();
  ({ drive } = device);
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  drive.file("p1", PATH, first);
  window = await device.window();
});

afterEach(() => {
  device.kill();
  vi.useRealTimers();
});

describe("an open page whose file seems gone looks again when the row is back (K1-REQ-24)", () => {
  it("recovers when the row returns at the same revision in solo mode", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);
    expect(session.state).toMatchObject({
      live: false,
      writable: true,
      save: "saved",
      notice: null,
    });

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    // Row comes back at the same revision.
    restoreRow(first, 1);
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({
      live: false,
      writable: true,
      save: "saved",
      notice: null,
      message: null,
    });
    expect(device.disk.work).toBe(0);

    // Writing works again after recovery.
    write(session, "after");
    await pass(TIMES.quiet + 100);
    expect(onDrive()).toContain(stroke("after"));
    expect(session.state).toMatchObject({ save: "saved", notice: null });
  });

  it.each([
    "files_live.entry_deleted",
    "files_live.entry_not_found",
  ] as const)("recovers from live %s when the row returns at a newer revision and rejoins live", async (refusedCode) => {
    const session = await window.open();
    await pass(0);
    expect(session.state).toMatchObject({ live: true, writable: true, save: "saved" });

    // Transient disappearance on live + files.
    drive.files.delete("p1");
    drive.follow("p1", { refused_code: refusedCode });
    drive.live.delete("p1");
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });

    // Row returns with a newer revision containing remote strokes.
    const remote = having(first, "theirs");
    restoreRow(remote, 2);
    await pass(TIMES.look + 1_000);

    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
      message: null,
    });
    expect(session.model.text).toContain(stroke("theirs"));
    expect(liveText()).toContain(stroke("theirs"));
    expect(device.disk.work).toBe(0);
  });

  it("keeps unsent strokes and words drawn before gone and merges with remote edits on return (live)", async () => {
    const session = await window.open();
    await pass(0);

    // User writes offline/uncheckpointed stroke + words right before row disappears.
    drive.offline = true;
    drive.follow("p1");
    write(session, "mine");
    session.model.apply({ kind: "text", id: pid("t1"), html: "red ink" });
    await pass(200);

    // Row disappears and live signals entry_deleted.
    drive.offline = false;
    drive.files.delete("p1");
    drive.follow("p1", { refused_code: "files_live.entry_deleted" });
    drive.live.delete("p1");
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });

    // Stroke kept mid-pen right as page became non-writable must also survive.
    session.model.keep?.({ kind: "add", elements: [strokeElement("lifted")] });
    await pass(50);

    // Row returns at rev 2 where another person erased s1, added theirs, and typed blue.
    const remote = page([band("b1", stroke("theirs"), words("t1", "red blue")), band("b2")]);
    restoreRow(remote, 2);

    await pass(TIMES.look + 2_000);
    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
    });
    for (const id of ["mine", "lifted", "theirs"]) {
      expect(session.model.text, id).toContain(stroke(id));
      expect(liveText(), id).toContain(stroke(id));
    }
    expect(session.model.text).not.toContain(pid("s1"));
    expect(liveText()).not.toContain(pid("s1"));
    const box = parsePage(liveText()).elements.get(pid("t1"));
    expect(box?.type === "text" ? box.html : "").toContain("ink");
    expect(box?.type === "text" ? box.html : "").toContain("blue");

    await pass(TIMES.file + TIMES.look);
    for (const id of ["mine", "lifted", "theirs"]) {
      expect(onDrive(), id).toContain(stroke(id));
    }
    expect(device.disk.work).toBe(0);
  });

  it("keeps unsent strokes drawn before gone and saves them over a newer revision on return (solo)", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    write(session, "mine");
    // Disappears before the quiet timer fires.
    drive.files.delete("p1");
    await pass(TIMES.quiet + 200);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });
    expect(device.disk.elements).toContain(pid("mine"));

    // Row comes back with a remote stroke at rev 2.
    restoreRow(having(first, "theirs"), 2);
    await pass(TIMES.look + TIMES.quiet + 500);

    expect(session.state).toMatchObject({
      live: false,
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(onDrive()).toContain(stroke("mine"));
    expect(onDrive()).toContain(stroke("theirs"));
    expect(session.model.text).toBe(onDrive());
    expect(device.disk.work).toBe(0);
  });

  it("recovers a page that was opened while already gone once the row returns", async () => {
    drive.offline = true;
    write(await window.open(), "orphan");
    await pass(100);
    device.kill();

    // Reopen while row is gone -> opens from orphan journal in `gone` state.
    drive.offline = false;
    drive.files.delete("p1");
    window = await device.window();
    const session = await window.open();
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });
    expect(session.model.text).toContain(stroke("orphan"));

    // Row comes back with a remote stroke -> recovers and sends the orphan stroke.
    restoreRow(having(first, "theirs"), 2);
    await pass(TIMES.look + 2_000);
    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(liveText()).toContain(stroke("orphan"));
    expect(liveText()).toContain(stroke("theirs"));
    await pass(TIMES.file + TIMES.look);
    expect(onDrive()).toContain(stroke("orphan"));
    expect(onDrive()).toContain(stroke("theirs"));
    expect(device.disk.work).toBe(0);
  });

  it("stays cleanly in gone with bounded backoff when genuinely deleted", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    const emissions: PageSessionState[] = [];
    session.subscribe((state) => emissions.push(state));
    drive.calls.length = 0;

    // Over 1 hour genuinely deleted: bounded backoff (never tight-polling), zero error flashes.
    await pass(60 * 60_000);
    const probes = drive.count("files.get");
    expect(probes).toBeGreaterThanOrEqual(5);
    expect(probes).toBeLessThanOrEqual(20);
    expect(emissions).toEqual([]);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });
  });

  it("recovers immediately when domain temporarily leaves and rejoins via link/domainsMoved", async () => {
    let tell: (link: Link) => void = () => {};
    const follow: FollowLink = (told) => {
      tell = (link) => told(() => link);
      tell(true);
      return () => {};
    };
    const session = await window.open("p1", { follow });
    await pass(0);

    // Draw stroke, then transient revocation + domain departure.
    drive.offline = true;
    drive.follow("p1");
    write(session, "mine");
    await pass(100);

    drive.files.delete("p1");
    drive.follow("p1", { refused_code: "files_live.entry_deleted" });
    drive.live.delete("p1");
    drive.held = false;
    tell(null);
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    // Even after several backoff steps while domain is unheld, stays cleanly in gone (no error flash).
    const notices: PageSessionState["notice"][] = [];
    session.subscribe((s) => notices.push(s.notice));
    await pass(TIMES.look * 5);
    expect(notices).toEqual([]);
    expect(session.state.notice).toBe("deleted");

    // Domain rejoins with row back -> link transition triggers immediate recovery without waiting for backoff.
    drive.offline = false;
    drive.held = true;
    restoreRow(having(first, "theirs"), 2);
    tell(true);
    await pass(1_000);

    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(liveText()).toContain(stroke("mine"));
    expect(liveText()).toContain(stroke("theirs"));
  });

  it.each([
    [
      "domainsMoved",
      async () => {
        const { domainsMoved } = await import("@/lib/domains-moved");
        domainsMoved();
      },
    ],
    ["online", async () => void globalThis.window.dispatchEvent(new Event("online"))],
    ["focus", async () => void globalThis.window.dispatchEvent(new Event("focus"))],
    [
      "visibilitychange",
      async () => {
        Object.defineProperty(document, "visibilityState", {
          configurable: true,
          value: "visible",
        });
        document.dispatchEvent(new Event("visibilitychange"));
      },
    ],
    ["retry", async (session: { retry(): Promise<void> }) => void (await session.retry())],
  ] as const)("recovers immediately on %s without waiting for backoff", async (_name, trigger) => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    // Advance past several backoff steps so the next timer is minutes away.
    await pass(TIMES.look * 8);
    expect(session.state.notice).toBe("deleted");

    restoreRow(first, 1);
    await trigger(session);
    await pass(100);

    expect(session.state).toMatchObject({ writable: true, save: "saved", notice: null });
  });

  it("coalesces an event arriving during an in-flight stale probe and recovers immediately", async () => {
    drive.knowsLive = false;
    const baseClient = window.client;
    const rawCall = baseClient.call as (op: string, input: unknown) => Promise<unknown>;
    let holdNextNotFound = false;
    let releaseNotFound = () => {};
    const wrappedClient = {
      ...baseClient,
      call: async (op: string, input: unknown) => {
        if (op === "files.get" && holdNextNotFound) {
          holdNextNotFound = false;
          await new Promise<void>((resolve) => {
            releaseNotFound = resolve;
          });
          throw { code: "NOT_FOUND", reason: "not_found", message: "not_found", retryable: false };
        }
        return rawCall(op, input);
      },
    } as unknown as CoreClient;

    const session = await window.open("p1", { client: wrappedClient });
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state.notice).toBe("deleted");

    // Hold the next files.get probe so it rejects with stale NOT_FOUND after domainsMoved fires.
    holdNextNotFound = true;
    await pass(TIMES.look + 10);

    // Row returns and domainsMoved fires while the stale probe is still in flight.
    restoreRow(first, 1);
    const { domainsMoved } = await import("@/lib/domains-moved");
    domainsMoved();
    releaseNotFound();
    await pass(100);

    expect(session.state).toMatchObject({ writable: true, save: "saved", notice: null });
  });

  it("recovers a reader page cleanly without granting write permission", async () => {
    drive.role = "reader";
    const session = await window.open();
    await pass(0);

    drive.files.delete("p1");
    drive.follow("p1", { kind: "closed" });
    drive.live.delete("p1");
    await pass(200);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    // Let one backoff probe fail while still deleted, proving the next backoff step still recovers.
    await pass(TIMES.look);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    restoreRow(having(first, "theirs"), 2);
    await pass(TIMES.look * 2 + 1_000);
    expect(session.state).toMatchObject({
      live: true,
      writable: false,
      save: "read_only",
      notice: null,
      message: null,
    });
    expect(session.model.text).toContain(stroke("theirs"));
    expect(device.disk.work).toBe(0);
  });

  it("never looks again or resurrects after explicit discard()", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    await session.discard();
    expect(session.state.notice).toBe("deleted");

    drive.calls.length = 0;
    restoreRow(first, 1);
    const { domainsMoved } = await import("@/lib/domains-moved");
    domainsMoved();
    globalThis.window.dispatchEvent(new Event("online"));
    globalThis.window.dispatchEvent(new Event("focus"));
    await session.retry();
    await pass(TIMES.look * 4);

    expect(drive.calls).toEqual([]);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });
  });

  it("cleans up timers and listeners on close() during an in-flight look-again check", async () => {
    drive.knowsLive = false;
    const unfollowed = vi.fn();
    const session = await window.open("p1", {
      follow: (told) => {
        told(() => true);
        return unfollowed;
      },
    });
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state.notice).toBe("deleted");

    // Restore row, then hold files.get mid-probe and close the session.
    restoreRow(having(first, "theirs"), 2);
    const getsBeforeProbe = drive.count("files.get");
    const release = drive.hold("files.get");
    await pass(TIMES.look + 10);
    expect(drive.count("files.get")).toBe(getsBeforeProbe + 1);

    const afterCloseStates: PageSessionState[] = [];
    session.subscribe((s) => afterCloseStates.push(s));

    const liveJoinsBeforeClose = drive.count("files.live_join");
    const closing = session.close();
    await pass(1_000);
    await closing;
    expect(unfollowed).toHaveBeenCalledTimes(1);

    const { domainsMoved } = await import("@/lib/domains-moved");
    const callsAfterClose = drive.calls.length;
    // Releasing the in-flight probe after close must cause zero state updates or follow-up calls.
    release();
    domainsMoved();
    globalThis.window.dispatchEvent(new Event("online"));
    globalThis.window.dispatchEvent(new Event("focus"));
    await pass(TIMES.look * 5);

    expect(afterCloseStates).toEqual([]);
    expect(drive.calls.length).toBe(callsAfterClose);
    expect(drive.count("files.put")).toBe(0);
    expect(drive.count("files.live_join")).toBe(liveJoinsBeforeClose);
  });

  it("ignores an in-flight look-again probe that settles mid-close before end()", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state.notice).toBe("deleted");

    // Restore row and hold files.get mid-probe.
    restoreRow(having(first, "theirs"), 2);
    const release = drive.hold("files.get");
    await pass(TIMES.look + 10);

    // Slow disk so page.close() is actively awaiting journal.settled() when files.get resolves.
    device.disk.slowMs = 100;
    const statesDuringClose: PageSessionState[] = [];
    session.subscribe((s) => statesDuringClose.push(s));

    const closing = session.close();
    await pass(320); // past LINGER_MS (300ms), inside page.close() with closing = true
    release();
    await pass(500);
    await closing;

    expect(statesDuringClose).toEqual([]);
    expect(drive.count("files.put")).toBe(0);
  });

  it("never resurrects or recreates a journal if discard() runs while join() is in flight", async () => {
    const release = drive.hold("files.live_join");
    const session = await window.open();
    await pass(50);
    expect(drive.count("files.live_join")).toBe(1);

    const leavesBefore = drive.count("files.live_leave");
    await session.discard();
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });

    release();
    await pass(1_000);

    expect(drive.count("files.live_leave")).toBeGreaterThan(leavesBefore);
    expect(drive.watched("p1")).toBe(false);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });
    expect(device.disk.work).toBe(0);
    expect(device.disk.kept).toEqual([]);
  });

  it("never resurrects or recreates a journal if discard() runs while save() is in flight", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    write(session, "mine");
    const release = drive.hold("files.put");
    await pass(TIMES.quiet + 100);
    expect(drive.count("files.put")).toBe(1);

    const discarding = session.discard();
    await pass(10);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    release();
    await discarding;
    await pass(TIMES.look * 2);

    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });
    expect(device.disk.work).toBe(0);
    expect(device.disk.kept).toEqual([]);
  });

  it("never resurrects or adopts orphans if discard() runs while adoptLate() is in flight", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(0);

    // Seed an orphan journal on disk from a dead window, then hold files.versions inside unlanded().
    const owner = ownerOf("me", TARGET.server, TARGET.domain, "p1");
    const orphanId = `${owner}\ndead-writer`;
    const orphanAct = {
      elements: [
        { id: pid("late"), before: null, after: { band: pid("b1"), line: stroke("late") } },
      ],
    };
    await device.disk.write({
      heads: [
        {
          id: orphanId,
          owner,
          principal: "me",
          server: TARGET.server,
          domain: TARGET.domain,
          entryId: "p1",
          writer: "dead-writer",
          title: "One",
          place: { drive: "main", path: PATH },
          unborn: false,
          gone: false,
          mark: pid("b1"),
          handed: [{ g: 1, since: 0, contentId: "sha256:orphan", how: "waiting" }],
          live: 0,
          within: 0,
          erased: {},
          strays: [],
          changedMs: Date.now(),
        },
      ],
      acts: [{ journal: orphanId, g: 1, by: "dead-writer", n: 1, act: orphanAct }],
    });

    const release = drive.hold("files.versions");
    await pass(TIMES.look + 10);
    expect(drive.count("files.versions")).toBe(1);

    await session.discard();
    release();
    await pass(TIMES.look + 1_000);

    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });
    expect(session.model.text).not.toContain(stroke("late"));
    expect(drive.count("files.put")).toBe(0);
    // Orphan lock must be released cleanly after adoptLate aborts on discard.
    const lock = await device.locks.take("dead-writer");
    expect(lock).not.toBeNull();
    lock?.();
  });

  it("releases a live session via files.live_leave if close() runs while recovery join() is in flight", async () => {
    const session = await window.open();
    await pass(0);

    drive.files.delete("p1");
    drive.follow("p1", { refused_code: "files_live.entry_deleted" });
    drive.live.delete("p1");
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", live: false });

    // Row returns, hold files.live_join mid-recovery, then close the session before join settles.
    restoreRow(having(first, "theirs"), 2);
    const releaseJoin = drive.hold("files.live_join");
    const joinsBefore = drive.count("files.live_join");
    const leavesBefore = drive.count("files.live_leave");
    await pass(TIMES.look + 10);
    expect(drive.count("files.live_join")).toBe(joinsBefore + 1);

    const closing = session.close();
    await pass(1_000);
    await closing;

    const afterClose: PageSessionState[] = [];
    session.subscribe((s) => afterClose.push(s));
    releaseJoin();
    await pass(1_000);

    expect(drive.count("files.live_leave")).toBeGreaterThan(leavesBefore);
    expect(drive.watched("p1")).toBe(false);
    expect(afterClose).toEqual([]);
  });

  it("stays in gone on a strictly older revision until the replica catches up", async () => {
    const session = await window.open();
    await pass(0);

    // Save rev 2 cleanly to drive so the journal is empty and page revision is "2".
    write(session, "saved2");
    await pass(TIMES.file + TIMES.look + 1_000);
    const rev2Text = onDrive();
    expect(rev2Text).toContain(stroke("saved2"));
    expect(drive.files.get("p1")?.revision).toBe(2);
    expect(device.disk.work).toBe(0);

    // Enter gone: disk journal persists rev 2 text.
    drive.files.delete("p1");
    drive.follow("p1", { refused_code: "files_live.entry_deleted" });
    drive.live.delete("p1");
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });
    expect(device.disk.kept).toHaveLength(1);

    // Lagging replica returns strictly older rev 1 (missing saved2): must stay in gone!
    restoreRow(first, 1);
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });
    expect(session.model.text).toContain(stroke("saved2"));
    expect(device.disk.kept).toHaveLength(1);

    // Replica catches up to rev 3 with remote edit: now recovers cleanly keeping saved2 and theirs.
    const rev3Text = having(rev2Text, "theirs");
    restoreRow(rev3Text, 3, [
      { revision: 1, text: first },
      { revision: 2, text: rev2Text },
      { revision: 3, text: rev3Text },
    ]);
    const { domainsMoved } = await import("@/lib/domains-moved");
    domainsMoved();
    await pass(1_000);

    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(session.model.text).toContain(stroke("saved2"));
    expect(session.model.text).toContain(stroke("theirs"));
    expect(liveText()).toContain(stroke("saved2"));
    expect(liveText()).toContain(stroke("theirs"));
    expect(device.disk.work).toBe(0);
  });

  it("stays cleanly in gone if files.get returns a directory at the entry id", async () => {
    drive.knowsLive = false;
    const baseClient = window.client;
    const rawCall = baseClient.call as (op: string, input: unknown) => Promise<unknown>;
    let returnDir = false;
    const wrappedClient = {
      ...baseClient,
      call: async (op: string, input: unknown) => {
        if (op === "files.get" && returnDir) {
          return {
            entry: {
              id: "p1",
              name: "One.page.html",
              drive: "main",
              path: PATH,
              kind: "dir",
              revision: "2",
            },
          };
        }
        return rawCall(op, input);
      },
    } as unknown as CoreClient;

    const session = await window.open("p1", { client: wrappedClient });
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state.notice).toBe("deleted");

    returnDir = true;
    const { domainsMoved } = await import("@/lib/domains-moved");
    domainsMoved();
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    returnDir = false;
    restoreRow(first, 1);
    domainsMoved();
    await pass(100);
    expect(session.state).toMatchObject({ writable: true, save: "saved", notice: null });
  });

  it("stays cleanly in gone without error flashes on transient non-NOT_FOUND probe errors", async () => {
    drive.knowsLive = false;
    let failBlobText = false;
    const reads = {
      ...drive.reads,
      text: async (domain: string, id: string, contentId?: string) => {
        if (failBlobText) {
          throw { code: "NOT_FOUND", reason: "not_cached", message: "missing blob" };
        }
        return drive.reads.text(domain, id, contentId);
      },
    };
    const session = await window.open("p1", { reads });
    await pass(0);

    // Queue a typed word edit whose put answer was lost, so confirmLanded() needs files.versions.
    drive.losesAnswers = true;
    session.model.apply({ kind: "text", id: pid("t1"), html: "red ink" });
    await pass(TIMES.quiet + 200);
    drive.losesAnswers = false;

    // Enter gone.
    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    const seenNotices: PageSessionState["notice"][] = [];
    session.subscribe((s) => seenNotices.push(s.notice));
    const { domainsMoved } = await import("@/lib/domains-moved");

    // 1. UNAVAILABLE (offline)
    drive.onCall = (op) => {
      if (op === "files.get") {
        throw { code: "UNAVAILABLE", reason: "offline", message: "offline", retryable: true };
      }
    };
    domainsMoved();
    await pass(50);
    expect(session.state.notice).toBe("deleted");

    // 2. FORBIDDEN
    drive.onCall = (op) => {
      if (op === "files.get") {
        throw { code: "PERMISSION_DENIED", reason: "forbidden", message: "forbidden" };
      }
    };
    domainsMoved();
    await pass(50);
    expect(session.state.notice).toBe("deleted");

    // 3. files.get succeeds, but blob text read fails (missing blob)
    drive.onCall = null;
    restoreRow(first, 1);
    failBlobText = true;
    domainsMoved();
    await pass(50);
    expect(session.state.notice).toBe("deleted");

    // 4. files.versions fails while handed typed words require history verification
    failBlobText = false;
    drive.onCall = (op) => {
      if (op === "files.versions") {
        throw { code: "UNAVAILABLE", reason: "offline", message: "no versions", retryable: true };
      }
    };
    for (let i = 0; i < 8; i += 1) {
      domainsMoved();
      await pass(50);
    }
    expect(session.state.notice).toBe("deleted");
    expect(seenNotices).toEqual([]);

    // Once transient errors clear, recovers cleanly and preserves the typed words.
    drive.onCall = null;
    domainsMoved();
    await pass(TIMES.quiet + 500);
    expect(session.state).toMatchObject({ writable: true, save: "saved", notice: null });
    expect(onDrive()).toContain("red ink");
  });

  it("transitions an editor downgraded to reader while gone into role_lost without losing strokes", async () => {
    const session = await window.open();
    await pass(0);

    drive.offline = true;
    drive.follow("p1");
    write(session, "mine");
    await pass(200);

    drive.offline = false;
    drive.files.delete("p1");
    drive.follow("p1", { refused_code: "files_live.entry_deleted" });
    drive.live.delete("p1");
    await pass(100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    // Row returns, but user is now a reader.
    drive.role = "reader";
    restoreRow(having(first, "theirs"), 2);
    await pass(TIMES.look + 1_000);

    expect(session.state).toMatchObject({
      live: true,
      writable: false,
      save: "read_only",
      notice: "role_lost",
    });
    expect(session.model.text).toContain(stroke("mine"));
    expect(session.model.text).toContain(stroke("theirs"));
    expect(liveText() + onDrive()).not.toContain(pid("mine"));
    expect(device.disk.elements).toContain(pid("mine"));
  });

  it("re-enters gone immediately when a flapping row vanishes before join() and accepts a new trigger", async () => {
    const session = await window.open();
    await pass(0);

    drive.files.delete("p1");
    drive.follow("p1", { refused_code: "files_live.entry_deleted" });
    drive.live.delete("p1");
    await pass(100);
    expect(session.state.notice).toBe("deleted");

    // Row returns for probeGone(), then vanishes right before files.live_join runs!
    restoreRow(having(first, "theirs"), 2);
    let flapOnce = true;
    drive.onCall = (op) => {
      if (op === "files.live_join" && flapOnce) {
        flapOnce = false;
        drive.files.delete("p1");
      }
    };
    await pass(TIMES.look + 100);

    // Must promptly re-enter gone instead of staying falsely writable.
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });

    // Row comes back for good and domainsMoved fires immediately -> not dropped, recovers at once!
    drive.onCall = null;
    restoreRow(having(first, "theirs"), 2);
    const { domainsMoved } = await import("@/lib/domains-moved");
    domainsMoved();
    await pass(500);

    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(liveText()).toContain(stroke("theirs"));
  });

  it("suppresses backoff and passive focus/visibility probes while offline or unpaired", async () => {
    drive.knowsLive = false;
    let tell: (link: Link) => void = () => {};
    const follow: FollowLink = (told) => {
      tell = (link) => told(() => link);
      tell(true);
      return () => {};
    };
    const session = await window.open("p1", { follow });
    await pass(0);

    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state.notice).toBe("deleted");

    // Explicitly offline (after OFFLINE_AFTER_MS debounce): zero timer or focus/visibility probes.
    tell(false);
    await pass(OFFLINE_AFTER_MS + 100);
    drive.calls.length = 0;

    globalThis.window.dispatchEvent(new Event("focus"));
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await pass(60 * 60_000);
    expect(drive.count("files.get")).toBe(0);

    // Explicitly unpaired ("apart"): zero timer or focus/visibility probes.
    tell("apart");
    globalThis.window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
    await pass(60 * 60_000);
    expect(drive.count("files.get")).toBe(0);

    // Reconnect while still deleted, let backoff advance, and verify passive focus does not reset it to 15s.
    tell(true);
    await pass(100); // immediate probe on link return -> goneTries becomes 1 (30s)
    await pass(TIMES.look * 2 + 100); // 30s probe -> goneTries becomes 2 (60s)
    drive.calls.length = 0;
    globalThis.window.dispatchEvent(new Event("focus"));
    await pass(100); // 1 passive probe -> goneTries becomes 3 (120s), NOT reset to 15s
    expect(drive.count("files.get")).toBe(1);
    await pass(TIMES.look * 4); // 60s later: still no timer probe because backoff is 120s
    expect(drive.count("files.get")).toBe(1);

    // Row returns and link transitions from offline back to reading -> recovers immediately.
    tell(false);
    await pass(OFFLINE_AFTER_MS + 100);
    restoreRow(first, 1);
    tell("reading");
    await pass(100);
    expect(session.state).toMatchObject({ writable: true, save: "saved", notice: null });
  });

  it("recomputes tooLarge when a returned file shrank back under PAGE_MAX_BYTES", async () => {
    drive.knowsLive = false;
    const huge = page([band("b1", words("t1", "x".repeat(PAGE_MAX_BYTES - 50))), band("b2")]);
    drive.file("p1", PATH, huge);

    const session = await window.open();
    await pass(0);

    // One stroke pushes the page over PAGE_MAX_BYTES.
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    expect(session.state).toMatchObject({ notice: "too_large", save: "full" });

    // Row disappears -> enters gone.
    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });

    // Row returns at rev 2 trimmed well below PAGE_MAX_BYTES: tooLarge clears and mine saves.
    const trimmed = page([band("b1", words("t1", "short")), band("b2")]);
    restoreRow(trimmed, 2, [
      { revision: 1, text: huge },
      { revision: 2, text: trimmed },
    ]);
    await pass(TIMES.look + TIMES.quiet + 500);

    expect(session.state).toMatchObject({
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(onDrive()).toContain("short");
    expect(onDrive()).toContain(stroke("mine"));
    expect(device.disk.work).toBe(0);
  });

  it("keeps deleted notice and created entryId when discard() runs during unborn bear()", async () => {
    drive.graph = true;
    const localId = "new-unborn-1";
    const owner = ownerOf("me", TARGET.server, TARGET.domain, localId);
    const journalId = `${owner}\nseed-writer`;
    const newPath = `${FOLDER}/Brand new.page.html`;
    await device.disk.write({
      heads: [
        {
          id: journalId,
          owner,
          principal: "me",
          server: TARGET.server,
          domain: TARGET.domain,
          entryId: localId,
          writer: "seed-writer",
          title: "Brand new",
          place: { drive: "main", path: newPath },
          unborn: true,
          gone: false,
          mark: pid("b1"),
          handed: [],
          live: 0,
          within: 0,
          erased: {},
          strays: [],
          changedMs: Date.now(),
        },
      ],
      texts: [{ id: journalId, text: first, revision: null, ahead: false, erased: {} }],
    });

    const releasePut = drive.hold("files.put");
    const session = await window.open(localId);
    await pass(50);
    expect(drive.count("files.put")).toBe(1);
    expect(session.entryId).toBe(localId);

    const getsBefore = drive.count("files.get");
    const graphEditsBefore = drive.count("graph.edit");
    const states: PageSessionState[] = [];
    session.subscribe((s) => states.push(s));

    const discarding = session.discard();
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });

    releasePut();
    await discarding;
    await pass(TIMES.look + 1_000);

    // Caller (`shelf.remove`) needs the newly created entryId to delete the file that landed.
    expect(session.entryId).toMatch(/^made-/);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });
    expect(states.length).toBeGreaterThan(0);
    expect(states.every((s) => s.notice === "deleted" && !s.writable && !s.live)).toBe(true);
    expect(drive.count("graph.edit")).toBe(graphEditsBefore);
    expect(drive.count("files.get")).toBe(getsBefore);
    expect(device.disk.work).toBe(0);
    expect(device.disk.kept).toEqual([]);
  });

  it("detaches an active live session before emitting deleted on discard()", async () => {
    const session = await window.open();
    await pass(0);
    expect(session.state).toMatchObject({ live: true, writable: true, notice: null });

    const states: PageSessionState[] = [];
    session.subscribe((s) => states.push(s));

    await session.discard();
    expect(states.some((s) => s.notice === "deleted" && s.live)).toBe(false);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false, live: false });
  });
});
