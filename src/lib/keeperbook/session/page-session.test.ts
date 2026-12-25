/**
 * A page open live and alone (K1-REQ-04, K1-REQ-05, INV-1), over a fake drive with the real
 * `LiveFileSession` between: what is lost is not the writing, whatever is lost.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PageSessionState } from "../types";
import { draftKey } from "./drafts";
import { FakeDrive, type MemoryDrafts, memoryDrafts, TARGET } from "./fake-drive";
import { isPageOpen, LINGER_MS, openPageSession } from "./open-page";
import { band, page, pid, stroke, strokeElement, words } from "./page-fixture";
import type { OpenedPage } from "./page-session";
import { TIMES } from "./page-session";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const PATH = "wiki/notebooks/Work/One.page.html";
const KEY = draftKey(TARGET.server, TARGET.domain, "p1");
const first = page([band("b1", stroke("s1")), band("b2")]);

let drive: FakeDrive;
let drafts: MemoryDrafts;
let opened: OpenedPage[];

const open = async (entryId = "p1"): Promise<OpenedPage> => {
  const session = await openPageSession({
    client: drive.client,
    target: TARGET,
    entryId,
    drafts,
    reads: drive.reads,
  });
  opened.push(session);
  return session;
};
const write = (session: OpenedPage, id: string, at = "b1") =>
  session.model.apply({ kind: "add", elements: [strokeElement(id, at)] });
/** Lets everything due within `ms` happen. */
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const onDrive = () => drive.files.get("p1")?.text ?? "";
const liveText = () => drive.live.get("p1")?.text ?? "";
/** As a new start of the app: nothing in memory, the drafts still there. */
const restart = async () => {
  for (const one of opened) void one.close();
  await pass(LINGER_MS + 5_000);
  opened = [];
};

beforeEach(async () => {
  vi.useFakeTimers();
  // The lazy chunk is loaded before a fake clock would have to wait for it.
  await import("@/components/viewers/live/live-file");
  drive = new FakeDrive();
  drafts = memoryDrafts();
  opened = [];
  drive.file("p1", PATH, first);
});

afterEach(async () => {
  await restart();
  vi.useRealTimers();
});

