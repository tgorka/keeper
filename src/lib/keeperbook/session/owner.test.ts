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
    accountStore.getState().setVm(vm as OrgAccountVm);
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
    accountStore.setState({
      vm: { ...NO_ACCOUNT, configured: false, state: "none", revision: 10 },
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
    nextAccount.setState({ vm: { ...NEXT_NONE, configured: false, state: "none", revision: 1 } });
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
