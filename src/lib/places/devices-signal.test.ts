import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => undefined),
  hqDomainsSubscribe: vi.fn(),
  hqDomainsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import {
  type HqStatusVm,
  hqDomainsSubscribe,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import { deviceFixture, domainsFixture, PEOPLE, statusFixture } from "@/test/hq-status-fixture";
import { inOrder, myDevicesSignal, ownDrives, ownDrivesSignal } from "./devices-signal";

const HERE = deviceFixture("laptop", { thisDevice: true });
const names = (devices: readonly { name: string }[]) => devices.map(({ name }) => name);

describe("the order of the devices (E05-REQ-08)", () => {
  it("is this one, the others by name as a person counts, then the removed ones", () => {
    const given = [
      deviceFixture("b", { revoked: true }),
      deviceFixture("phone 10"),
      HERE,
      deviceFixture("Phone 9"),
      deviceFixture("a", { revoked: true }),
      deviceFixture("desk"),
    ];
    expect(names(inOrder(given))).toEqual(["laptop", "desk", "Phone 9", "phone 10", "a", "b"]);
    expect(names(given)[0]).toBe("b");
  });

  it("is this one first also when it was removed, and two of one name keep their order", () => {
    const two = [
      deviceFixture("phone", { clientId: "ana.2" }),
      deviceFixture("phone", { clientId: "ana.1" }),
      { ...HERE, revoked: true },
    ];
    for (const given of [two, [...two].reverse()]) {
      expect(inOrder(given).map(({ clientId }) => clientId)).toEqual([
        "ana.laptop",
        "ana.1",
        "ana.2",
      ]);
    }
  });
});

describe("whose a drive is (INV-1)", () => {
  it("is the person's own only where it is a personal one that names them and nobody else", () => {
    const drives = domainsFixture({
      alpha: "personal",
      team: "group",
      alone: ["group", PEOPLE.me],
      home: "general",
      shared: ["personal", PEOPLE.both],
      theirs: ["personal", PEOPLE.other],
      unread: ["personal", PEOPLE.unknown],
      nobody: ["personal", []],
    });
    expect(ownDrives(drives)).toEqual(["alpha"]);
  });
});

describe("the signals", () => {
  afterEach(() => vi.clearAllMocks());

  it("are one subscription for all, and tell nothing of what else the server says", async () => {
    let hear = (_status: HqStatusVm) => {};
    vi.mocked(hqStatusSubscribe).mockImplementation(async (on) => {
      hear = on;
      return "status";
    });
    const told = [vi.fn(), vi.fn()];
    const leave = told.map((one) => myDevicesSignal.subscribe(one));
    await vi.waitFor(() => expect(hqStatusSubscribe).toHaveBeenCalledTimes(1));
    expect(myDevicesSignal.get()).toEqual({ value: null, failed: null });
    hear(statusFixture({ devices: [deviceFixture("phone"), HERE] }));
    expect(myDevicesSignal.get().value).toMatchObject({ phase: "paired", here: "laptop" });
    // Something waits to be sent: no news of the devices.
    hear(statusFixture({ devices: [deviceFixture("phone"), HERE], waitingHere: 3 }));
    for (const one of told) expect(one).toHaveBeenCalledTimes(1);
    leave[0]();
    expect(hqStatusUnsubscribe).not.toHaveBeenCalled();
    leave[1]();
    expect(hqStatusUnsubscribe).toHaveBeenCalledWith("status");
  });

  it("say what could not be read, and never that there is none", async () => {
    vi.mocked(hqDomainsSubscribe).mockRejectedValue({ code: "internal" });
    vi.mocked(hqStatusSubscribe).mockRejectedValue({ code: "internal" });
    const leave = [ownDrivesSignal.subscribe(() => {}), myDevicesSignal.subscribe(() => {})];
    await vi.waitFor(() => expect(ownDrivesSignal.get().failed).not.toBeNull());
    await vi.waitFor(() => expect(myDevicesSignal.get().failed).not.toBeNull());
    expect(ownDrivesSignal.get().value).toBeNull();
    expect(myDevicesSignal.get().value).toBeNull();
    for (const one of leave) one();
  });
});