describe("live", () => {
  it("sends a stroke as one whole line and takes the others' strokes", async () => {
    const session = await open();
    await pass(0);
    expect(session.state).toMatchObject({ live: true, writable: true, save: "saved" });

    write(session, "mine");
    await pass(300);
    expect(liveText()).toContain(stroke("mine"));
    const edit = drive.calls.find((call) => call.operation === "files.live_edit");
    expect(edit?.input.splices).toEqual([
      expect.objectContaining({ insert: `${stroke("mine")}\n` }),
    ]);

    drive.liveEdit("p1", liveText().replace("</section>", `${stroke("theirs")}\n</section>`));
    expect(session.model.text).toBe(liveText());
    expect(session.model.text).toContain(stroke("theirs"));
    expect(drive.count("files.put")).toBe(0);
  });

  it("undoes its own stroke by the model, never by the live file, and leaves the others'", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    drive.liveEdit("p1", liveText().replace("</section>", `${stroke("theirs")}\n</section>`));
    session.model.undo();
    await pass(1_000);
    expect(liveText()).not.toContain(pid("mine"));
    expect(liveText()).toContain(stroke("theirs"));
    expect(drive.count("files.live_undo")).toBe(0);
  });

  it("keeps a draft until the live file has everything, and none after", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    await session.flush();
    await pass(0);
    expect(liveText()).toContain(stroke("mine"));
    await pass(2_000);
    expect(drafts.kept.size).toBe(0);
    expect(session.state).toMatchObject({ save: "saved", notice: null });
  });

  it("numbers its edits above those of another window, and leaves its draft alone", async () => {
    const session = await open();
    await pass(0);
    // The other window's edit was the last the core applied.
    const other = Date.now() * 1_000;
    write(session, "mine");
    drive.follow("p1", { last_applied_edit_id: other });
    await pass(5);
    write(session, "later");
    await pass(1_000);
    const edits = drive.calls.filter(({ operation }) => operation === "files.live_edit");
    const ids = edits.map(({ input }) => Number(input.client_edit_id));
    expect(Math.min(...ids)).toBeGreaterThanOrEqual(other);
    expect(session.model.text).toContain(stroke("mine"));
    expect(liveText()).toContain(stroke("later"));

    const theirs = {
      ...TARGET,
      key: KEY,
      entryId: "p1",
      title: "One",
      base: first,
      text: "theirs",
    };
    write(session, "more");
    await pass(300);
    drafts.kept.set(KEY, { ...theirs, changedMs: 2, birth: null, writer: "the other window" });
    await pass(2_000);
    expect(drafts.kept.get(KEY)?.text).toBe("theirs");
    drafts.kept.clear();
  });

  it("two pages here are one session, closed with the last (no second writer)", async () => {
    const one = await open();
    const two = await open();
    await pass(0);
    expect(two.model).toBe(one.model);
    expect(drive.count("files.live_join")).toBe(1);
    void one.close();
    await pass(LINGER_MS + 100);
    expect(isPageOpen(TARGET, "p1")).toBe(true);
    expect(drive.count("files.live_leave")).toBe(0);
    void two.close();
    await pass(LINGER_MS + 100);
    expect(isPageOpen(TARGET, "p1")).toBe(false);
    expect(drive.count("files.live_leave")).toBe(1);
  });

  it("tells who is on the page and what they touched, and tells the others the same", async () => {
    const session = await open();
    await pass(0);
    const at = liveText().indexOf(stroke("s1")) + 4;
    const peer = { actor_id: "a", client_id: "c", display_name: "Ada", anchor: at, head: at };
    drive.follow("p1", { peers: [peer] });
    expect(session.state.peers).toEqual([
      { actorId: "a", clientId: "c", name: "Ada", elementId: pid("s1") },
    ]);
    session.touch(pid("s1"));
    await pass(100);
    const [told] = drive.calls.filter((call) => call.operation === "files.live_presence").slice(-1);
    expect(told?.input.anchor).toBe(liveText().indexOf(stroke("s1")));
  });
});

describe("where the others are", () => {
  /** Another length than a stroke of these tests has: that is what a line is told by. */
  const ADAS = words("adas", "Written by Ada");
  const ada = (anchor: number, head = anchor, updated_at_ms = 1) => ({
    peers: [{ actor_id: "a", client_id: "c", display_name: "Ada", anchor, head, updated_at_ms }],
  });
  const adaAt = (session: OpenedPage) => session.state.peers[0]?.elementId;
  /** Ada writes one stroke in the second band; answers where its line begins. */
  const adaWrites = (): number => {
    const from = liveText().indexOf("</section>", liveText().indexOf(pid("b2")));
    drive.liveEdit("p1", `${liveText().slice(0, from)}${ADAS}\n${liveText().slice(from)}`);
    return from;
  };

  it("a mark stays with its element when lines are written before it, and after they were taken", async () => {
    const session = await open();
    await pass(0);
    const at = adaWrites();
    for (const inside of [0, 30, ADAS.length]) {
      drive.follow("p1", ada(at + inside, at + inside, inside + 1));
      expect(adaAt(session), `offset ${inside}`).toBe(pid("adas"));
    }
    drive.follow("p1", ada(at, at, 99));
    write(session, "mine1");
    expect(adaAt(session)).toBe(pid("adas"));
    write(session, "mine2");
    await pass(1_000);
    expect(liveText()).toContain(stroke("mine2"));
    expect(adaAt(session)).toBe(pid("adas"));
    // The core tells the same place again with every event: the number is still that of Ada's text.
    drive.follow("p1", ada(at, at, 99));
    expect(adaAt(session)).toBe(pid("adas"));
    // Somebody else's line before it moves it as well.
    const row = drive.live.get("p1");
    if (row === undefined) throw new Error("not live");
    row.text = liveText().replace("</section>", `${stroke("third")}\n</section>`);
    row.version += 1;
    drive.follow("p1", { text: row.text, ...ada(at, at, 99) });
    expect(session.model.text).toContain(stroke("third"));
    expect(adaAt(session)).toBe(pid("adas"));
    // A new place is taken as it is told.
    const s1 = liveText().indexOf(stroke("s1"));
    drive.follow("p1", ada(s1, s1, 100));
    expect(adaAt(session)).toBe(pid("s1"));
  });

  it("a place told from a text without the last lines finds its element by the line it spans", async () => {
    const session = await open();
    await pass(0);
    const at = adaWrites();
    write(session, "mine");
    await pass(1_000);
    // Ada touched it before my stroke reached her: her numbers know nothing of it.
    drive.follow("p1", ada(at, at + ADAS.length));
    expect(adaAt(session)).toBe(pid("adas"));
  });

  it("tells the whole line of what it touches", async () => {
    const session = await open();
    await pass(0);
    session.touch(pid("s1"));
    await pass(100);
    const told = drive.calls.filter(({ operation }) => operation === "files.live_presence").pop();
    const at = liveText().indexOf(stroke("s1"));
    expect(told?.input).toMatchObject({ anchor: at, head: at + stroke("s1").length });
  });
});

