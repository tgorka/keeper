/**
 * Whose work it is (INV-2, KB/AD-11): an act that takes its time is finished for the person it was begun for, or not at
 * all. With the app's own account, which changes while the drive is still answering.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OrgAccountVm } from "@/lib/ipc/client";
import { type FakeDrive, TARGET } from "./fake-drive";
import { band, page, pid, stroke } from "./page-fixture";
import type { OpenedPage } from "./page-session";
import type { PictureTools } from "./pictures";
import { ROUND_MS } from "./send-waiting";
import { Device, pass, type Window, write } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const PLACE = { ...TARGET, drive: "main" };
const HQ_ANA = `hq:${encodeURIComponent(TARGET.server)}:ana`;
const ANA = `account:org:ana|${HQ_ANA}`;
const small: PictureTools = {
  size: async () => ({ width: 1, height: 1, transparent: false }),
  encode: async (blob) => blob,
};
const picture = () => new Blob(["private pixels"], { type: "image/png" });

let device: Device;
let drive: FakeDrive;
let window: Window;
let signedIn: (login: string | null) => void;
const mine = () => window.open("p1", { principal: undefined, pictureTools: small });
const shelf = () => window.shelf({ principal: undefined });
const owners = () => [...device.disk.headsKept.values()].map((head) => head.principal);
const written = () => JSON.stringify(device.disk.kept);

beforeEach(async () => {
  vi.useFakeTimers();
  URL.createObjectURL = () => "blob:1";
  URL.revokeObjectURL = () => {};
  device = new Device();
  ({ drive } = device);
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) drive.folders.add(at);
  drive.file("p1", `${FOLDER}/One.page.html`, page([band("b1", stroke("s1"))], "One"));
  window = await device.window();
  const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
  const { hqHolderStore } = await import("@/lib/stores/hq-holder");
  let revision = 0;
  signedIn = (login) => {
    revision += 1;
    const who = login === null ? { state: "signedOut" } : { state: "syncing", identity: { login } };
    const vm = { ...NO_ACCOUNT, id: "org", configured: true, revision, ...who };
    hqHolderStore
      .getState()
      .setHolder(
        login === null
          ? { kind: "nobody" }
          : { kind: "person", server: TARGET.server, actorId: login, clientId: `client-${login}` },
      );
    accountStore.getState().setSubscribedVm(vm as OrgAccountVm);
  };
  signedIn("ana");
});
afterEach(() => {
  device.kill();
  vi.useRealTimers();
});

describe("another account signs in while", () => {
  it("a copy is made: it is nobody's else, and the page it was made of stays its writer's", async () => {
    drive.offline = true;
    const session = await mine();
    await pass(0);
    write(session, "private");
    await pass(1);
    const letGo = drive.hold("files.ls");
    const copy = shelf().saveCopy(session, PLACE, "Copy");
    const failed = expect(copy).rejects.toMatchObject({ reason: "failed" });
    await pass(1);
    signedIn("bob");
    await pass(1);
    letGo();
    await pass(1_000);
    await failed;
    expect(owners()).toEqual([ANA]);
    // The dialog may still stand there with the page of the one who left.
    await expect(shelf().saveCopy(session, PLACE, "Copy")).rejects.toMatchObject({
      reason: "failed",
    });
    expect(owners()).toEqual([ANA]);
    expect(written()).toContain(pid("private"));
  });

  it("a page is made", async () => {
    const letGo = drive.hold("files.ls");
    const made = shelf().createPage(PLACE, null, "dots", "Diary of Ana");
    const failed = expect(made).rejects.toMatchObject({ reason: "failed" });
    await pass(1);
    signedIn("bob");
    letGo();
    await pass(5_000);
    await failed;
    expect(owners()).toEqual([]);
    expect([...drive.files.keys()]).toEqual(["p1"]);
  });

  it("a page that began here is on its way: its folder and file are not made by the other one", async () => {
    drive.files.clear();
    drive.folders.delete(FOLDER);
    let looks = 0;
    drive.onCall = (operation, input) => {
      if (operation !== "files.ls" || input.path !== "wiki/notebooks/My notebook") return;
      looks += 1;
      // The names in it are asked first, then the session looks whether it is there.
      if (looks === 2) signedIn("bob");
    };
    void shelf()
      .createPage(PLACE, null, "dots", "Diary of Ana")
      .catch(() => {});
    await pass(5_000);
    expect(looks).toBeGreaterThan(1);
    expect(drive.count("files.mkdir") + drive.count("files.put")).toBe(0);
    expect(owners()).toEqual([ANA]);
  });

  it("a page opens: nothing is shown", async () => {
    const letGo = drive.hold("files.get");
    const opening = mine();
    const failed = expect(opening).rejects.toMatchObject({ name: "PageOpenFailure" });
    await pass(1);
    signedIn("bob");
    letGo();
    await pass(1_000);
    await failed;
  });

  it("the same one signs out and in again: what was begun before that is not finished either", async () => {
    const letGo = drive.hold("files.ls");
    const made = shelf().createPage(PLACE, null, "dots", "Diary of Ana");
    const failed = expect(made).rejects.toMatchObject({ reason: "failed" });
    await pass(1);
    signedIn(null);
    signedIn("ana");
    letGo();
    await pass(1_000);
    await failed;
    expect(owners()).toEqual([]);
  });

  it("a picture is sent: nothing goes, its bytes stay, and go when the same one is back", async () => {
    drive.folders.add(`${FOLDER}/assets`);
    const session = await mine();
    await pass(0);
    const letGo = drive.hold("files.ls");
    const src = await session.addImage(picture(), "one");
    await pass(1);
    signedIn(null);
    await pass(1);
    letGo();
    await pass(1_000);
    expect(drive.count("files.put")).toBe(0);
    expect(device.disk.picturesKept.size).toBe(1);
    window.sender({ principal: undefined });
    signedIn("bob");
    await pass(ROUND_MS + 1_000);
    expect(drive.count("files.put")).toBe(0);
    signedIn("ana");
    await pass(ROUND_MS + 1_000);
    expect([...drive.files.values()].map(({ path }) => path)).toContain(`${FOLDER}/${src}`);
    expect(device.disk.picturesKept.size).toBe(0);
  });
});

describe("work that no disk took", () => {
  let session: OpenedPage;
  beforeEach(async () => {
    drive.offline = true;
    session = await mine();
    await pass(0);
    device.disk.broken = true;
    write(session, "mine");
    await pass(5);
    expect(session.state.notice).toBe("device_failed");
  });

  it("waits in memory for the same account, and is shown to no other", async () => {
    signedIn("bob");
    await pass(10);
    expect((await mine()).model.text).not.toContain(pid("mine"));
    const [theirs] = await shelf().pages(PLACE, null);
    expect(theirs.state).toBe("saved");
    signedIn("ana");
    await pass(10);
    const [hers] = await shelf().pages(PLACE, null);
    expect(hers.state).toBe("unsaved");
    const back = await mine();
    expect(back.model.text).toContain(stroke("mine"));
    await pass(10);
    expect(back.state.notice).toBe("device_failed");
    device.disk.broken = false;
    await back.retry();
    await pass(10);
    expect(device.disk.elements).toEqual([pid("mine")]);
  });

  it("is no answer that all is kept when keeper quits or locks, whoever is at work", async () => {
    signedIn("bob");
    await pass(10);
    expect(await window.asked()).toBe(false);
    device.disk.broken = false;
    expect(await window.asked()).toBe(true);
    expect(device.disk.elements).toEqual([pid("mine")]);
    expect(owners()).toEqual([ANA]);
  });

  it("is in one hand while the page is opened again, whoever asks for it to be written meanwhile", async () => {
    signedIn("bob");
    await pass(10);
    signedIn("ana");
    const letGo = drive.hold("files.get");
    const opening = mine();
    await pass(10);
    device.disk.broken = false;
    // Written down by itself its name would be let go, and another window would take up the same work.
    expect(await window.asked()).toBe(false);
    await pass(10_000);
    expect(device.disk.headsKept.size).toBe(0);
    letGo();
    await pass(10);
    expect((await opening).model.text.split(stroke("mine"))).toHaveLength(2);
    expect(await window.asked()).toBe(true);
    expect(device.disk.elements).toEqual([pid("mine")]);
    expect(device.disk.headsKept.size).toBe(1);
  });

  it("goes back to where it waited when the page could not be opened after all", async () => {
    signedIn("bob");
    await pass(10);
    signedIn("ana");
    const letGo = drive.hold("files.get");
    const opening = expect(mine()).rejects.toMatchObject({ kind: "not_held" });
    await pass(10);
    signedIn("bob");
    letGo();
    await pass(10);
    await opening;
    expect(await window.asked()).toBe(false);
    device.disk.broken = false;
    expect(await window.asked()).toBe(true);
    expect(device.disk.elements).toEqual([pid("mine")]);
  });

  it("is written down as theirs as soon as the disk takes it, whoever is at work", async () => {
    signedIn("bob");
    await pass(10);
    device.disk.broken = false;
    await pass(10_000);
    expect(owners()).toEqual([ANA]);
    expect(device.disk.elements).toEqual([pid("mine")]);
    expect((await mine()).model.text).not.toContain(pid("mine"));
    signedIn("ana");
    await pass(10);
    expect((await mine()).model.text.split(stroke("mine"))).toHaveLength(2);
  });
});

it("a copy goes to no other server that has a domain of the same name", async () => {
  const session = await mine();
  await pass(0);
  const elsewhere = { ...PLACE, server: "https://other.example" };
  expect(await shelf().saveCopy(session, elsewhere, "Copy")).toBeNull();
});

describe("without an organisation account, another HQ actor pairs to the same server and domain", () => {
  it("never recovers or sends person A's unsent IndexedDB edits after keeper restarts as person B", async () => {
    const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");

    // Person A has no org account and is paired to TARGET.server as actor "alice".
    accountStore.getState().setSubscribedVm({
      ...NO_ACCOUNT,
      configured: false,
      state: "none",
      revision: 10,
    });
    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "alice",
      clientId: "c-alice",
    });

    drive.offline = true;
    const sessionA = await mine();
    await pass(0);
    write(sessionA, "alice-secret");
    await pass(10);
    expect(written()).toContain(pid("alice-secret"));

    // Keeper stops; a fresh window starts with Person B paired via Hq::redeem to the same server/domain.
    window.kill();
    window = await device.window();
    const { accountStore: nextAccount, NO_ACCOUNT: NEXT_NONE } = await import(
      "@/lib/stores/account"
    );
    const { hqHolderStore: nextHolder } = await import("@/lib/stores/hq-holder");
    nextAccount
      .getState()
      .setSubscribedVm({ ...NEXT_NONE, configured: false, state: "none", revision: 1 });
    nextHolder.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "bob",
      clientId: "c-bob",
    });

    drive.offline = false;
    window.sender({ principal: undefined });
    const sessionB = await mine();
    await pass(ROUND_MS + 1_000);

    // Person B's model and the server receive ZERO of Person A's unsent words.
    expect(sessionB.model.text).not.toContain(pid("alice-secret"));
    expect(drive.files.get("p1")?.text).not.toContain(pid("alice-secret"));
    const closingB = sessionB.close();
    await pass(5_000);
    await closingB;

    // Person A pairs back and recovers + sends their own words cleanly.
    nextHolder.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "alice",
      clientId: "c-alice-2",
    });
    const sessionABack = await mine();
    await pass(ROUND_MS + 1_000);
    expect(sessionABack.model.text).toContain(pid("alice-secret"));
  });
});

describe("credential rotation with an already-open writable page", () => {
  it("retires the old session, preserves unsent edits, and allows saving after reopening under the new clientId", async () => {
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");
    const { principalEpoch } = await import("./principal");

    // Ana opens a writable page under client-ana, writes offline, then her clientId rotates.
    drive.offline = true;
    const beforeEpoch = principalEpoch();
    const first = await mine();
    await pass(0);
    write(first, "before-rotate");
    await pass(10);
    expect(first.still()).toBe(true);

    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-rotated",
    });
    await pass(0);

    // Old owner is invalidated and epoch advanced so usePageSession/openPageSession reopens cleanly.
    expect(first.still()).toBe(false);
    expect(principalEpoch()).toBe(beforeEpoch + 1);
    const closeFirst = first.close();
    await pass(10);
    await closeFirst;

    // Reopening under the rotated clientId recovers the unsent stroke and saves new writes to the drive.
    drive.offline = false;
    const reopened = await mine();
    await pass(0);
    expect(reopened.still()).toBe(true);
    expect(reopened.model.text).toContain(pid("before-rotate"));

    write(reopened, "after-rotate");
    await pass(1_000);
    const closeReopened = reopened.close();
    await pass(5_000);
    await closeReopened;
    expect(drive.files.get("p1")?.text).toContain(pid("before-rotate"));
    expect(drive.files.get("p1")?.text).toContain(pid("after-rotate"));
  });
});

describe("upgrade recovery for pre-upgrade legacy journals and pictures", () => {
  it("preserves legacy 'device' and 'account:<id>:<login>' records untouched until explicitly adopted or discarded", async () => {
    const { ownerOf } = await import("./journal-store");
    const { writeElement } = await import("../format");
    const { strokeElement } = await import("./page-fixture");

    // Seed pre-upgrade "device" and "account:org:ana" unsent journals (head + text + act + picture).
    const deviceOwner = ownerOf("device", TARGET.server, TARGET.domain, "p1");
    const anaLegacyOwner = ownerOf("account:org:ana", TARGET.server, TARGET.domain, "p1");
    const baseText = drive.files.get("p1")?.text ?? "";
    const deviceEl = strokeElement("legacy-device", "b1");
    const anaEl = strokeElement("legacy-ana", "b1");
    const deviceAct = {
      elements: [
        {
          id: deviceEl.id,
          before: null,
          after: { band: deviceEl.band, line: writeElement(deviceEl) },
        },
      ],
    };
    const anaAct = {
      elements: [
        {
          id: anaEl.id,
          before: null,
          after: { band: anaEl.band, line: writeElement(anaEl) },
        },
      ],
    };

    await device.disk.write({
      heads: [
        {
          id: "j-device",
          owner: deviceOwner,
          principal: "device",
          server: TARGET.server,
          domain: TARGET.domain,
          entryId: "p1",
          writer: "old-w1",
          title: "One",
          place: { drive: "main", path: `${FOLDER}/One.page.html` },
          unborn: false,
          gone: false,
          mark: pid("b1"),
          handed: [],
          live: 0,
          within: 0,
          erased: {},
          strays: [],
          changedMs: 1_000,
        },
        {
          id: "j-ana",
          owner: anaLegacyOwner,
          principal: "account:org:ana",
          server: TARGET.server,
          domain: TARGET.domain,
          entryId: "p1",
          writer: "old-w2",
          title: "One",
          place: { drive: "main", path: `${FOLDER}/One.page.html` },
          unborn: false,
          gone: false,
          mark: pid("b1"),
          handed: [],
          live: 0,
          within: 0,
          erased: {},
          strays: [],
          changedMs: 2_000,
        },
      ],
      texts: [
        { id: "j-device", text: baseText, revision: null, ahead: false, erased: {} },
        { id: "j-ana", text: baseText, revision: null, ahead: false, erased: {} },
      ],
      acts: [
        { journal: "j-device", g: 1, by: "old-w1", n: 1, act: deviceAct },
        { journal: "j-ana", g: 1, by: "old-w2", n: 1, act: anaAct },
      ],
      pictures: [
        { owner: deviceOwner, src: "assets/old-device.png", blob: picture() },
        { owner: anaLegacyOwner, src: "assets/old-ana.png", blob: picture() },
      ],
    });
    drive.folders.add(`${FOLDER}/assets`);

    // 1. Neither Bob nor Ana automatically recovers or sends any legacy record.
    signedIn("bob");
    window.sender({ principal: undefined });
    const bobSession = await mine();
    await pass(ROUND_MS + 1_000);
    expect(bobSession.model.text).not.toContain(pid("legacy-device"));
    expect(bobSession.model.text).not.toContain(pid("legacy-ana"));
    expect(drive.files.get("p1")?.text).not.toContain(pid("legacy-device"));
    expect(drive.files.get("p1")?.text).not.toContain(pid("legacy-ana"));
    const closeBob = bobSession.close();
    await pass(5_000);
    await closeBob;

    // Bob is offered ONLY the unattributed "device" entry, NEVER Ana's legacy org-account entry.
    const bobLegacy = await shelf().legacyWork?.();
    expect(bobLegacy?.map((item) => item.owner)).toEqual([deviceOwner]);
    expect(bobLegacy?.[0]?.unattributed).toBe(true);
    expect(bobLegacy?.[0]?.pictureCount).toBe(1);
    expect(await shelf().adoptLegacy?.(anaLegacyOwner)).toBe(false);

    // 2. Ana signs in: still zero automatic adoption, and both legacy items are offered to her.
    signedIn("ana");
    await pass(ROUND_MS + 1_000);
    expect(drive.files.get("p1")?.text).not.toContain(pid("legacy-ana"));
    const anaLegacy = await shelf().legacyWork?.();
    expect(anaLegacy?.map((item) => item.owner)).toEqual([anaLegacyOwner, deviceOwner]);

    // 3. Ana explicitly adopts her legacy org-account entry -> acts + picture recover and sync to drive.
    expect(await shelf().adoptLegacy?.(anaLegacyOwner)).toBe(true);
    await pass(ROUND_MS + 5_000);
    expect(drive.files.get("p1")?.text).toContain(pid("legacy-ana"));
    expect([...drive.files.values()].map(({ path }) => path)).toContain(
      `${FOLDER}/assets/old-ana.png`,
    );

    // 4. Ana explicitly discards the unattributed "device" entry -> removed cleanly without sending.
    expect(await shelf().discardLegacy?.(deviceOwner)).toBe(true);
    await pass(ROUND_MS + 1_000);
    expect(drive.files.get("p1")?.text).not.toContain(pid("legacy-device"));
    expect([...drive.files.values()].map(({ path }) => path)).not.toContain(
      `${FOLDER}/assets/old-device.png`,
    );
    expect(await shelf().legacyWork?.()).toEqual([]);
    expect(device.disk.headsKept.has("j-device")).toBe(false);
    expect(device.disk.texts.has("j-device")).toBe(false);
  });

  it("retires shelf-opened and offline-created sessions across credential rotation", async () => {
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");

    // 1. Open through shelf().open(), edit offline, rotate clientId, reopen normally -> rename works.
    drive.offline = true;
    const [entry] = await shelf().pages(PLACE, null);
    const viaShelf = await shelf().open(entry);
    await pass(0);
    viaShelf.model.apply({
      kind: "add",
      elements: [(await import("./page-fixture")).strokeElement("shelf-rot", "b1")],
    });
    await pass(10);

    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-rot-2",
    });
    await pass(0);

    drive.offline = false;
    const reopened = await mine();
    await pass(0);
    expect(reopened.still()).toBe(true);
    expect(reopened.model.text).toContain(pid("shelf-rot"));
    const renamed = await reopened.rename("RenamedAfterRot.page.html", "RenamedAfterRot", {
      title: "One",
      file: "One.page.html",
    });
    expect(renamed).toBeNull();
    expect([...drive.files.values()].map((f) => f.path)).toContain(
      `${FOLDER}/RenamedAfterRot.page.html`,
    );
    const closeReopened = reopened.close();
    await pass(5_000);
    await closeReopened;

    // 2. Create a new page offline via shelf().createPage(), rotate clientId, reopen & sync to drive.
    drive.offline = true;
    const created = await shelf().createPage(PLACE, null, "dots", "OfflineBorn");
    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-rot-3",
    });
    await pass(0);

    drive.back();
    const born = await window.open(created.id, { principal: undefined, pictureTools: small });
    await pass(0);
    const firstBand = born.model.doc.bands[0].id;
    born.model.apply({
      kind: "add",
      elements: [
        { ...(await import("./page-fixture")).strokeElement("born-stroke"), band: firstBand },
      ],
    });
    await pass(2_000);
    const closeBorn = born.close();
    await pass(5_000);
    await closeBorn;
    expect(
      [...drive.files.values()].map((f) => ({
        path: f.path,
        has: f.text.includes(pid("born-stroke")),
      })),
    ).toContainEqual(expect.objectContaining({ has: true }));
  });

  it("never resurrects deleted edits after repeated credential rotations with a broken disk", async () => {
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");

    // 1. Persist stroke S1 to disk while offline, then close so S1 sits in an orphan journal on disk.
    drive.offline = true;
    const initial = await mine();
    await pass(0);
    write(initial, "s-orig");
    await pass(10);
    const closeInitial = initial.close();
    await pass(5_000);
    await closeInitial;
    expect(device.disk.headsKept.size).toBe(1);
    const origJournalId = [...device.disk.headsKept.keys()][0];

    // 2. Break the disk, open page (adopting origJournal into owed.gone), add S2, rotate TWICE.
    device.disk.broken = true;
    const s1 = await mine();
    await pass(0);
    write(s1, "s-mem");
    await pass(10);

    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-brk-1",
    });
    await pass(0);
    const s2 = await mine();
    await pass(0);
    expect(s2.model.text).toContain(pid("s-orig"));
    expect(s2.model.text).toContain(pid("s-mem"));

    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-brk-2",
    });
    await pass(0);
    const s3 = await mine();
    await pass(0);
    expect(s3.model.text).toContain(pid("s-orig"));
    expect(s3.model.text).toContain(pid("s-mem"));

    // 3. Remove the original stroke, restore the disk, come online, save and close.
    s3.model.apply({ kind: "remove", ids: [pid("s-orig")] });
    await pass(10);
    device.disk.broken = false;
    drive.offline = false;
    await s3.retry();
    await pass(5_000);
    const closeS3 = s3.close();
    await pass(5_000);
    await closeS3;

    // Ancestor journal must be removed on disk and its writer lock released.
    expect(device.disk.headsKept.has(origJournalId)).toBe(false);
    expect(drive.files.get("p1")?.text).not.toContain(pid("s-orig"));
    expect(drive.files.get("p1")?.text).toContain(pid("s-mem"));

    // 4. Simulate process termination (release all locks) and reopen -> deleted S1 never comes back!
    device.locks.kill();
    window.kill();
    window = await device.window();
    const { accountStore: nextAcc, NO_ACCOUNT: NEXT_NONE } = await import("@/lib/stores/account");
    const { hqHolderStore: nextHq } = await import("@/lib/stores/hq-holder");
    nextAcc.getState().setSubscribedVm({
      ...NEXT_NONE,
      id: "org",
      configured: true,
      revision: 1,
      state: "syncing",
      identity: { login: "ana" },
    } as OrgAccountVm);
    nextHq.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-brk-3",
    });
    const afterRestart = await mine();
    await pass(0);
    expect(afterRestart.model.text).not.toContain(pid("s-orig"));
    expect(afterRestart.model.text).toContain(pid("s-mem"));
    const closeAfter = afterRestart.close();
    await pass(5_000);
    await closeAfter;
  });

  it("aborts legacy adoption and discard if ownership changes mid-read or a newly locked legacy writer appears", async () => {
    const { ownerOf } = await import("./journal-store");
    const { adoptLegacyWork, discardLegacyWork } = await import("./legacy-work");
    const legacyOwner = ownerOf("device", TARGET.server, TARGET.domain, "p1");
    await device.disk.write({
      heads: [
        {
          id: "j-race-1",
          owner: legacyOwner,
          principal: "device",
          server: TARGET.server,
          domain: TARGET.domain,
          entryId: "p1",
          writer: "old-race-1",
          title: "Race",
          place: { drive: "main", path: `${FOLDER}/One.page.html` },
          unborn: false,
          gone: false,
          mark: pid("b1"),
          handed: [],
          live: 0,
          within: 0,
          erased: {},
          strays: [],
          changedMs: 100,
        },
      ],
      pictures: [{ owner: legacyOwner, src: "assets/r.png", blob: picture() }],
    });

    // 1. Ownership switches from Ana to Bob during `store.pictures()` -> both adopt and discard abort untouched.
    const switchDuringPictures = {
      ...window.store,
      pictures: async (owner: string) => {
        const pics = await window.store.pictures(owner);
        signedIn("bob");
        return pics;
      },
    };
    signedIn("ana");
    expect(await adoptLegacyWork(switchDuringPictures, window.locks, legacyOwner)).toBe(false);
    expect(device.disk.headsKept.get("j-race-1")?.principal).toBe("device");
    expect(device.disk.picturesKept.has(`${legacyOwner}|assets/r.png`)).toBe(true);

    signedIn("ana");
    expect(await discardLegacyWork(switchDuringPictures, window.locks, legacyOwner)).toBe(false);
    expect(device.disk.headsKept.get("j-race-1")?.principal).toBe("device");
    expect(device.disk.picturesKept.has(`${legacyOwner}|assets/r.png`)).toBe(true);

    // 2. A second, actively locked legacy writer arrives after `holdLegacyWriters` -> adopt & discard abort untouched.
    signedIn("ana");
    const releaseActive = await device.locks.hold("live-legacy-writer");
    let injected = false;
    const injectHeadDuringPictures = {
      ...window.store,
      pictures: async (owner: string) => {
        const pics = await window.store.pictures(owner);
        if (!injected) {
          injected = true;
          await device.disk.write({
            heads: [
              {
                id: "j-race-2",
                owner: legacyOwner,
                principal: "device",
                server: TARGET.server,
                domain: TARGET.domain,
                entryId: "p1",
                writer: "live-legacy-writer",
                title: "Race 2",
                place: { drive: "main", path: `${FOLDER}/One.page.html` },
                unborn: false,
                gone: false,
                mark: pid("b1"),
                handed: [],
                live: 0,
                within: 0,
                erased: {},
                strays: [],
                changedMs: 200,
              },
            ],
          });
        }
        return pics;
      },
    };
    expect(await adoptLegacyWork(injectHeadDuringPictures, window.locks, legacyOwner)).toBe(false);
    expect(device.disk.headsKept.get("j-race-1")?.principal).toBe("device");
    expect(device.disk.headsKept.get("j-race-2")?.principal).toBe("device");
    expect(device.disk.picturesKept.has(`${legacyOwner}|assets/r.png`)).toBe(true);

    // Also verify discard rejects when a new head appears before write.
    await device.disk.write({ gone: ["j-race-2"] });
    injected = false;
    expect(await discardLegacyWork(injectHeadDuringPictures, window.locks, legacyOwner)).toBe(
      false,
    );
    expect(device.disk.headsKept.has("j-race-1")).toBe(true);
    expect(device.disk.headsKept.has("j-race-2")).toBe(true);
    expect(device.disk.picturesKept.has(`${legacyOwner}|assets/r.png`)).toBe(true);
    releaseActive();

    // 3. If acquiring the second writer lock throws, the first lock is released cleanly.
    let takeCount = 0;
    const heldFirst = { released: false };
    const throwingLocks = {
      hold: window.locks.hold,
      take: async () => {
        takeCount += 1;
        if (takeCount === 1) {
          return () => {
            heldFirst.released = true;
          };
        }
        throw new Error("lock service unavailable");
      },
    };
    await expect(adoptLegacyWork(window.store, throwingLocks, legacyOwner)).rejects.toThrow(
      "lock service unavailable",
    );
    expect(heldFirst.released).toBe(true);
  });

  it("waits for a retiring sender open to release its orphan lock on rotation so unsent edits are never hidden", async () => {
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");

    // 1. Persist an offline stroke and close the page so it sits in IndexedDB for the sender.
    drive.offline = true;
    const first = await mine();
    await pass(0);
    write(first, "sender-race");
    await pass(10);
    const closeFirst = first.close();
    await pass(5_000);
    await closeFirst;

    // 2. Come online, start sender, and hold its `files.get` AFTER it acquires the orphan writer lock.
    drive.back();
    const releaseGet = drive.hold("files.get");
    const sender = window.sender({ principal: undefined });
    await pass(50);

    // 3. Rotate clientId and immediately reopen the page while the sender's open is still in flight.
    hqHolderStore.getState().setHolder({
      kind: "person",
      server: TARGET.server,
      actorId: "ana",
      clientId: "client-ana-sender-rot",
    });
    const reopening = mine();
    await pass(50);

    // 4. Release the delayed response; replacement waits for old open to release lock and recovers stroke.
    releaseGet();
    const reopened = await reopening;
    await pass(0);
    expect(reopened.model.text).toContain(pid("sender-race"));
    sender.stop();
    const closeReopened = reopened.close();
    await pass(5_000);
    await closeReopened;
  });
});
