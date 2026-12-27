/**
 * What the review of the journal found (KB/AD-9, KB/AD-19; INV-1): where keeper can know what arrived it does not guess, and
 * what it says is so. The numbers are the review's.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { parsePage } from "../format";
import type { FakeDrive } from "./fake-drive";
import { RUN } from "./journal";
import { band, page, pid, stroke, words } from "./page-fixture";
import { type OpenedPage, TIMES } from "./page-session";
import { lampWords } from "./sentences";
import { Device, pass, type Window, write } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const PATH = `${FOLDER}/One.page.html`;
const saying = (html: string, ...ids: string[]) =>
  page([band("b1", words("t1", html), ...ids.map((id) => stroke(id))), band("b2")]);

let device: Device;
let drive: FakeDrive;
let window: Window;
const onDrive = () => drive.files.get("p1")?.text ?? "";
const liveText = () => drive.live.get("p1")?.text ?? "";
const said = (text: string): string => {
  const box = parsePage(text).elements.get(pid("t1"));
  return box?.type === "text" ? box.html : "";
};
const type = (session: OpenedPage, html: string) =>
  session.model.apply({ kind: "text", id: pid("t1"), html });
const lost = () => {
  throw { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
};
const reopened = async (): Promise<OpenedPage> => (await device.window()).open();

beforeEach(async () => {
  vi.useFakeTimers();
  device = new Device();
  ({ drive } = device);
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  drive.file("p1", PATH, saying("red"));
  window = await device.window();
});
afterEach(() => {
  device.kill();
  vi.useRealTimers();
});

describe("words", () => {
  it("F2: typed after a full disk, and said to be on this device, are there after a crash", async () => {
    const session = await window.open();
    await pass(1_000);
    drive.offline = true;
    drive.follow("p1");
    device.disk.broken = true;
    type(session, "red pen");
    await pass(200);
    expect(session.state.notice).toBe("device_failed");
    device.disk.broken = false;
    type(session, "red pen green");
    await pass(200);
    expect(session.state.save).toBe("offline");
    device.kill();
    expect(said((await reopened()).model.text)).toBe("red pen green");
  });

  it.each([
    ["put a full stop behind them", "red ink."],
    ["wrote on in the last one", "red inks"],
    ["wrote before them", "dark red ink"],
  ])("F3: a put that landed though its answer was lost is not done again when somebody %s", async (_, theirs) => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(100);
    drive.onAnswer = (operation) => {
      if (operation !== "files.put") return;
      drive.onAnswer = null;
      lost();
    };
    type(session, "red ink");
    await pass(TIMES.quiet + 100);
    expect(said(onDrive())).toBe("red ink");
    drive.outside("p1", saying(theirs));
    await pass(TIMES.look * 3);
    expect(said(onDrive())).toBe(theirs);
    expect(session.state.save).toBe("saved");
  });

  it("F3: what was written after such a put is added to what others made of it", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(100);
    drive.onAnswer = (operation) => {
      if (operation === "files.put") lost();
    };
    type(session, "red ink");
    await pass(TIMES.quiet + 100);
    type(session, "red ink pen");
    await pass(50);
    device.kill();
    drive.onAnswer = null;
    drive.outside("p1", saying("red ink."));
    await reopened();
    await pass(TIMES.look * 3);
    expect(said(onDrive()).match(/ink/g)).toHaveLength(1);
    expect(said(onDrive())).toContain("pen");
  });

  it("F3: a page left live and opened again has its words once, whatever stands behind them", async () => {
    const session = await window.open();
    await pass(1_000);
    type(session, "red ink");
    await pass(2_000);
    expect(session.state.save).toBe("saved");
    drive.liveEdit("p1", saying("red ink."));
    device.kill();
    // The server closes the page and saves it: the new opening knows of nobody's acts.
    drive.checkpoint("p1");
    drive.live.delete("p1");
    const again = await reopened();
    await pass(TIMES.look * 3);
    expect(said(again.model.text)).toBe("red ink.");
    expect(said(liveText())).toBe("red ink.");
  });

  it.each([
    true,
    false,
  ])("F3: killed before the answer, the core says at the next opening whether they came (%s)", async (came) => {
    const session = await window.open();
    await pass(1_000);
    if (came) drive.onAnswer = (operation) => operation === "files.live_edit" && lost();
    else drive.onCall = (operation) => operation === "files.live_edit" && lost();
    type(session, "red one");
    await pass(TIMES.together + 5);
    device.kill();
    drive.onAnswer = null;
    drive.onCall = null;
    // Somebody types inside the word, or where it would be.
    drive.liveEdit("p1", saying(came ? "red oxne" : "red x"));
    const again = await reopened();
    await pass(2_000);
    expect(said(again.model.text)).toBe(came ? "red oxne" : said(again.model.text));
    expect(said(liveText()).match(/o(x?)ne/g)).toHaveLength(1);
  });

  it.each([
    ["letters", false],
    ["letters and a stroke", true],
  ])("F3: another opening is not believed to have what it names, and gets the %s once", async (_, drawn) => {
    const session = await window.open();
    await pass(1_000);
    drive.offline = true;
    drive.follow("p1");
    type(session, "red ink");
    if (drawn) write(session, "mine");
    await pass(1_000);
    const holds = new Map(drive.localHolds("p1"));
    expect([...holds.values()]).toEqual([drawn ? 2 : 1]);
    device.kill();
    // Closed and opened anew by another. The core took its commits for arrived, and carried the numbers over.
    const row = drive.live.get("p1");
    if (row === undefined) throw new Error("not live");
    drive.live.set("p1", { ...row, text: saying("red, says Ada"), holds, opening: "another" });
    drive.back();
    const again = await reopened();
    await pass(2_000);
    expect(said(liveText())).toContain("says Ada");
    expect(said(liveText()).match(/ink/g)).toHaveLength(1);
    if (drawn) expect(liveText().split(` id="${pid("mine")}"`)).toHaveLength(2);
    expect(again.model.text).toBe(liveText());
  });

  it.each([
    ["the page goes on", false],
    ["the page is killed", true],
  ])("a text that shows less for a moment makes nobody take out what others wrote (%s)", async (_, killed) => {
    drive.live.clear();
    const session = await window.open();
    await pass(1_000);
    write(session, "mine");
    await pass(1_000);
    drive.liveEdit("p1", saying("red", "theirs", "mine"));
    await pass(100);
    const whole = liveText();
    drive.liveEdit("p1", saying(""));
    await pass(100);
    // Who writes on takes the moment along: what is sent next names all that was done here.
    write(session, "more");
    await pass(1_000);
    expect(session.model.text).not.toContain(stroke("mine"));
    if (killed) device.kill();
    drive.liveEdit("p1", whole);
    await pass(100);
    const now = killed ? await reopened() : session;
    await pass(2_000);
    for (const text of [liveText(), now.model.text]) {
      expect(text).toContain(stroke("mine"));
      expect(text).toContain(stroke("theirs"));
      expect(said(text)).toBe("red");
    }
  });

  it("a live text behind its own file gets nothing out of that file, and nothing of it counts as erased", async () => {
    const session = await window.open();
    await pass(1_000);
    type(session, "red ink");
    await pass(1_000);
    void session.close();
    await pass(5_000);
    drive.live.clear();
    await reopened();
    await pass(1_000);
    // Saved from this very text, while the row still names the version before; and written on since.
    drive.write("p1", liveText());
    const row = drive.live.get("p1");
    if (row === undefined) throw new Error("not live");
    drive.liveEdit("p1", saying("red oinxk", "theirs"));
    expect(row.base.revision).toBeLessThan(drive.files.get("p1")?.revision ?? 0);
    device.kill();
    const again = await reopened();
    await pass(2_000);
    expect(said(liveText())).toBe("red oinxk");
    expect(again.model.text).toBe(liveText());
  });

  it("what this person erased and somebody put back is not erased again", async () => {
    const session = await window.open();
    await pass(1_000);
    write(session, "mine");
    await pass(1_000);
    const whole = liveText();
    session.model.apply({ kind: "remove", ids: [pid("mine")] });
    await pass(1_000);
    expect(liveText()).not.toContain(stroke("mine"));
    device.kill();
    drive.liveEdit("p1", whole);
    await reopened();
    await pass(2_000);
    expect(liveText()).toContain(stroke("mine"));
  });

  it("a stroke that is missing from a live text has no word said twice", async () => {
    const session = await window.open();
    await pass(1_000);
    write(session, "mine");
    type(session, "red one");
    await pass(TIMES.together + 5);
    device.kill();
    // Somebody erases the stroke while nobody of this device sees it, and types inside the word.
    drive.liveEdit("p1", saying("red oxne"));
    const again = await reopened();
    await pass(2_000);
    expect(said(liveText())).toBe("red oxne");
    // Whether it was erased or never came nobody can say: it is drawn, once.
    expect(liveText().split(` id="${pid("mine")}"`)).toHaveLength(2);
    expect(again.model.text).toBe(liveText());
  });

  it("opens from its journal alone, where the device has no file of it and no connection", async () => {
    const session = await window.open();
    await pass(1_000);
    write(session, "mine");
    await pass(1_000);
    device.kill();
    drive.offline = true;
    drive.forget("p1");
    expect((await reopened()).model.text).toContain(stroke("mine"));
  });

  it("F3: a live text that names a stroke it does not have is not believed, and gets it once", async () => {
    const session = await window.open();
    await pass(1_000);
    write(session, "mine");
    await pass(TIMES.together + 5);
    const text = liveText();
    expect(text).toContain(stroke("mine"));
    device.kill();
    const row = drive.live.get("p1");
    if (row === undefined) throw new Error("not live");
    row.text = text.replace(`${stroke("mine")}\n`, "").replace(stroke("mine"), "");
    expect([...row.holds.values()]).toEqual([1]);
    await reopened();
    await pass(2_000);
    expect(liveText().split(` id="${pid("mine")}"`)).toHaveLength(2);
  });
});

describe("what is said", () => {
  it("F5: that this device has the changes, only once it has them", async () => {
    const session = await window.open();
    await pass(1_000);
    device.disk.slowMs = 300;
    write(session, "mine");
    drive.role = "reader";
    drive.follow("p1", { role: "reader" });
    await pass(10);
    expect(session.state.notice).toBe("role_lost");
    expect(session.state.message).not.toContain("on this device");
    await pass(1_000);
    expect(session.state.message).toContain("Your changes are on this device.");
  });

  it("moves for nobody who writes a stroke each second", async () => {
    const session = await window.open();
    await pass(1_000);
    let [since, slow, saving] = [0, 0, 0];
    session.subscribe(({ save }) => {
      const now = performance.now();
      if (save === "saving") since = now;
      else if (since > 0) {
        saving += now - since;
        slow += Math.max(0, now - since - 400);
        since = 0;
      }
    });
    for (let second = 0; second < 60; second += 1) {
      write(session, `m${second}x`);
      // The server has the edit 120 ms after it was sent.
      drive.outboxLag = 1;
      await pass(TIMES.together + 120);
      drive.outboxLag = 0;
      drive.follow("p1");
      await pass(1_000 - TIMES.together - 120);
    }
    // What the lamp shows, after its 400 ms; and what somebody who leaves is told.
    expect(slow).toBe(0);
    expect(saving).toBeLessThan(60 * 250);
    expect(session.state.save).toBe("saved");
  });

  it("that others' strokes come later, where the server has no live place left", async () => {
    drive.liveStatus = "too_many_open";
    const session = await window.open();
    await pass(1_000);
    expect(lampWords(session.state)).toBe("Saved · others’ changes come a little later");
    expect(session.state.notice).toBeNull();
    drive.liveStatus = null;
    await pass(TIMES.look + 100);
    expect(lampWords(session.state)).toBe("Saved");
  });
});

describe("windows and disks", () => {
  it("F9: what a window had beside its strokes is taken over with them", async () => {
    const early = await window.open();
    await pass(1_000);
    // In the live text, and not in the file this device has.
    drive.liveEdit("p1", saying("red", "early"));
    await pass(100);
    drive.offline = true;
    drive.follow("p1");
    write(early, "late");
    await pass(100);
    const other = await device.window();
    const session = await other.open();
    await pass(100);
    expect(session.model.text).not.toContain(stroke("early"));
    window.kill();
    await pass(TIMES.look + 100);
    expect(session.model.text).toContain(stroke("early"));
    expect(session.model.text).toContain(stroke("late"));
    device.kill();
    expect((await reopened()).model.text).toContain(stroke("early"));
  });

  it("F12: a core that does not answer keeps nobody from the page", async () => {
    const session = await window.open();
    await pass(1_000);
    drive.hold("files.live_edit");
    write(session, "mine");
    let left = false;
    void session.close().then(() => {
      left = true;
    });
    await pass(30_000);
    expect(left).toBe(true);
    drive.hold("files.live_edit")();
    const again = await window.open();
    await pass(2_000);
    expect(again.model.text).toContain(stroke("mine"));
    expect(liveText().split(` id="${pid("mine")}"`)).toHaveLength(2);
  });

  it("joins again when its edit meets a file that was closed just then", async () => {
    const session = await window.open();
    await pass(1_000);
    drive.refuses = "files_live.not_open";
    write(session, "mine");
    await pass(TIMES.together + 5);
    drive.refuses = null;
    await pass(5_000);
    expect(session.state).toMatchObject({
      live: true,
      writable: true,
      save: "saved",
      notice: null,
    });
    expect(liveText().split(` id="${pid("mine")}"`)).toHaveLength(2);
  });

  it("F13: a join that comes after the page was left is given back", async () => {
    const release = drive.hold("files.live_join");
    const session = await window.open();
    await pass(10);
    void session.close();
    await pass(5_000);
    release();
    await pass(100);
    expect(drive.count("files.live_join")).toBe(1);
    expect(drive.count("files.live_leave")).toBe(1);
  });

  it("F14: a journal that cannot be read is said, stays, and is taken up when it can", async () => {
    drive.offline = true;
    write(await window.open(), "mine");
    await pass(100);
    device.kill();
    const next = await device.window();
    let readable = false;
    const { store } = next;
    const read = (id: string) => (readable ? store.read(id) : Promise.reject(new Error("busy")));
    const session = await next.open("p1", { store: { ...store, read } });
    await pass(100);
    expect(session.state).toMatchObject({ save: "failed", notice: "device_unread" });
    readable = true;
    await pass(TIMES.look + 100);
    expect(session.model.text).toContain(stroke("mine"));
    expect(session.state).toMatchObject({ save: "offline", notice: null });
  });

  it("says of a page whose content never came to this device that it is not here", async () => {
    drive.offline = true;
    drive.forget("p1");
    await expect(window.open()).rejects.toMatchObject({ kind: "not_here" });
  });

  it("F14: nor is a page said not to be here when its journal cannot be read", async () => {
    write(await window.open(), "mine");
    await pass(1_000);
    device.kill();
    drive.offline = true;
    drive.forget("p1");
    const next = await device.window();
    const read = () => Promise.reject(new Error("busy"));
    const opened = next.open("p1", { store: { ...next.store, read } });
    await expect(opened).rejects.toMatchObject({ kind: "unread" });
    expect((await next.open()).model.text).toContain(stroke("mine"));
  });

  it("F17: what arrived and could not be taken from the disk does not undo a later removal", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(100);
    write(session, "mine");
    await pass(100);
    drive.onAnswer = (operation) => {
      if (operation === "files.put") device.disk.broken = true;
    };
    await pass(TIMES.quiet + 200);
    expect(onDrive()).toContain(stroke("mine"));
    device.kill();
    drive.onAnswer = null;
    device.disk.broken = false;
    expect(device.disk.work).toBe(1);
    drive.outside("p1", saying("red"));
    const again = await reopened();
    await pass(TIMES.look * 2);
    expect(again.model.text).not.toContain(stroke("mine"));
    expect(onDrive()).not.toContain(stroke("mine"));
  });
});

describe("a long time without a connection", () => {
  it("F16: keeps few acts of one run of typing, each letter once", async () => {
    const session = await window.open();
    await pass(1_000);
    drive.offline = true;
    drive.follow("p1");
    let html = "red ";
    for (let letter = 0; letter < 400; letter += 1) {
      html += "abcdefghij"[letter % 10];
      type(session, html);
      await pass(50);
    }
    await pass(1_000);
    const acts = device.disk.kept.flatMap((one) => one.acts);
    expect(acts.length).toBeLessThanOrEqual(RUN + 4);
    device.kill();
    const again = await reopened();
    expect(said(again.model.text)).toBe(html);
    drive.back();
    await pass(TIMES.look * 2);
    expect(said(liveText())).toBe(html);
  });

  it("F16: a clock that is set back holds nothing up, and turns no order round", async () => {
    const session = await window.open();
    await pass(1_000);
    write(session, "one");
    vi.setSystemTime(Date.now() - 86_400_000);
    await pass(TIMES.file + TIMES.look * 2);
    expect(onDrive()).toContain(stroke("one"));
    expect(device.disk.work).toBe(0);

    drive.offline = true;
    drive.follow("p1");
    type(session, "red print");
    await pass(100);
    device.kill();
    vi.setSystemTime(Date.now() - 86_400_000);
    const second = await reopened();
    type(second, "red print book");
    await pass(100);
    device.kill();
    expect(said((await reopened()).model.text)).toBe("red print book");
  });
});

describe("without evidence", () => {
  /** `red ink` was put, its answer lost, and somebody wrote on in the word; the history of the file is not to be had. */
  const landed = async (session: OpenedPage) => {
    drive.onAnswer = (operation) => {
      if (operation !== "files.put") return;
      drive.onAnswer = null;
      lost();
    };
    type(session, "red ink");
    await pass(TIMES.quiet + 100);
    expect(said(onDrive())).toBe("red ink");
    drive.outside("p1", saying("red inks"));
  };
  const unreadable = (times: number) => {
    let left = times;
    drive.onCall = (operation) => {
      if (operation !== "files.versions" || left === 0) return;
      left -= 1;
      lost();
    };
  };

  it("F3: a history that cannot be read is asked for again, and nothing is sent meanwhile", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(100);
    await landed(session);
    // The page asks twice in one look.
    unreadable(2);
    const puts = drive.count("files.put");
    await session.retry();
    expect(device.disk.work).toBe(1);
    expect(session.state.save).not.toBe("saved");
    expect(drive.count("files.put")).toBe(puts);
    await pass(TIMES.look * 2);
    expect(said(onDrive())).toBe("red inks");
    expect(said(session.model.text)).toBe("red inks");
    expect(session.state.save).toBe("saved");
    expect(device.disk.work).toBe(0);
  });

  it("F3: nor by who opens the page anew", async () => {
    drive.knowsLive = false;
    await landed(await window.open());
    device.kill();
    unreadable(1);
    const again = await reopened();
    expect(said(again.model.text)).toBe("red ink");
    await pass(TIMES.look * 2);
    expect(said(onDrive())).toBe("red inks");
    expect(said(again.model.text)).toBe("red inks");
    expect(device.disk.work).toBe(0);
  });

  it("F3: one that stays unreadable is said, and still nothing is guessed", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(100);
    await landed(session);
    unreadable(Number.POSITIVE_INFINITY);
    await pass(TIMES.look * 8);
    expect(session.state).toMatchObject({ save: "failed", notice: "failed" });
    expect(said(onDrive())).toBe("red inks");
    expect(device.disk.work).toBe(1);
    drive.onCall = null;
    await session.retry();
    await pass(TIMES.look);
    expect(session.state).toMatchObject({ save: "saved", notice: null });
    expect(said(session.model.text)).toBe("red inks");
  });

  it("F3: strokes do not wait for it, they are known by their ids", async () => {
    drive.knowsLive = false;
    const session = await window.open();
    await pass(100);
    drive.onAnswer = (operation) => {
      if (operation !== "files.put") return;
      drive.onAnswer = null;
      lost();
    };
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    drive.outside("p1", saying("red inks", "mine"));
    unreadable(Number.POSITIVE_INFINITY);
    write(session, "more");
    await pass(TIMES.look * 2);
    expect(onDrive().split(` id="${pid("mine")}"`)).toHaveLength(2);
    expect(onDrive()).toContain(stroke("more"));
  });

  it("F4: a core that calls a page saved whose file has not moved empties no journal", async () => {
    const { client } = window;
    const call = client.call as (operation: string, input: unknown) => Promise<unknown>;
    let claims = true;
    const older = {
      ...client,
      call: async (operation: string, input: unknown) => {
        if (operation !== "files.live_checkpoint" || !claims) return call(operation, input);
        const row = drive.live.get("p1");
        const about = { merged_outside: false, dirty: false, no_eligible_writer: false };
        return {
          ...about,
          checkpointed: true,
          text: row?.text,
          base_revision: "1",
          doc_version: 1,
        };
      },
    } as unknown as typeof client;
    const session = await window.open("p1", { client: older });
    await pass(1_000);
    write(session, "mine");
    await pass(TIMES.file + TIMES.look * 2);
    expect(onDrive()).not.toContain(stroke("mine"));
    expect(device.disk.work).toBe(1);
    // What the file shows is evidence, whatever is claimed.
    claims = false;
    await pass(TIMES.file + TIMES.look * 2);
    expect(onDrive()).toContain(stroke("mine"));
    expect(device.disk.work).toBe(0);
  });

  it.each([
    false,
    true,
  ])("F16: windows that were open before either wrote stand in the order they wrote in (clock set back: %s)", async (back) => {
    drive.offline = true;
    const [one, two] = [window, await device.window()];
    const [first, second] = [await one.open(), await two.open()];
    type(first, "red print");
    await pass(50);
    if (back) vi.setSystemTime(Date.now() - 60_000);
    type(second, "red book");
    await pass(50);
    // Written whole again, a journal keeps its place.
    write(first, "mine");
    await pass(50);
    const orders = device.disk.kept.map(({ head }) => head.order);
    expect([...orders].sort()).toEqual([1, 2]);
    device.kill();
    expect(said((await reopened()).model.text)).toBe("red book print");
  });
});