describe("the connection is lost", () => {
  it("keeps writing on this device, survives a restart, and sends it all when it is back", async () => {
    const session = await open();
    await pass(0);
    drive.offline = true;
    drive.follow("p1");
    write(session, "offline1");
    await pass(2_000);
    expect(session.state).toMatchObject({ save: "offline", writable: true, peers: [] });
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("offline1"));

    await restart();
    drive.live.clear();
    const again = await open();
    expect(again.model.text).toContain(stroke("offline1"));
    await pass(0);
    write(again, "offline2");
    await pass(TIMES.quiet + 500);
    expect(onDrive()).toBe(first);

    drive.offline = false;
    drive.outside("p1", first.replace("</section>", `${stroke("theirs")}\n</section>`));
    // The queue of this device never let the bytes go: the page does not hang on it.
    await pass(TIMES.look * 25);
    const everything = drive.live.get("p1")?.text ?? onDrive();
    for (const id of ["s1", "offline1", "offline2", "theirs"]) {
      expect(everything, id).toContain(`id="${pid(id)}"`);
    }
    expect(again.model.text).toBe(everything);
    expect(drafts.kept.size).toBe(0);
  });

  it("puts nothing over bytes the device's queue still has, over a restart too", async () => {
    drive.knowsLive = false;
    drive.offline = true;
    const session = await open();
    await pass(0);
    write(session, "one");
    await pass(TIMES.quiet + 100);
    expect(drive.count("files.put")).toBe(1);
    write(session, "two");
    await restart();
    const sent = drafts.kept.get(KEY);
    expect(sent?.queued).toMatch(/^sha256:/);
    const again = await open();
    await pass(TIMES.look + 100);
    expect(drive.count("files.put")).toBe(1);

    // The queue lands: what came after goes next, in one put.
    const [put] = drive.calls.filter((call) => call.operation === "files.put");
    drive.offline = false;
    drive.outside("p1", atob(String(put.input.content)));
    await pass(TIMES.look + TIMES.quiet);
    expect(drive.count("files.put")).toBe(2);
    expect(onDrive()).toContain(stroke("one"));
    expect(onDrive()).toContain(stroke("two"));
    expect(again.state).toMatchObject({ save: "saved", notice: null });
    expect(drafts.kept.size).toBe(0);
  });

  it("says that it is catching up, then that all is saved", async () => {
    const session = await open();
    await pass(0);
    drive.offline = true;
    drive.follow("p1");
    write(session, "s2");
    await pass(1_000);
    const seen: PageSessionState[] = [];
    session.subscribe((state) => seen.push(state));
    drive.offline = false;
    drive.follow("p1", { outbox_pending: 1 });
    await pass(1_000);
    expect(session.state.notice).toBe("syncing");
    expect(drafts.kept.size).toBe(1);
    drive.follow("p1");
    await pass(1_000);
    expect(seen.some((state) => state.notice === "syncing")).toBe(true);
    expect(session.state).toMatchObject({ save: "saved", notice: null });
  });
});

