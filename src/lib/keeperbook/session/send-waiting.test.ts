/**
 * Work whose page is closed goes by itself (INV-1): when the link is back, when keeper comes to the front, and on a
 * quiet round; nobody has to look at the shelf for it. And it costs nothing while nothing waits.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeDrive } from "./fake-drive";
import { TARGET } from "./fake-drive";
import { band, page, stroke } from "./page-fixture";
import type { FollowLink, Linked, Sender } from "./send-waiting";
import { Device, pass, type Window, write } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const PLACE = { ...TARGET, drive: "main" };
const MINUTE = 60_000;

let device: Device;
let drive: FakeDrive;
let window: Window;
let sender: Sender;
/** What keeper says of the link, and how many follow it. */
let tell: (linked: Linked) => void;
let followers: number;
const follow: FollowLink = (told) => {
  followers += 1;
  tell = told;
  const now = !drive.offline;
  told(() => now);
  return () => {
    followers -= 1;
  };
};
const text = (id: string) => drive.files.get(id)?.text ?? "";
const liveText = (id: string) => drive.live.get(id)?.text ?? "";
const start = () => {
  sender = window.sender({ follow });
};
const lineGoes = () => {
  drive.offline = true;
  tell(() => false);
};
const lineComes = () => {
  drive.back();
  tell(() => true);
};
/** Draws on the page in a train, and closes it. */
async function drawnOffline(id: string, name: string) {
  const session = await window.open(id);
  await pass(100);
  write(session, name, id);
  await pass(100);
  void session.close();
  await pass(10_000);
}
const state = async (id: string) =>
  (await window.shelf().pages(PLACE, null)).find((one) => one.id === id)?.state;

beforeEach(async () => {
  vi.useFakeTimers();
  followers = 0;
  tell = () => {};
  device = new Device();
  ({ drive } = device);
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  for (const id of ["p1", "p2", "p3"]) {
    drive.file(id, `${FOLDER}/${id}.page.html`, page([band(id, stroke(`s${id}`))]));
  }
  window = await device.window();
});
afterEach(() => {
  sender?.stop();
  device.kill();
  vi.useRealTimers();
});

describe("a page closed without a connection", () => {
  it("is not opened again while there is none, and goes at once when the link is back", async () => {
    start();
    lineGoes();
    await drawnOffline("p1", "mine");
    expect(await state("p1")).toBe("unsaved");
    drive.calls.length = 0;
    await pass(5 * MINUTE);
    expect(drive.calls).toEqual([]);
    lineComes();
    await pass(3_000);
    expect(text("p1")).toContain(stroke("mine"));
    expect(device.disk.kept).toEqual([]);
    expect(await state("p1")).toBe("saved");
    // Its live place is free again, and nobody asks about the link any more.
    expect(drive.watched("p1")).toBe(false);
    expect(drive.count("files.live_leave")).toBe(drive.count("files.live_join"));
    expect(followers).toBe(0);
  });

  it("goes where the server answers and no link comes to stand, as behind a wall that lets no socket through", async () => {
    start();
    lineGoes();
    await drawnOffline("p1", "mine");
    drive.calls.length = 0;
    tell(() => "apart");
    await pass(5 * MINUTE);
    expect(drive.calls).toEqual([]);
    drive.back();
    tell(() => "reading");
    await pass(3_000);
    expect(text("p1")).toContain(stroke("mine"));
    expect(await state("p1")).toBe("saved");
  });

  it("goes beside what somebody else wrote on it meanwhile", async () => {
    start();
    lineGoes();
    await drawnOffline("p1", "mine");
    drive.outside("p1", page([band("p1", stroke("sp1"), stroke("theirs"))]));
    lineComes();
    await pass(3_000);
    for (const id of ["sp1", "theirs", "mine"]) {
      expect(text("p1").split(stroke(id)), id).toHaveLength(2);
    }
  });

  it("goes one after another, each with the one live place it needs", async () => {
    start();
    lineGoes();
    for (const id of ["p1", "p2", "p3"]) await drawnOffline(id, `mine${id}`);
    let most = 0;
    drive.onCall = () => {
      most = Math.max(most, ["p1", "p2", "p3"].filter((id) => drive.watched(id)).length);
    };
    lineComes();
    await pass(10_000);
    for (const id of ["p1", "p2", "p3"]) expect(text(id)).toContain(stroke(`mine${id}`));
    expect(most).toBe(1);
  });

  it("goes when keeper comes to the front, where nobody tells of the link", async () => {
    window.sender({ follow: () => () => {} });
    drive.offline = true;
    await drawnOffline("p1", "mine");
    drive.back();
    document.dispatchEvent(new Event("visibilitychange"));
    await pass(3_000);
    expect(text("p1")).toContain(stroke("mine"));
  });

  it("goes on the round without either", async () => {
    window.sender({ follow: () => () => {} });
    drive.offline = true;
    await drawnOffline("p1", "mine");
    drive.back();
    await pass(MINUTE + 5_000);
    expect(text("p1")).toContain(stroke("mine"));
  });

  it("left by an earlier start, goes with the next one", async () => {
    lineGoes();
    await drawnOffline("p1", "mine");
    device.kill();
    drive.back();
    window = await device.window();
    start();
    await pass(3_000);
    expect(text("p1")).toContain(stroke("mine"));
  });

  it("goes for nobody but whose it is", async () => {
    start();
    lineGoes();
    await drawnOffline("p1", "mine");
    device.principal = "you";
    drive.calls.length = 0;
    lineComes();
    await pass(5 * MINUTE);
    expect(drive.calls).toEqual([]);
    expect(text("p1")).not.toContain(stroke("mine"));
  });
});

