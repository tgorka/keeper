/** A text box somebody else removed, on a page that is open live here (docs/keeperbook.md, "Changing a page"). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hasTraces, parsePage } from "../format";
import type { PageModel, TextElement } from "../types";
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