describe("alone, where the server knows no live files", () => {
  beforeEach(() => {
    drive.knowsLive = false;
  });

  it("saves by itself after a rest, and at the latest every ten seconds", async () => {
    const session = await open();
    await pass(0);
    expect(session.state.live).toBe(false);
    write(session, "s2");
    await pass(TIMES.quiet - 100);
    expect(onDrive()).toBe(first);
    await pass(200);
    expect(onDrive()).toBe(session.model.text);
    expect(drafts.kept.size).toBe(0);

    const before = drive.count("files.put");
    for (let at = 0; at < 11; at += 1) {
      write(session, `fast${at}`);
      await pass(1_000);
    }
    expect(drive.count("files.put")).toBe(before + 1);
  });

  it("saves when the page is hidden", async () => {
    const session = await open();
    await pass(0);
    write(session, "s2");
    window.dispatchEvent(new Event("pagehide"));
    await pass(0);
    expect(onDrive()).toContain(stroke("s2"));
  });

  it("merges what another wrote before it saves: neither wipes the other", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    drive.outside("p1", first.replace("</section>", `${stroke("theirs")}\n</section>`));
    await pass(TIMES.quiet + 100);
    expect(onDrive()).toContain(stroke("mine"));
    expect(onDrive()).toContain(stroke("theirs"));
    expect(session.model.text).toBe(onDrive());
  });

  it("merges a version this device had not seen, and leaves no conflict copy behind", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    drive.outside("p1", first.replace("</section>", `${stroke("theirs")}\n</section>`), {
      unseen: true,
    });
    await pass(TIMES.quiet + 100);
    expect(onDrive()).toContain(stroke("mine"));
    expect(onDrive()).toContain(stroke("theirs"));
    expect([...drive.files.keys()]).toEqual(["p1"]);
    expect(session.state).toMatchObject({ save: "saved", notice: null });
  });

  it("is not fooled by the row of its own save coming late", async () => {
    const session = await open();
    await pass(0);
    write(session, "s2");
    // The device's copy of the drive lags behind the put it just did.
    drive.onPut = () => {
      const file = drive.files.get("p1");
      if (file !== undefined) file.seen = { text: first, revision: 1 };
    };
    await pass(TIMES.quiet + 100);
    await pass(TIMES.look + 100);
    expect(session.model.text).toContain(stroke("s2"));
    drive.onPut = null;
    drive.replicate("p1");
    await pass(TIMES.look + 100);
    expect(session.model.text).toBe(onDrive());
    expect(session.model.text).toContain(stroke("s2"));
  });

  it("shows what changed outside while nobody writes here", async () => {
    const session = await open();
    await pass(0);
    drive.outside("p1", first.replace("</section>", `${stroke("theirs")}\n</section>`));
    await pass(TIMES.look + 100);
    expect(session.model.text).toBe(onDrive());
  });
});

