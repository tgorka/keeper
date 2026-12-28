/** A text box somebody else removed, on a page that is open live here (docs/keeperbook.md, "Changing a page"). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hasTraces, parsePage } from "../format";
import { plainWords } from "../sanitize";
import { BAND_HEIGHT, type PageModel, type TextElement } from "../types";
import type { FakeDrive } from "./fake-drive";
import { band, page, pid, stroke, words } from "./page-fixture";
import { TIMES } from "./page-session";
import { Device, pass, type Window } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const id = pid("t");

let device: Device;
let drive: FakeDrive;
let window: Window;
const liveText = () => drive.live.get("p1")?.text ?? "";
const boxOf = (text: string) => parsePage(text).elements.get(id) as TextElement | undefined;
/** Somebody else removes a box, and leaves its line without a word. */
const removes = (one: string) => {
  const line = new RegExp(`<div id="${one}" class="t"([^>]*)>.*</div>`);
  expect(liveText()).toMatch(line);
  drive.liveEdit("p1", liveText().replace(line, `<div id="${one}" class="u" data-r="2"$1></div>`));
};
beforeEach(async () => {
  vi.useFakeTimers();
  device = new Device();
  ({ drive } = device);
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  const text = page([band("b1", words("t", "Buy milk"), stroke("s1")), band("b2")]);
  drive.file("p1", `${FOLDER}/One.page.html`, text);
  window = await device.window();
});
afterEach(() => {
  device.kill();
  vi.useRealTimers();
});

describe("a box this person has moved to another row and written in", () => {
  /** A merge of the server tears its new line; in the old one stands what the move left there. */
  const tears = (begins = "Buy fresh") => {
    const torn = liveText().replace(new RegExp(`<div id="t0{9}\\.[^>]*>${begins}`), "");
    expect(torn).toContain(`<div id="${id}" class="u"></div>`);
    expect(torn).toMatch(/^[^<]*<\/div>$/m);
    drive.liveEdit("p1", torn);
  };
  const written = async (html = "Buy fresh milk") => {
    const session = await window.open();
    await pass(1_000);
    const box = session.model.doc.elements.get(id) as TextElement;
    const moved = { ...box, band: pid("b2"), html };
    session.model.apply({ kind: "replace", elements: [moved] });
    await pass(1_000);
    return session;
  };

  it("comes back whole when a merge tears it", async () => {
    const session = await written();
    tears();
    await pass(1_000);
    expect(boxOf(session.model.text)).toMatchObject({ html: "Buy fresh milk", band: pid("b2") });
    expect(boxOf(liveText())?.html).toBe("Buy fresh milk");
  });

  it("comes back whole when that happened while this device was away", async () => {
    await written();
    device.kill();
    tears();
    const again = await (await device.window()).open();
    await pass(2_000);
    expect(boxOf(again.model.text)).toMatchObject({ html: "Buy fresh milk", band: pid("b2") });
    expect(boxOf(liveText())?.html).toBe("Buy fresh milk");
  });

  /** Closed at that moment, and torn before it is opened again. */
  const reopened = async (begins?: string) => {
    device.kill();
    tears(begins);
    const again = await (await device.window()).open();
    await pass(2_000);
    expect(boxOf(liveText())).toEqual(boxOf(again.model.text));
    return boxOf(again.model.text);
  };

  it("comes back with what was typed last, each act by itself, and once", async () => {
    const session = await written();
    for (const html of ["Buy fresh milk t", "Buy fresh milk today"]) {
      session.model.apply({ kind: "text", id, html });
    }
    await pass(1_000);
    expect(await reopened()).toMatchObject({ html: "Buy fresh milk today", band: pid("b2") });
  });

  it.each([
    ["Buy", "Buy milk"],
    ["Buy", "Buy tea"],
    ["Buy oats", "Buy oats today"],
  ])("comes back as it was last, where others had made it %j and it was written on to %j", async (theirs, mine) => {
    const session = await written("Buy milk");
    drive.liveEdit("p1", liveText().replace(">Buy milk<", `>${theirs}<`));
    await pass(100);
    expect(boxOf(session.model.text)?.html).toBe(theirs);
    session.model.apply({ kind: "text", id, html: mine });
    await pass(1_000);
    expect(boxOf(liveText())?.html).toBe(mine);
    expect((await reopened("Buy"))?.html).toBe(mine);
  });

  it("has on top of that what had not been sent, once", async () => {
    const session = await written("Buy milk");
    drive.liveEdit("p1", liveText().replace(">Buy milk<", ">Buy oats<"));
    await pass(100);
    session.model.apply({ kind: "text", id, html: "Buy oats today" });
    await pass(1_000);
    drive.offline = true;
    session.model.apply({ kind: "text", id, html: "Buy oats today, please" });
    await pass(1_000);
    drive.offline = false;
    expect((await reopened("Buy"))?.html).toBe("Buy oats today, please");
  });
});

