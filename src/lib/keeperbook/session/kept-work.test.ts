/**
 * What the second review found (KB/AD-9, KB/AD-11; INV-1, INV-2): each case lost work, or said that it was safe, before
 * the journal decided it. The numbers are the review's.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { parsePage } from "../format";
import { type FakeDrive, TARGET } from "./fake-drive";
import { type FollowLink, type Link, OFFLINE_AFTER_MS } from "./link";
import { pageFiles } from "./page-files";
import { band, page, pid, stroke, words } from "./page-fixture";
import { LIVE_MAX_BYTES, TIMES } from "./page-session";
import { lampWords } from "./sentences";
import { Device, pass, type Window, write } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const PATH = `${FOLDER}/One.page.html`;
const first = page([band("b1", stroke("s1")), band("b2")]);
const having = (text: string, ...ids: string[]) =>
  text.replace("</section>", () => `${ids.map((id) => stroke(id)).join("\n")}\n</section>`);

let device: Device;
let drive: FakeDrive;
let window: Window;
const onDrive = (id = "p1") => drive.files.get(id)?.text ?? "";
const liveText = () => drive.live.get("p1")?.text ?? "";
const paths = () => [...drive.files.values()].map((file) => file.path).sort();
const base64 = (text: string) => btoa(String.fromCharCode(...new TextEncoder().encode(text)));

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

describe("this device", () => {
  it("1: two offline windows both find their strokes again", async () => {
    drive.offline = true;
    const other = await device.window();
    write(await window.open(), "mine");
    write(await other.open(), "yours");
    await pass(100);
    device.kill();
    const again = await (await device.window()).open();
    expect(again.model.text).toContain(stroke("mine"));
    expect(again.model.text).toContain(stroke("yours"));
  });

  it("2: says saved here only of what a crash right then would leave", async () => {
    drive.offline = true;
    device.disk.slowMs = 30;
    const session = await window.open();
    await pass(100);
    expect(session.state.save).toBe("offline");
    write(session, "one");
    expect(session.state.save).toBe("saving");
    await pass(29);
    expect(session.state.save).toBe("saving");
    await pass(40);
    expect(session.state.save).toBe("offline");
    device.kill();
    device.disk.slowMs = 0;
    expect((await (await device.window()).open()).model.text).toContain(stroke("one"));
  });

  it("tells keeper before it quits or locks whether all of it is kept, and writes what was refused before", async () => {
    drive.offline = true;
    expect(await window.asked()).toBe(true);
    const session = await window.open();
    await pass(100);
    expect(await window.asked()).toBe(true);
    const [none, one] = [0, 1].map((files) => ({ files, drafts: 0 }));
    expect(window.counted()).toEqual(none);
    device.disk.slowMs = 30;
    write(session, "slow");
    // Also while the disk writes it.
    expect(window.counted()).toEqual(one);
    const answer = window.asked();
    let told = false;
    void answer.then(() => {
      told = true;
    });
    await pass(29);
    expect(told).toBe(false);
    await pass(40);
    expect(await answer).toBe(true);
    // It waits for the drive, and is safe here.
    expect(window.counted()).toEqual(none);
    device.disk.slowMs = 0;
    device.disk.broken = true;
    write(session, "refused");
    await pass(1);
    expect(await window.asked()).toBe(false);
    expect(window.counted()).toEqual(one);
    device.disk.broken = false;
    expect(await window.asked()).toBe(true);
    expect(window.counted()).toEqual(none);
    device.kill();
    const again = await (await device.window()).open();
    expect(again.model.text).toContain(stroke("slow"));
    expect(again.model.text).toContain(stroke("refused"));
  });

  it("tells keeper of every act, so that it asks again before it says that all is written", async () => {
    const { chatDraftRevision } = await import("@/lib/draft-writes");
    const session = await window.open();
    await pass(100);
    const before = chatDraftRevision();
    write(session, "one");
    expect(chatDraftRevision()).toBeGreaterThan(before);
  });

  it("tells keeper so while the hand has something, and keeps what it puts down late", async () => {
    drive.offline = true;
    const session = await window.open();
    await pass(100);
    const { inHand } = await import("../in-hand");
    let put = (_kept: boolean) => {};
    const gone = inHand(
      () => new Promise<boolean>((resolve) => (put = resolve)),
      () => [],
    );
    const answer = window.asked();
    await pass(50);
    // The picture is there, and its page was written before it came.
    write(session, "picture");
    put(true);
    expect(await answer).toBe(true);
    const refused = window.asked();
    put(false);
    expect(await refused).toBe(false);
    gone();
    expect(await window.asked()).toBe(true);
    device.kill();
    expect((await (await device.window()).open()).model.text).toContain(stroke("picture"));
  });

  it("says offline of a page that was opened with its work in this device's queue already", async () => {
    // Without a live service nothing that is asked of the drive tells of the connection then: the link itself does.
    drive.knowsLive = false;
    let tell: (linked: boolean | null) => void = () => {};
    const stopped = vi.fn();
    const follow: FollowLink = (told) => {
      tell = (linked) => told(() => linked);
      tell(!drive.offline);
      return stopped;
    };
    const first = await window.open("p1", { follow });
    await pass(100);
    drive.offline = true;
    tell(false);
    write(first, "s2");
    await pass(4000);
    expect(first.state.save).toBe("offline");
    void first.close();
    await pass(2000);
    expect(stopped).toHaveBeenCalledTimes(1);
    const again = await window.open("p1", { follow });
    await pass(4000);
    expect([again.state.save, again.state.notice]).toEqual(["offline", null]);
    // Nobody knows: then it says what it knows by itself, and never that it is offline.
    tell(null);
    expect(again.state.save).not.toBe("offline");
    tell(false);
    await pass(3_100);
    drive.back();
    tell(true);
    await pass(3000);
    expect(onDrive()).toContain(stroke("s2"));
    expect(again.state.save).toBe("saved");
  });

  it("says that it is saved here, and never offline, while the drive is still being read", async () => {
    // The core has no answer for the page either: its own words for that are the ones of a lost connection.
    drive.offline = true;
    let tell: (linked: Link) => void = () => {};
    const follow: FollowLink = (told) => {
      tell = (linked) => told(() => linked);
      tell("reading");
      return () => {};
    };
    const session = await window.open("p1", { follow });
    write(session, "s2");
    await pass(20_000);
    expect(session.state).toMatchObject({ save: "offline", waits: true, notice: null });
    expect(lampWords(session.state)).toBe("Saved on this device");
    // Now the server is silent, and then it answers again.
    tell(false);
    await pass(OFFLINE_AFTER_MS + 100);
    expect(lampWords(session.state)).toBe("Offline · Saved on this device");
    tell("reading");
    expect(lampWords(session.state)).toBe("Saved on this device");
    drive.back();
    tell(true);
    await pass(5_000);
    expect(session.state.save).toBe("saved");
    expect(liveText() + onDrive()).toContain(stroke("s2"));
  });

  it("does not say that it saves for as long as no server is asked", async () => {
    drive.knowsLive = false;
    const session = await window.open("p1", {
      follow: (told) => {
        told(() => "apart");
        return () => {};
      },
    });
    await pass(100);
    drive.offline = true;
    write(session, "s2");
    await pass(4_000);
    expect(lampWords(session.state)).toBe("Saved on this device");
  });

  it("says nothing of a start or of a moment without the link, and offline once that lasts", async () => {
    drive.knowsLive = false;
    let tell: (linked: boolean) => void = () => {};
    const follow: FollowLink = (told) => {
      tell = (linked) => told(() => linked);
      tell(false);
      return () => {};
    };
    const session = await window.open("p1", { follow });
    await pass(2_000);
    expect(session.state.save).not.toBe("offline");
    tell(true);
    await pass(5_000);
    expect(session.state.save).not.toBe("offline");
    // Told again and again while it lasts: the first word counts.
    tell(false);
    await pass(2_000);
    tell(false);
    await pass(1_100);
    expect(session.state.save).toBe("offline");
    tell(true);
    expect(session.state.save).not.toBe("offline");
    // Closed before the span is over, it says nothing more.
    tell(false);
    void session.close();
    await pass(5_000);
  });

  it("12: found again over an older file, what the live page had already stays", async () => {
    const session = await window.open();
    await pass(0);
    drive.liveEdit("p1", having(liveText(), "early"));
    write(session, "mine1");
    await pass(3_000);
    expect(session.state).toMatchObject({ live: true, save: "saved" });
    drive.offline = true;
    drive.follow("p1");
    write(session, "late");
    await pass(100);
    device.kill();
    // The live text was never saved to the file.
    expect(onDrive()).toBe(first);
    const again = await (await device.window()).open();
    for (const id of ["s1", "early", "mine1", "late"]) {
      expect(again.model.text, id).toContain(stroke(id));
    }
  });

  it("13: what was queued and what came after are each there once, and an undone stroke stays undone", async () => {
    drive.knowsLive = false;
    drive.outside("p1", page([band("b1", words("t1", "red"))]));
    drive.offline = true;
    const session = await window.open();
    session.model.apply({ kind: "text", id: pid("t1"), html: "red ink" });
    write(session, "undone");
    await pass(TIMES.quiet + 100);
    expect(drive.waiting).toBe(1);
    session.model.undo();
    session.model.apply({ kind: "text", id: pid("t1"), html: "red ink pen" });
    await pass(100);
    device.kill();
    drive.back();
    expect(onDrive()).toContain("red ink<");
    const again = await (await device.window()).open();
    await pass(TIMES.look * 2);
    expect(again.model.text).toContain("red ink pen<");
    expect(onDrive()).toBe(again.model.text);
    expect(onDrive()).not.toContain(pid("undone"));
    expect(device.disk.work).toBe(0);
  });

  it("17: a new entry id loses nothing where the disk fails just then", async () => {
    const shelf = window.shelf();
    const [book] = await shelf.notebooks({ ...TARGET, drive: "main" });
    // Nothing of the page is given away before the disk is broken.
    const refuse = (operation: string) => {
      if (operation === "files.put") throw { code: "UNAVAILABLE", reason: "offline", message: "" };
    };
    drive.onCall = refuse;
    const made = await shelf.createPage({ ...TARGET, drive: "main" }, book);
    const session = await shelf.open(made);
    write(session as never, "mine", session.model.doc.bands[0].id);
    await pass(500);
    expect(device.disk.elements).toEqual([pid("mine")]);
    device.disk.broken = true;
    drive.offline = true;
    drive.onCall = null;
    await pass(TIMES.look * 2);
    // The page has its entry now. What the disk has is still what it had.
    expect(drive.waiting).toBe(1);
    expect(device.disk.elements).toEqual([pid("mine")]);
    device.disk.broken = false;
    await pass(TIMES.look + 100);
    device.kill();
    expect([...device.disk.headsKept.values()].map((one) => one.entryId)).toEqual([
      expect.stringMatching(/^queued-/),
    ]);
    expect(device.disk.elements).toEqual([pid("mine")]);
  });

  it("18: a page that neither drive nor device took does not end with its window's view", async () => {
    drive.offline = true;
    const session = await window.open();
    await pass(0);
    device.disk.broken = true;
    write(session, "mine");
    await pass(100);
    expect(session.state).toMatchObject({ save: "failed", notice: "device_failed" });
    void session.close();
    await pass(60_000);
    const shelf = window.shelf();
    expect((await shelf.pages({ ...TARGET, drive: "main" }, null))[0]).toMatchObject({
      id: "p1",
      state: "unsaved",
    });
    const again = await window.open();
    expect(again.model.text).toContain(stroke("mine"));
    void again.close();
    // Once somebody takes it, it is over.
    device.disk.broken = false;
    await pass(60_000);
    expect(device.disk.elements).toEqual([pid("mine")]);
    drive.back();
    expect((await window.open()).model.text).toContain(stroke("mine"));
  });

  it("a window may go only when all of it is on the disk or with the others", async () => {
    const { mayGo } = await import("./open-page");
    drive.offline = true;
    const session = await window.open();
    await pass(0);
    expect(mayGo()).toBe(true);
    device.disk.broken = true;
    write(session, "mine");
    await pass(10);
    expect(mayGo()).toBe(false);
    device.disk.broken = false;
    await session.retry();
    await pass(10);
    expect(mayGo()).toBe(true);
  });

  it("19: another account sees and sends nothing of it, the same one finds it again", async () => {
    // Killed before this device's core had any of it.
    drive.onCall = (operation) => {
      if (operation === "files.put") throw { code: "UNAVAILABLE", reason: "offline", message: "" };
    };
    drive.offline = true;
    write(await window.open(), "mine");
    await pass(100);
    device.kill();
    drive.onCall = null;
    drive.back();
    for (const principal of ["you", null]) {
      device.principal = principal;
      const theirs = await device.window();
      theirs.sender();
      await pass(60_000);
      expect(onDrive() + liveText()).not.toContain(pid("mine"));
      if (principal === null) {
        await expect(theirs.open()).rejects.toMatchObject({ kind: "not_held" });
        expect(await theirs.shelf().drives()).toEqual([]);
        expect((await theirs.shelf().pages({ ...TARGET, drive: "main" }, null))[0].state).toBe(
          "saved",
        );
      } else expect((await theirs.open()).model.text).not.toContain(pid("mine"));
      device.kill();
    }
    device.principal = "me";
    expect((await (await device.window()).open()).model.text).toContain(stroke("mine"));
  });

  it("25: opened again while it closes, nobody waits for the end that does not come", async () => {
    const session = await window.open();
    await pass(0);
    let left = false;
    void session.close().then(() => {
      left = true;
    });
    await pass(100);
    const again = await window.open();
    await pass(1_000);
    expect(left).toBe(true);
    expect(again.model).toBe(session.model);
  });
});

describe("an ordinary save", () => {
  beforeEach(() => {
    drive.knowsLive = false;
  });

  it("3: never goes over a version it has not read", async () => {
    const session = await window.open();
    await pass(0);
    write(session, "mine");
    // Between the last look and the put.
    drive.onCall = (operation) => {
      if (operation !== "files.put") return;
      drive.onCall = null;
      drive.outside("p1", having(first, "theirs"));
    };
    await pass(TIMES.quiet + 1_000);
    expect(onDrive()).toContain(stroke("theirs"));
    expect(onDrive()).toContain(stroke("mine"));
    expect(session.state.save).toBe("saved");
  });

  it("3: an older core, which would write over whatever is there, is given nothing", async () => {
    drive.relies = false;
    const session = await window.open();
    await pass(0);
    write(session, "mine");
    drive.onCall = (operation, input) => {
      if (operation === "files.put" && !("expected_revision" in input)) {
        drive.outside("p1", having(first, "theirs"));
      }
      if (operation === "files.versions") throw { code: "UNAVAILABLE", reason: "offline" };
    };
    await pass(TIMES.quiet + 1_000);
    expect(onDrive()).toBe(first);
    expect(session.state).toMatchObject({ save: "failed", notice: "outdated" });
    expect(device.disk.elements).toEqual([pid("mine")]);
    // The app was brought up to date: the same work goes.
    drive.onCall = null;
    drive.relies = true;
    await session.retry();
    await pass(TIMES.quiet + 1_000);
    expect(onDrive()).toContain(stroke("mine"));
    expect(session.state).toMatchObject({ save: "saved", notice: null });
  });

  it("4: a new page never replaces a file that came just then", async () => {
    const shelf = window.shelf();
    const place = { ...TARGET, drive: "main" };
    drive.onCall = (operation) => {
      if (operation !== "files.put") return;
      drive.onCall = null;
      drive.file("t1", `${FOLDER}/STRASSE.page.html`, page([band("theirs", stroke("t"))]));
    };
    const [book] = await shelf.notebooks(place);
    const made = await shelf.createPage(place, book, "dots", "Straße");
    await pass(5_000);
    expect(onDrive("t1")).toContain(stroke("t"));
    expect(onDrive("t1")).not.toContain(made.title);
    expect(paths()).toEqual([PATH, `${FOLDER}/STRASSE.page.html`, `${FOLDER}/Straße 2.page.html`]);
  });

  it("4: with an older core a new page waits on this device", async () => {
    drive.relies = false;
    const shelf = window.shelf();
    const place = { ...TARGET, drive: "main" };
    drive.onCall = (operation, input) => {
      if (operation === "files.put" && input.create !== true) {
        drive.file("t1", String(input.path), page([band("theirs", stroke("t"))]));
      }
      if (operation === "files.versions") throw { code: "UNAVAILABLE", reason: "offline" };
    };
    const [book] = await shelf.notebooks(place);
    await shelf.createPage(place, book, "dots", "New");
    await pass(5_000);
    expect(paths()).toEqual([PATH]);
    expect(device.disk.kept.map(({ head }) => head.unborn)).toEqual([true]);
  });

  it("5: a conflict copy somebody wrote in stays", async () => {
    drive.offline = true;
    const session = await window.open();
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    drive.outside("p1", having(first, "theirs"));
    drive.back();
    const copy = [...drive.files.values()].find(({ path }) => path.includes("sync-conflict"));
    if (copy === undefined) throw new Error("no copy");
    drive.outside(copy.id, having(copy.text, "fresh"));
    await pass(TIMES.look * 3);
    expect(onDrive()).toContain(stroke("mine"));
    expect(session.state.save).toBe("saved");
    expect(onDrive(copy.id)).toContain(stroke("fresh"));
  });

  it("5: nor does it go when somebody writes in it between the look and the delete", async () => {
    drive.offline = true;
    const session = await window.open();
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    drive.outside("p1", having(first, "theirs"));
    drive.back();
    const copy = [...drive.files.values()].find(({ path }) => path.includes("sync-conflict"));
    if (copy === undefined) throw new Error("no copy");
    drive.onCall = (operation) => {
      if (operation === "files.delete") drive.outside(copy.id, having(copy.text, "fresh"));
    };
    await pass(TIMES.look * 3);
    expect(drive.count("files.delete")).toBe(1);
    expect(onDrive(copy.id)).toContain(stroke("fresh"));
  });

  it.each(["sent", "proposed"] as const)("6: `%s` is not saved", async (outcome) => {
    const session = await window.open();
    await pass(0);
    drive.answers = outcome;
    write(session, "mine");
    await pass(TIMES.quiet + 100);
    expect(session.state.save).not.toBe("saved");
    expect(device.disk.elements).toEqual([pid("mine")]);
    await pass(TIMES.look * 4);
    expect(session.state.save).not.toBe("saved");
    expect(device.disk.elements).toEqual([pid("mine")]);
    // Asked for once: a person who decides about it is not asked again.
    if (outcome === "proposed") {
      expect(drive.calls.filter(({ operation }) => operation === "files.put")).toHaveLength(1);
      drive.outside("p1", session.model.text);
    } else drive.letGo();
    await pass(TIMES.look * 2);
    expect(session.state.save).toBe("saved");
    expect(device.disk.work).toBe(0);
  });

  it("14: two strokes stay two, whatever else is called an id", async () => {
    const twin = (name: string) => stroke(name).replace("<svg id=", `<svg data-id="same" id=`);
    drive.outside("p1", page([band("b1", twin("a1"), twin("a2"))]));
    const session = await window.open();
    await pass(0);
    write(session, "mine");
    drive.outside("p1", page([band("b1", twin("a1"), twin("a2"), stroke("theirs"))]));
    await pass(TIMES.quiet + 100);
    expect([...parsePage(onDrive()).elements.keys()].sort()).toEqual(
      ["a1", "a2", "mine", "theirs"].map(pid).sort(),
    );
  });

  it("15: a box that stands on two lines keeps the words of both", async () => {
    const twice = [words("t1", "one two", 1), words("t1", "one three", 2)];
    const text = (...more: string[]) => page([band("b1", ...twice, ...more)]);
    const said = (of: string) => {
      const box = parsePage(of).elements.get(pid("t1"));
      return box?.type === "text" ? box.html : "";
    };
    drive.outside("p1", text());
    const before = said(text());
    expect(before).not.toBe("one three");
    const session = await window.open();
    await pass(0);
    write(session, "mine");
    drive.outside("p1", text(stroke("theirs")));
    await pass(TIMES.quiet + 100);
    expect(onDrive()).toContain(stroke("mine"));
    expect(onDrive()).toContain(stroke("theirs"));
    expect(said(onDrive())).toBe(before);
  });

  it("22: a page somebody moved is renamed where it lies, and finds its pictures there", async () => {
    const session = await window.open();
    await pass(0);
    drive.folders.add("wiki/notebooks/Else");
    const file = drive.files.get("p1");
    if (file !== undefined) file.path = "wiki/notebooks/Else/One.page.html";
    await session.rename("Two.page.html", "Two", { title: null, file: "One.page.html" });
    expect(paths()).toEqual(["wiki/notebooks/Else/Two.page.html"]);
    URL.createObjectURL = () => "blob:1";
    URL.revokeObjectURL = () => {};
    await pass(TIMES.quiet + 100);
    if (file !== undefined) file.path = `${FOLDER}/Two.page.html`;
    drive.folders.add(`${FOLDER}/assets`);
    drive.file("pic", `${FOLDER}/assets/a.png`, "bytes");
    expect(await session.imageUrl("assets/a.png")).toContain("pic");
  });

  it("23: work of a deleted page is on the shelf, where the page was, and can be copied", async () => {
    drive.offline = true;
    write(await window.open(), "mine");
    await pass(100);
    device.kill();
    drive.offline = false;
    drive.files.delete("p1");
    const next = await device.window();
    const shelf = next.shelf();
    const place = { ...TARGET, drive: "main" };
    const [kept] = await shelf.pages(place, null);
    expect(kept).toMatchObject({ id: "p1", title: "One", path: PATH, state: "unsaved" });
    const session = await shelf.open(kept);
    expect(session.state.notice).toBe("deleted");
    expect(session.model.text).toContain(stroke("mine"));
    const copy = await shelf.saveCopy(session, place, "One");
    await pass(5_000);
    expect(copy?.notebook?.name).toBe("Work");
    expect([...drive.files.values()].map(({ text }) => text).join()).toContain(stroke("mine"));
    // Thrown away on purpose it is gone.
    await shelf.remove(kept);
    expect((await shelf.pages(place, null)).map(({ id }) => id)).not.toContain("p1");
  });
});

describe("a live page", () => {
  it("7: a flush that fails, or leaves work waiting, saves nothing", async () => {
    const session = await window.open();
    await pass(0);
    const unanswered = () => {
      throw { code: "UNAVAILABLE", reason: "offline", message: "", retryable: true };
    };
    drive.onCall = (operation) => {
      if (operation === "files.live_checkpoint") unanswered();
    };
    drive.outboxLag = 1_000;
    write(session, "mine");
    await pass(TIMES.look);
    expect(session.state.save).toBe("saving");
    expect(device.disk.elements).toEqual([pid("mine")]);
    drive.outboxLag = 0;
    drive.onCall = (operation, input) => {
      const { splices } = input as { splices?: unknown[] };
      if (operation === "files.live_edit" && splices?.length === 0) unanswered();
      if (operation === "files.live_checkpoint") unanswered();
    };
    await pass(TIMES.look);
    expect(session.state.save).toBe("saving");
    expect(device.disk.elements).toEqual([pid("mine")]);
    drive.onCall = null;
    await pass(TIMES.look);
    expect(session.state.save).toBe("saved");
    expect(device.disk.work).toBe(0);
  });

  it("8: somebody else's writing says nothing of mine", async () => {
    const session = await window.open();
    await pass(0);
    drive.outboxLag = 1_000;
    write(session, "mine");
    await pass(1_000);
    drive.liveEdit("p1", having(liveText(), "theirs"), { outbox_pending: 1 });
    await pass(100);
    expect(session.model.text).toContain(stroke("theirs"));
    expect(session.state.save).toBe("saving");
    expect(device.disk.elements).toEqual([pid("mine")]);
  });

  it("9: another window's edits say nothing of mine, whatever their numbers", async () => {
    const other = await device.window();
    const [mine, yours] = [await window.open(), await other.open()];
    await pass(0);
    // Mine is on its way and gets no answer; the other's arrives with a high number.
    const release = drive.hold("files.live_edit");
    write(mine, "mine");
    await pass(300);
    release();
    drive.onCall = (operation, input) => {
      if (operation === "files.live_edit" && String(input.writer).length > 0) {
        drive.onCall = null;
        drive.follow("p1", { last_applied_edit_id: 9_999, text: liveText() });
      }
    };
    for (const id of ["y1", "y2", "y3"]) write(yours, id);
    await pass(3_000);
    for (const session of [mine, yours]) {
      for (const id of ["mine", "y1", "y2", "y3"]) {
        expect(session.model.text, id).toContain(stroke(id));
        expect(liveText().split(stroke(id)), id).toHaveLength(2);
      }
      expect(session.state.save).toBe("saved");
    }
    await pass(TIMES.file + TIMES.look);
    expect(device.disk.work).toBe(0);
  });

  it("9: a writer the core does not name has not arrived; the saved file proves it", async () => {
    const session = await window.open();
    await pass(0);
    drive.knowsWriters = true;
    drive.forgetsWriters = true;
    write(session, "mine");
    await pass(3_000);
    expect(session.state.save).toBe("saving");
    await pass(TIMES.file + TIMES.look);
    expect(onDrive()).toContain(stroke("mine"));
    expect(session.state.save).toBe("saved");
  });

  it("10: an answer to a join from before a save brings nothing back and takes nothing away", async () => {
    // Too full to be live at first, so that the page saves by itself.
    drive.liveStatus = "too_large";
    const session = await window.open();
    await pass(0);
    drive.liveStatus = null;
    const release = drive.hold("files.live_join");
    await pass(TIMES.look);
    expect(drive.count("files.live_join")).toBe(2);
    write(session, "mine");
    session.model.apply({ kind: "remove", ids: [pid("s1")] });
    await pass(TIMES.quiet + 100);
    expect(onDrive()).toContain(stroke("mine"));
    release();
    await pass(1_000);
    expect(session.model.text).toContain(stroke("mine"));
    expect(session.model.text).not.toContain(pid("s1"));
    expect(session.state).toMatchObject({ live: true, save: "saved" });
    expect(liveText()).toBe(session.model.text);
  });

  it("11: falling back to the file keeps the words a peer typed", async () => {
    const start = page([band("b1", words("t1", "red"))]);
    drive.outside("p1", start);
    drive.liveMax = start.length + stroke("crossing").length;
    const session = await window.open();
    await pass(0);
    // Saved by somebody without live files. Letters raise no revision: both boxes look alike old.
    drive.outside("p1", start.replace("red<", "red peer<"));
    write(session, "crossing");
    await pass(TIMES.quiet + 1_000);
    expect(session.state.live).toBe(false);
    expect(onDrive()).toContain("red peer<");
    expect(onDrive()).toContain(stroke("crossing"));
  });

  it("20: a reader reads, with no live file to read along in too", async () => {
    drive.liveStatus = "read_only";
    const session = await window.open();
    await pass(0);
    expect(session.state).toMatchObject({ writable: false, live: false, save: "read_only" });
    expect(write(session, "no")).toEqual([]);
    await pass(TIMES.look);
    expect(drive.count("files.put")).toBe(0);
  });

  it("20: what the place says of writing there counts", async () => {
    const session = await window.open("p1", { readOnly: true });
    await pass(0);
    expect(session.state).toMatchObject({ writable: false, save: "read_only" });
    expect(write(session, "no")).toEqual([]);
  });

  it("20: whether one may write is each opening's own, though the page is one", async () => {
    const writer = await window.open();
    const reader = await window.open("p1", { readOnly: true });
    await pass(0);
    expect(reader.state).toMatchObject({ writable: false, save: "read_only", notice: null });
    expect(write(reader, "no")).toEqual([]);
    expect(reader.model.keep?.({ kind: "remove", ids: [pid("s1")] }) ?? []).toEqual([]);
    expect(reader.model.undo()).toEqual([]);
    const seen = { title: null, file: "One.page.html" };
    await expect(reader.rename("Two.page.html", "Two", seen)).rejects.toMatchObject({
      kind: "forbidden",
    });
    await expect(reader.addImage(new Blob(["x"]), "x")).rejects.toMatchObject({
      kind: "forbidden",
    });
    await expect(reader.discard()).rejects.toMatchObject({ kind: "forbidden" });
    // What is written beside it is seen there, and stays writable.
    const heard: boolean[] = [];
    reader.subscribe(({ writable }) => heard.push(writable));
    expect(writer.state.writable).toBe(true);
    write(writer, "yes");
    await pass(TIMES.quiet + 1_000);
    expect(reader.model.text).toContain(stroke("yes"));
    expect(reader.model.canUndo).toBe(false);
    expect(heard.every((writable) => !writable)).toBe(true);
    expect(paths()).toEqual([PATH]);
  });

  it("20: opened to read first, whoever may write writes", async () => {
    const reader = await window.open("p1", { readOnly: true });
    await pass(0);
    const writer = await window.open();
    await pass(0);
    expect(writer.state.writable).toBe(true);
    write(writer, "yes");
    await pass(TIMES.quiet + 1_000);
    expect(liveText()).toContain(stroke("yes"));
    expect(reader.state).toMatchObject({ writable: false, save: "read_only" });
  });

  it("24: a page that is small enough again is live again", async () => {
    const filler = "x".repeat(LIVE_MAX_BYTES - first.length - 200);
    drive.outside("p1", page([band("b1", stroke("s1"), words("t1", filler))]));
    const session = await window.open();
    await pass(0);
    expect(session.state.live).toBe(true);
    for (const id of ["m1", "m2", "m3"]) write(session, id);
    await pass(TIMES.quiet + 2_000);
    expect(session.state).toMatchObject({ live: false, notice: "full" });
    session.model.apply({ kind: "remove", ids: [pid("t1")] });
    await pass(TIMES.quiet + 1_000);
    expect(session.state).toMatchObject({ live: true, save: "saved", notice: null });
    for (const id of ["m1", "m2", "m3"]) expect(liveText()).toContain(stroke(id));
  });

  it("an edit whose answer is lost is neither lost nor there twice", async () => {
    const session = await window.open();
    await pass(0);
    let lost = false;
    drive.onAnswer = (operation, input) => {
      const { splices } = input as { splices?: unknown[] };
      if (operation !== "files.live_edit" || splices?.length === 0 || lost) return;
      lost = true;
      throw { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
    };
    write(session, "mine");
    await pass(3_000);
    expect(lost).toBe(true);
    expect(liveText().split(stroke("mine"))).toHaveLength(2);
    expect(session.state).toMatchObject({ live: true, save: "saved" });
    await pass(TIMES.file + TIMES.look);
    expect(device.disk.work).toBe(0);
  });
});

describe("what the real server and a tablet showed", () => {
  const checkpoints = () => drive.count("files.live_checkpoint");

  it("a live text that never gets to the file any more is left, and nobody's work is lost", async () => {
    const start = page([band("b1", stroke("s1")), band("b2")]);
    drive.outside("p1", start);
    const other = device.twin();
    drive.liveMax = start.length + 2 * stroke("x").length + 10;
    other.drive.liveMax = drive.liveMax;
    const [ann, ben] = [await window.open(), await (await other.window()).open()];
    await pass(0);
    write(ann, "ann1");
    await pass(1_000);
    // Ben's act passes the limit: he goes on alone, with everybody's work in the file before his.
    write(ben, "ben1");
    write(ben, "ben2");
    await pass(2_000);
    expect(ben.state.live).toBe(false);
    for (const id of ["ann1", "ben1", "ben2"]) expect(onDrive(), id).toContain(stroke(id));
    // Ann is still on the live text, which cannot take that in and is never saved again.
    write(ann, "ann2");
    await pass(1_000);
    expect(liveText()).toContain(stroke("ann2"));
    expect(device.disk.elements).toContain(pid("ann2"));
    await pass(TIMES.look * 4);
    expect(ann.state).toMatchObject({ live: false, save: "saved" });
    for (const id of ["ann1", "ann2", "ben1", "ben2"]) {
      expect(onDrive(), id).toContain(stroke(id));
      expect(ann.model.text, id).toContain(stroke(id));
    }
    expect(device.disk.work).toBe(0);
    other.kill();
  });

  it("offline nothing of an open page is given to the queue, and coming back it goes live", async () => {
    const session = await window.open();
    await pass(0);
    drive.offline = true;
    drive.follow("p1");
    write(session, "mine");
    await pass(TIMES.look * 3);
    expect([drive.waiting, drive.count("files.put")]).toEqual([0, 0]);
    expect(session.state.save).toBe("offline");
    drive.back();
    await pass(TIMES.look);
    expect(liveText()).toContain(stroke("mine"));
    expect(drive.count("files.put")).toBe(0);
  });

  it("offline since the start: written on alone, live once the domain is bound", async () => {
    drive.liveStatus = "unavailable";
    const session = await window.open();
    await pass(0);
    write(session, "mine");
    await pass(TIMES.look * 2);
    expect(session.state).toMatchObject({ live: false, writable: true, save: "offline" });
    expect(device.disk.elements).toEqual([pid("mine")]);
    expect(drive.count("files.put")).toBe(0);
    drive.liveStatus = null;
    await pass(TIMES.look + 1_000);
    expect(session.state).toMatchObject({ live: true, save: "saved" });
    expect(liveText()).toContain(stroke("mine"));
  });

  it("hidden, it lets everything go at once; what is not gone yet the journal has", async () => {
    const session = await window.open();
    await pass(0);
    const release = drive.hold("files.live_edit");
    write(session, "mine");
    globalThis.window.dispatchEvent(new Event("pagehide"));
    await pass(0);
    const edits = drive.calls.filter(({ operation }) => operation === "files.live_edit");
    expect(edits).toHaveLength(1);
    expect(edits[0].input).toMatchObject({ flush: true });
    expect(device.disk.elements).toEqual([pid("mine")]);
    release();
  });

  it("closed by the server while nobody writes it rests, and is live again with the next stroke", async () => {
    const session = await window.open();
    await pass(0);
    drive.closeLive("p1");
    await pass(TIMES.look * 5);
    expect(drive.count("files.live_join")).toBe(1);
    expect(session.state).toMatchObject({ writable: true, notice: null, save: "saved" });
    write(session, "next");
    await pass(500);
    expect(session.state.live).toBe(true);
    expect(liveText()).toContain(stroke("next"));
  });

  it("resting it is live again when somebody else has written", async () => {
    const session = await window.open();
    await pass(0);
    drive.closeLive("p1");
    await pass(100);
    drive.outside("p1", having(first, "theirs"));
    await pass(TIMES.look + 100);
    expect(session.model.text).toContain(stroke("theirs"));
    expect(session.state.live).toBe(true);
  });

  it("a removal whose arrival nobody heard of is done again after a crash", async () => {
    const session = await window.open();
    await pass(0);
    drive.onAnswer = (operation) => {
      if (operation === "files.live_edit") {
        throw { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
      }
    };
    // The edit itself never got there.
    drive.onCall = drive.onAnswer;
    session.model.apply({ kind: "remove", ids: [pid("s1")] });
    await pass(300);
    device.kill();
    drive.onAnswer = null;
    drive.onCall = null;
    expect(liveText()).toContain(pid("s1"));
    const again = await (await device.window()).open();
    expect(again.model.text).not.toContain(pid("s1"));
    await pass(2_000);
    expect(liveText()).not.toContain(pid("s1"));
  });

  it("puts back whole what a merge of the server tore, and not what somebody erased", async () => {
    const session = await window.open();
    await pass(0);
    write(session, "mine");
    write(session, "erased");
    await pass(1_000);
    const line = stroke("mine");
    const torn = liveText()
      .replace(line, () => `${line.slice(0, 40)}${line.slice(70)}`)
      .replace(`${stroke("erased")}\n`, "");
    drive.liveEdit("p1", torn);
    await pass(1_000);
    expect(session.model.doc.elements.has(pid("mine"))).toBe(true);
    expect(session.model.doc.elements.has(pid("erased"))).toBe(false);
    expect(parsePage(liveText()).elements.get(pid("mine"))).toMatchObject({
      points: [0, 0, 12, 8, 21, 5],
    });
    await pass(TIMES.file + TIMES.look);
    expect(checkpoints()).toBeGreaterThan(0);
    expect(device.disk.work).toBe(0);
  });

  it("flush settles once this device has it, though nobody answers", async () => {
    const session = await window.open();
    await pass(0);
    drive.hold("files.live_edit");
    write(session, "mine");
    let settled = false;
    void session.flush().then(() => {
      settled = true;
    });
    await pass(10);
    expect(settled).toBe(true);
    expect(device.disk.elements).toEqual([pid("mine")]);
  });
});

describe("a picture (16)", () => {
  const PNG = new Blob([new Uint8Array(40).fill(7)], { type: "image/png" });
  const small = {
    pictureTools: {
      size: async () => ({ width: 4, height: 4, transparent: false }),
      encode: async (blob: Blob) => blob,
    },
  };
  const waits = () => device.disk.picturesKept.size;
  beforeEach(() => {
    drive.knowsLive = false;
    URL.createObjectURL = () => "blob:1";
    URL.revokeObjectURL = () => {};
  });

  it("waits here while this device's queue has it, and goes once its file is there", async () => {
    const session = await window.open("p1", small);
    await pass(0);
    drive.folders.add(`${FOLDER}/assets`);
    drive.answers = "sent";
    const src = await session.addImage(PNG, "a.png");
    await pass(TIMES.look * 2);
    expect(waits()).toBe(1);
    expect(session.state.save).not.toBe("saved");
    device.kill();
    expect(waits()).toBe(1);
    drive.answers = null;
    drive.letGo();
    const again = await (await device.window()).open("p1", small);
    await pass(TIMES.look);
    expect(waits()).toBe(0);
    expect(paths()).toContain(`${FOLDER}/${src}`);
    expect(again.state.save).toBe("saved");
  });

  it("stays here while another file has its name", async () => {
    const session = await window.open("p1", small);
    await pass(0);
    drive.folders.add(`${FOLDER}/assets`);
    drive.offline = true;
    const src = await session.addImage(PNG, "a.png");
    await pass(100);
    drive.offline = false;
    drive.file("other", `${FOLDER}/${src}`, "not these bytes");
    await pass(TIMES.look * 2);
    expect(onDrive("other")).toBe("not these bytes");
    expect(waits()).toBe(1);
    expect(await session.picture(src)).toMatchObject({ size: 40 });
  });
});

it("asks the core as it is asked: a version or a new file with every put", async () => {
  const files = pageFiles(drive.client, TARGET, drive.reads);
  const bytes = new TextEncoder().encode("x");
  await files.put({ entry: "p1", expected: "1" }, bytes);
  await files.put({ drive: "main", path: `${FOLDER}/New.page.html` }, bytes);
  const puts = drive.calls.filter(({ operation }) => operation === "files.put");
  expect(puts.map(({ input }) => input)).toEqual([
    { target: TARGET, entry: "p1", content: base64("x"), written: true, expected_revision: "1" },
    {
      target: TARGET,
      drive: "main",
      path: `${FOLDER}/New.page.html`,
      content: base64("x"),
      written: true,
      create: true,
    },
  ]);
});