describe("what a page may not or cannot do", () => {
  it("a reader reads: nothing is written, live or not", async () => {
    drive.role = "reader";
    const session = await open();
    await pass(0);
    expect(session.state).toMatchObject({ save: "read_only", writable: false, live: true });
    expect(write(session, "no")).toEqual([]);
    expect(session.model.text).toBe(first);
  });

  it("a role lost while writing keeps the writing here and says so", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    drive.follow("p1", { kind: "role_lost", role: "none" });
    await pass(1_000);
    expect(session.state).toMatchObject({
      save: "read_only",
      writable: false,
      notice: "role_lost",
      message: "You can no longer edit this page. Your changes are on this device.",
    });
    expect(session.model.text).toContain(stroke("mine"));
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("mine"));
  });

  it("a stroke under the pen when the role is lost stays here, and is sent to nobody", async () => {
    const session = await open();
    await pass(0);
    drive.follow("p1", { kind: "role_lost", role: "none" });
    await pass(1_000);
    const lifted = { kind: "add", elements: [strokeElement("lifted")] } as const;
    expect(session.model.apply(lifted)).toEqual([]);
    expect(session.model.text).not.toContain(stroke("lifted"));
    expect(session.model.keep?.(lifted)).not.toEqual([]);
    await pass(TIMES.look + TIMES.quiet + 1_000);
    expect(session.state).toMatchObject({ save: "read_only", notice: "role_lost" });
    expect(session.model.text).toContain(stroke("lifted"));
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("lifted"));
    expect(liveText() + onDrive()).not.toContain(pid("lifted"));
    expect(drive.count("files.put")).toBe(0);
  });

  it("so it does when the live file makes one a reader, whatever others write after", async () => {
    drive.role = "reader";
    const session = await open();
    await pass(0);
    expect(session.state.writable).toBe(false);
    session.model.keep?.({ kind: "add", elements: [strokeElement("lifted")] });
    drive.liveEdit("p1", liveText().replace("</section>", `${stroke("theirs")}\n</section>`));
    await pass(TIMES.look + 2_000);
    expect(session.model.text).toContain(stroke("lifted"));
    expect(session.model.text).toContain(stroke("theirs"));
    expect(session.state.notice).toBe("role_lost");
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("lifted"));
    expect(liveText() + onDrive()).not.toContain(pid("lifted"));
  });

  it("a save the drive forbids does the same", async () => {
    drive.knowsLive = false;
    drive.mayWrite = false;
    const session = await open();
    await pass(0);
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    expect(session.state).toMatchObject({ notice: "role_lost", writable: false });
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("mine"));
  });

  it("nobody may save: says so and keeps all", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    drive.noWriter = true;
    drive.follow("p1");
    await pass(1_000);
    expect(session.state).toMatchObject({ save: "unsaved", notice: "no_writer" });
    expect(session.model.text).toContain(stroke("mine"));
  });

  it("too large to be live from the start: saved by one person, and says so", async () => {
    drive.liveMax = 100;
    const session = await open();
    await pass(0);
    expect(session.state).toMatchObject({
      live: false,
      writable: true,
      notice: "full",
      message: "Page is full for live writing. One person can still write here.",
    });
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    expect(onDrive()).toContain(stroke("mine"));
  });

  it("the stroke that crosses the live limit stays and is saved as an ordinary file", async () => {
    drive.liveMax = first.length + 20;
    const session = await open();
    await pass(0);
    expect(session.state.live).toBe(true);
    write(session, "crossing");
    await pass(TIMES.quiet + 1_000);
    expect(session.state).toMatchObject({ live: false, notice: "full" });
    expect(session.model.text).toContain(stroke("crossing"));
    expect(onDrive()).toContain(stroke("crossing"));
  });

  it("falling back from live never takes the older file for a newer one", async () => {
    drive.liveMax = first.length + 2 * stroke("early").length;
    const session = await open();
    await pass(0);
    write(session, "early");
    await pass(1_000);
    // The server saved an earlier state of the live text: without the stroke above.
    drive.outside("p1", first.replace("<title>Page", "<title>Pages"));
    write(session, "crossing");
    write(session, "crossing2");
    await pass(TIMES.quiet + 1_000);
    for (const id of ["early", "crossing", "crossing2"]) {
      expect(session.model.text, id).toContain(stroke(id));
      expect(onDrive(), id).toContain(stroke(id));
    }
  });

  it("closed by the server: joins again, and nothing is lost between", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    await pass(1_000);
    drive.outside("p1", liveText());
    drive.follow("p1", { kind: "closed" });
    drive.live.delete("p1");
    write(session, "between");
    await pass(2_000);
    expect(session.state.live).toBe(true);
    expect(liveText()).toContain(stroke("mine"));
    expect(liveText()).toContain(stroke("between"));
  });

  it("deleted: the whole page stays on the screen and on the device", async () => {
    drive.knowsLive = false;
    const session = await open();
    await pass(0);
    drive.files.delete("p1");
    await pass(TIMES.look + 100);
    expect(session.state).toMatchObject({ notice: "deleted", writable: false });
    expect(session.model.text).toBe(first);
    await restart();
    const again = await open();
    expect(again.model.text).toBe(first);
    expect(again.state.notice).toBe("deleted");
  });

  it("no such drive on this device: says it in one sentence and keeps all", async () => {
    const session = await open();
    await pass(0);
    drive.held = false;
    drive.follow("p1", { kind: "closed" });
    write(session, "mine");
    await pass(TIMES.look + TIMES.quiet);
    expect(session.state).toMatchObject({ save: "failed", notice: "not_held" });
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("mine"));
    drive.held = true;
    drive.live.clear();
    // A device binds its domains a while after it starts: nobody has to press anything.
    await pass(TIMES.look + 1_000);
    expect(liveText()).toContain(stroke("mine"));
    expect(session.state).toMatchObject({ save: "saved", notice: null });
  });

  it("no draft can be kept: the page says to stay open, and never claims otherwise", async () => {
    drive.knowsLive = false;
    drive.offline = true;
    const session = await open();
    await pass(0);
    drafts.broken = true;
    write(session, "mine");
    await pass(1_000);
    expect(session.state).toMatchObject({
      save: "failed",
      notice: "device_failed",
      message: "Couldn’t save on this device. Keep this page open.",
    });
    drafts.broken = false;
    await session.retry();
    expect(session.state.notice).not.toBe("device_failed");
    expect(drafts.kept.get(KEY)?.text).toContain(stroke("mine"));
  });
});