describe("a box that two windows wrote on without a connection, not knowing of each other", () => {
  /** What each of them does; then both are killed, and a merge tears the box they had. */
  const both = async (...does: ((model: PageModel, box: TextElement) => unknown)[]) => {
    const seats = [window, await device.window()];
    const sessions = [await seats[0].open(), await seats[1].open()];
    await pass(1_000);
    drive.offline = true;
    sessions.forEach(({ model }, at) => {
      does[at](model, model.doc.elements.get(id) as TextElement);
    });
    await pass(1_000);
    device.kill();
    drive.offline = false;
  };
  const tears = () => {
    const torn = liveText().replace(/<div id="t0{9}" class="t"[^>]*>Buy/, "");
    expect(torn).toMatch(/^ milk<\/div>$/m);
    drive.liveEdit("p1", torn);
  };
  const moves = (model: PageModel, box: TextElement) =>
    model.apply({ kind: "replace", elements: [{ ...box, band: pid("b2") }] });
  const types = (html: string) => (model: PageModel) => model.apply({ kind: "text", id, html });

  it.each([
    ["removed it", (model: PageModel) => model.apply({ kind: "remove", ids: [id] })],
    ["wrote in it", types("Buy fresh milk")],
  ])("stands where the one moved it, though the other %s", async (_, other) => {
    await both(moves, other);
    tears();
    const session = await (await device.window()).open();
    await pass(2_000);
    expect(boxOf(session.model.text)).toMatchObject({ band: pid("b2") });
    expect(boxOf(session.model.text)?.html).toContain("milk");
  });

  it("shows the words of both to who may only read by now, also when it is torn after that", async () => {
    await both(types("Buy milk today"), types("Buy fresh milk"));
    drive.role = "reader";
    const session = await (await device.window()).open();
    await pass(2_000);
    const said = () => boxOf(session.model.text)?.html.split(" ").sort();
    expect(said()).toEqual(["Buy", "fresh", "milk", "today"]);
    tears();
    await pass(1_000);
    expect(said()).toEqual(["Buy", "fresh", "milk", "today"]);
  });
});

describe("a box this person has just written in", () => {
  it("stays away when somebody removes it: what it leaves behind is no torn box", async () => {
    const session = await window.open();
    await pass(1_000);
    session.model.apply({ kind: "text", id, html: "Buy fresh milk" });
    await pass(1_000);
    expect(boxOf(liveText())?.html).toBe("Buy fresh milk");
    removes(id);
    await pass(1_000);
    expect(session.model.doc.elements.has(id)).toBe(false);
    await pass(TIMES.file + TIMES.look);
    expect(boxOf(liveText())).toBeUndefined();
    expect(boxOf(drive.files.get("p1")?.text ?? "")).toBeUndefined();
    expect(device.disk.work).toBe(0);
  });

  it("stays away when it was made here, and removed while this device was away", async () => {
    const session = await window.open();
    await pass(1_000);
    const box = session.model.doc.elements.get(id) as TextElement;
    const mine = { ...box, id: pid("mine"), html: "Call Ada" };
    session.model.apply({ kind: "add", elements: [mine] });
    await pass(TIMES.together + 5);
    expect(liveText()).toContain("Call Ada");
    device.kill();
    removes(mine.id);
    const again = await (await device.window()).open();
    await pass(2_000);
    for (const text of [again.model.text, liveText()]) {
      expect(parsePage(text).elements.has(mine.id)).toBe(false);
      expect(hasTraces(text, mine.id)).toBe(false);
    }
  });
});