describe("a page somebody has open here", () => {
  it("is left alone, and what it leaves behind goes when it is closed", async () => {
    start();
    lineGoes();
    const session = await window.open("p1");
    await pass(100);
    write(session, "mine", "p1");
    await pass(MINUTE);
    drive.calls.length = 0;
    // Another page waits, so that the rounds go on.
    await drawnOffline("p2", "other");
    await pass(MINUTE);
    const stays = session.model;
    lineComes();
    await pass(3_000);
    expect(text("p2")).toContain(stroke("other"));
    expect(session.model).toBe(stays);
    expect(session.state.writable).toBe(true);
    // Its own session brings it to the others, and stays.
    await pass(20_000);
    expect(liveText("p1")).toContain(stroke("mine"));
    expect(drive.watched("p1")).toBe(true);
    void session.close();
    await pass(2_000);
    expect(drive.watched("p1")).toBe(false);
  });

  it("opened while its work is on the way, stays open", async () => {
    start();
    lineGoes();
    await drawnOffline("p1", "mine");
    const letGo = drive.hold("files.live_join");
    lineComes();
    await pass(200);
    const session = await window.open("p1");
    letGo();
    await pass(10_000);
    expect(session.state).toMatchObject({ live: true, writable: true, save: "saved" });
    expect(drive.watched("p1")).toBe(true);
    void session.close();
  });
});

describe("gently", () => {
  it("does nothing at all while nothing waits", async () => {
    start();
    await pass(1_000);
    const session = await window.open("p1");
    await pass(1_000);
    write(session, "mine", "p1");
    await pass(3_000);
    void session.close();
    await pass(MINUTE);
    expect(device.disk.kept).toEqual([]);
    drive.calls.length = 0;
    const reads = vi.spyOn(device.disk, "heads");
    await pass(60 * MINUTE);
    expect(drive.calls).toEqual([]);
    expect(reads).not.toHaveBeenCalled();
    expect(followers).toBe(0);
  });

  it("asks ever more seldom for a page that cannot go, and again at once when the link is back", async () => {
    start();
    lineGoes();
    await drawnOffline("p1", "mine");
    drive.mayWrite = false;
    drive.knowsLive = false;
    lineComes();
    await pass(MINUTE);
    drive.calls.length = 0;
    await pass(60 * MINUTE);
    expect(drive.count("files.put")).toBeGreaterThan(0);
    expect(drive.count("files.put")).toBeLessThan(12);
    expect(await state("p1")).toBe("unsaved");
    drive.mayWrite = true;
    tell(() => false);
    tell(() => true);
    await pass(5_000);
    expect(text("p1")).toContain(stroke("mine"));
  });

  it("stops when the link goes again on the way, and loses nothing", async () => {
    start();
    lineGoes();
    for (const id of ["p1", "p2"]) await drawnOffline(id, `mine${id}`);
    drive.onAnswer = (operation) => {
      if (operation !== "files.live_leave") return;
      drive.onAnswer = null;
      lineGoes();
    };
    lineComes();
    await pass(MINUTE);
    drive.calls.length = 0;
    await pass(5 * MINUTE);
    expect(drive.calls).toEqual([]);
    lineComes();
    await pass(10_000);
    for (const id of ["p1", "p2"]) expect(text(id).split(stroke(`mine${id}`))).toHaveLength(2);
  });
});