describe("opening", () => {
  it("says in one sentence why there is nothing to show", async () => {
    drive.files.delete("p1");
    await expect(open()).rejects.toMatchObject({ kind: "gone" });
    drive.held = false;
    await expect(open()).rejects.toMatchObject({
      kind: "not_held",
      message: "This device holds no such drive.",
    });
    expect(isPageOpen(TARGET, "p1")).toBe(false);
  });

  it("brings a draft and what others wrote since together", async () => {
    drafts.kept.set(KEY, {
      key: KEY,
      ...TARGET,
      entryId: "p1",
      title: "One",
      base: first,
      text: first.replace("</section>", `${stroke("draft")}\n</section>`),
      changedMs: 1,
      birth: null,
      writer: "an earlier start",
    });
    drive.outside("p1", first.replace("</section>", `${stroke("theirs")}\n</section>`));
    const session = await open();
    expect(session.model.text).toContain(stroke("draft"));
    expect(session.model.text).toContain(stroke("theirs"));
    await pass(2_000);
    expect(liveText()).toBe(session.model.text);
    expect(drafts.kept.size).toBe(0);
  });
});

describe("closing", () => {
  it("has the last one's live page saved on the drive", async () => {
    const session = await open();
    await pass(0);
    write(session, "mine");
    void session.close();
    await pass(LINGER_MS + 100);
    expect(onDrive()).toContain(stroke("mine"));
    expect(drafts.kept.size).toBe(0);
  });

  it("saves a page alone at once", async () => {
    drive.knowsLive = false;
    const session = await open();
    await pass(0);
    write(session, "mine");
    void session.close();
    await pass(LINGER_MS + 100);
    expect(onDrive()).toContain(stroke("mine"));
  });
});