describe("words typed into a box that somebody else removes", () => {
  const boxesOf = (text: string): TextElement[] =>
    [...parsePage(text).elements.values()].filter((one): one is TextElement => one.type === "text");
  const wordsOf = (text: string): string[] => boxesOf(text).map((one) => plainWords(one.html));
  const topOf = (text: string, box: TextElement): number => {
    const doc = parsePage(text);
    return doc.bands.findIndex((one) => one.id === box.band) * BAND_HEIGHT + box.y;
  };
  const openTwin = async (source: Device = device) => {
    const twin = source.twin();
    const session = await (await twin.window()).open();
    return { twin, session };
  };

  it("moves the loose letters into a new box in one change, and survives a kill at any point", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    removerDevice.drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(300);

    const callsBefore = drive.calls.length;
    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(300);
    removerDevice.drive.back();
    await pass(500);

    // One live_edit both cuts the loose letters and inserts the new box line.
    const takeInEdit = drive.calls
      .slice(callsBefore)
      .find(
        (call) =>
          call.operation === "files.live_edit" &&
          Array.isArray(call.input.splices) &&
          call.input.splices.some(
            (s: { insert?: string }) => typeof s.insert === "string" && s.insert.includes("left-"),
          ),
      );
    expect(takeInEdit).toBeDefined();
    const splices = takeInEdit?.input.splices as { from: number; to: number; insert: string }[];
    expect(splices.some((s) => s.to > s.from && s.insert === "")).toBe(true);
    expect(splices.some((s) => s.insert.includes("left-") && s.insert.includes("fresh"))).toBe(
      true,
    );

    expect(wordsOf(typist.model.text)).toEqual(["fresh"]);
    expect(wordsOf(remover.model.text)).toEqual(["fresh"]);
    expect(parsePage(liveText()).unread.size).toBe(0);
    removerDevice.kill();
  });

  it("leaves either the loose letters or the new box, never neither, if killed mid-write", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    removerDevice.drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(300);

    // Slow the disk so the kill lands while takeIn's journal write is in flight.
    device.disk.slowMs = 30;
    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(300);
    removerDevice.drive.back();
    await pass(10);
    device.kill();
    device.disk.slowMs = 0;
    await pass(50);

    const again = await (await device.window()).open();
    await pass(1_000);
    expect(again.model.text).toContain("fresh");
    expect(liveText()).toContain("fresh");
    removerDevice.kill();
  });

  it("replays a killed window's move into one box without bringing the removed box back", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    removerDevice.drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(300);

    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(300);
    // Hold the typist's live_edit so takeIn writes its journal entry but dies before sending it.
    // Hold the typist's live_edit so takeIn writes its journal entry but dies before sending it.
    const release = drive.hold("files.live_edit");
    removerDevice.drive.back();
    await pass(50);
    device.kill();
    release();

    const again = await (await device.window()).open();
    await pass(1_000);

    expect(wordsOf(again.model.text)).toEqual(["fresh"]);
    expect(wordsOf(liveText())).toEqual(["fresh"]);
    expect(parsePage(liveText()).elements.has(id)).toBe(false);
    expect(parsePage(liveText()).unread.size).toBe(0);
    removerDevice.kill();
  });

  it("moves only each window's own words when two people type into one removed box", async () => {
    const alice = await window.open();
    const { twin: bobDevice, session: bob } = await openTwin();
    const { twin: carolDevice, session: carol } = await openTwin();
    await pass(1_000);

    carolDevice.drive.offline = true;
    alice.model.apply({ kind: "text", id, html: "Buy milk apples" });
    await pass(300);
    bob.model.apply({ kind: "text", id, html: "Buy milk apples bread" });
    await pass(300);

    // Carol still sees "Buy milk" and removes it; both " apples" and " bread" land loose together.
    carol.model.apply({ kind: "remove", ids: [id] });
    await pass(300);
    carolDevice.drive.back();
    await pass(1_000);

    expect(wordsOf(alice.model.text).sort()).toEqual(["apples", "bread"]);
    expect(wordsOf(bob.model.text).sort()).toEqual(["apples", "bread"]);
    expect(wordsOf(carol.model.text).sort()).toEqual(["apples", "bread"]);
    expect(parsePage(liveText()).unread.size).toBe(0);
    bobDevice.kill();
    carolDevice.kill();
  });

  it("shows the old box whole and the moved words below it when the removal is undone", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    removerDevice.drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(300);

    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(300);
    removerDevice.drive.back();
    await pass(500);

    remover.model.undo();
    await pass(500);

    for (const text of [typist.model.text, remover.model.text, liveText()]) {
      const boxes = boxesOf(text);
      expect(boxes).toHaveLength(2);
      const oldBox = boxes.find((one) => one.id === id);
      const movedBox = boxes.find((one) => one.id !== id);
      expect(oldBox).toBeDefined();
      expect(movedBox).toBeDefined();
      expect(plainWords(oldBox?.html ?? "")).toBe("Buy milk");
      expect(plainWords(movedBox?.html ?? "")).toBe("fresh");
      expect(oldBox && movedBox && topOf(text, movedBox)).toBeGreaterThan(
        oldBox ? topOf(text, oldBox) : 0,
      );
      expect(parsePage(text).unread.size).toBe(0);
    }
    removerDevice.kill();
  });

  it("moves offline-typed words into a box when the open window comes back online", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(500);

    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(500);

    drive.back();
    await pass(1_000);

    expect(wordsOf(typist.model.text)).toEqual(["fresh"]);
    expect(wordsOf(remover.model.text)).toEqual(["fresh"]);
    expect(parsePage(liveText()).unread.size).toBe(0);
    removerDevice.kill();
  });

  it("keeps offline-typed words when the window closes before reconnecting", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(500);
    device.kill();

    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(500);

    drive.back();
    const again = await (await device.window()).open();
    await pass(1_000);

    expect(again.model.text).toContain("fresh");
    expect(liveText()).toContain("fresh");
    expect(boxesOf(liveText()).some((one) => plainWords(one.html).includes("fresh"))).toBe(true);
    removerDevice.kill();
  });

  it("leaves words loose without losing them when the typist's window closed before the removal arrived", async () => {
    const typist = await window.open();
    const { twin: removerDevice, session: remover } = await openTwin();
    await pass(1_000);

    removerDevice.drive.offline = true;
    typist.model.apply({ kind: "text", id, html: "Buy milk fresh" });
    await pass(300);
    device.kill();

    remover.model.apply({ kind: "remove", ids: [id] });
    await pass(300);
    removerDevice.drive.back();
    await pass(500);

    expect(liveText()).toContain("fresh");
    expect(parsePage(liveText()).unread.size).toBeGreaterThan(0);
    removerDevice.kill();
  });
});
