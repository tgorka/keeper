/**
 * A page has two names, its title and its file's. Whoever renames it confirmed what they saw, so each is compared with that
 * right before it is written, and a newer name somebody else gave is never overwritten unasked.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPageModel } from "../page-model";
import { type FakeDrive, TARGET } from "./fake-drive";
import { band, page, stroke } from "./page-fixture";
import type { OpenedPage } from "./page-session";
import { Device, pass, type Window } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const place = { ...TARGET, drive: "main" };
let device: Device;
let drive: FakeDrive;
let window: Window;

const file = () => drive.files.get("p1");
const fileName = () => file()?.path.split("/").pop();
const moves = () => drive.calls.filter(({ operation }) => operation === "files.move").length;
const liveTitle = () => createPageModel(drive.live.get("p1")?.text ?? "").doc.meta.title;
const seen = (name: string) => ({ title: name, file: `${name}.page.html` });

/** Somebody else gives the page another title, its file another name, or both. */
function theirs(name: string, what: "title" | "file" | "both" = "both") {
  const lies = file();
  if (what !== "title" && lies) lies.path = `${FOLDER}/${name}.page.html`;
  if (what === "file") return;
  const model = createPageModel(drive.live.get("p1")?.text ?? "");
  model.apply({ kind: "meta", meta: { title: name } });
  drive.liveEdit("p1", model.text);
}
async function opened(): Promise<OpenedPage> {
  const session = await window.open();
  await pass(50);
  expect(session.state.live).toBe(true);
  return session;
}

beforeEach(async () => {
  vi.useFakeTimers();
  device = new Device();
  ({ drive } = device);
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  drive.file("p1", `${FOLDER}/One.page.html`, page([band("b1", stroke("s1"))], "One"));
  window = await device.window();
});
afterEach(() => {
  device.kill();
  vi.useRealTimers();
});

describe("renaming a page", () => {
  it("writes both names when they are still the ones that were seen", async () => {
    const session = await opened();
    expect(await session.rename("Mine.page.html", "Mine", seen("One"))).toBeNull();
    await pass(1000);
    expect([fileName(), session.model.doc.meta.title, liveTitle()]).toEqual([
      "Mine.page.html",
      "Mine",
      "Mine",
    ]);
  });

  it.each([
    "title",
    "file",
    "both",
  ] as const)("touches nothing when somebody changed the %s before", async (what) => {
    const session = await opened();
    theirs("Theirs", what);
    await pass(50);
    const now = await session.rename("Mine.page.html", "Mine", seen("One"));
    expect(now).toEqual({
      title: what === "file" ? "One" : "Theirs",
      file: what === "title" ? "One.page.html" : "Theirs.page.html",
    });
    expect(moves()).toBe(0);
    // Confirmed over what is there now, it is written.
    expect(await session.rename("Mine.page.html", "Mine", now ?? seen("One"))).toBeNull();
    expect([fileName(), session.model.doc.meta.title]).toEqual(["Mine.page.html", "Mine"]);
  });

  it("asks once: a file that is called like the title that was confirmed is no news", async () => {
    const session = await opened();
    theirs("Second");
    await pass(50);
    // The page saw the title; where the file lies, it knew only from before.
    const names = { title: "Second", file: "One.page.html" };
    expect(await session.rename("Mine.page.html", "Mine", names)).toBeNull();
    expect([fileName(), session.model.doc.meta.title]).toEqual(["Mine.page.html", "Mine"]);
  });

  it("keeps a title that comes while the file is on its way, and gives the file that name", async () => {
    const session = await opened();
    const release = drive.hold("files.move");
    const renamed = session.rename("Mine.page.html", "Mine", seen("One"));
    await pass(20);
    expect(fileName()).toBe("Mine.page.html");
    theirs("Third", "title");
    await pass(50);
    expect(session.model.doc.meta.title).toBe("Third");
    release();
    expect(await renamed).toEqual(seen("Third"));
    await pass(1000);
    expect([fileName(), session.model.doc.meta.title, liveTitle()]).toEqual([
      "Third.page.html",
      "Third",
      "Third",
    ]);
    expect(session.place?.path).toBe(`${FOLDER}/Third.page.html`);
  });

  it("leaves a file alone that they have already called something else again", async () => {
    const session = await opened();
    const release = drive.hold("files.move");
    const renamed = session.rename("Mine.page.html", "Mine", seen("One"));
    await pass(20);
    theirs("Third");
    await pass(50);
    release();
    expect(await renamed).toEqual(seen("Third"));
    expect(moves()).toBe(1);
  });

  it("says how the file is called when their name is taken there", async () => {
    const session = await opened();
    // The drive refuses the second move, as it does for a name another file has.
    let asked = 0;
    drive.onCall = (operation) => {
      if (operation !== "files.move") return;
      asked += 1;
      if (asked === 2) throw new Error("name taken");
    };
    const release = drive.hold("files.move");
    const renamed = session.rename("Mine.page.html", "Mine", seen("One"));
    await pass(20);
    theirs("Third", "title");
    await pass(50);
    release();
    expect(await renamed).toEqual({ title: "Third", file: "Mine.page.html" });
    expect(session.model.doc.meta.title).toBe("Third");
  });

  it("from its tile on the shelf asks once more, and then does it", async () => {
    const shelf = window.shelf();
    const [tile] = await shelf.pages(place, null);
    const session = await opened();
    theirs("Theirs");
    await pass(50);
    const seenThere = { title: null, file: "One.page.html" };
    const now = await shelf.rename(tile, "Mine", seenThere);
    expect(now).toEqual(seen("Theirs"));
    expect(session.model.doc.meta.title).toBe("Theirs");
    expect(await shelf.rename(tile, "Mine", now ?? seenThere)).toBeNull();
    expect([fileName(), session.model.doc.meta.title]).toEqual(["Mine.page.html", "Mine"]);
    await expect(shelf.rename(tile, " ", seenThere)).rejects.toMatchObject({
      reason: "name_invalid",
    });
  });
});
