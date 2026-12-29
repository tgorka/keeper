import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  deviceFacts: vi.fn(),
  deviceSource: vi.fn(async () => ({ device: null, problem: null })),
  deviceNameGet: vi.fn(),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => undefined),
  hqDomainsSubscribe: vi.fn(),
  hqDomainsUnsubscribe: vi.fn(async () => undefined),
  wireSettingsGet: vi.fn(),
  wireSettingsSet: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import {
  type DeviceNameVm,
  deviceFacts,
  deviceNameGet,
  hqDomainsSubscribe,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
  type WireSettingsVm,
  wireSettingsGet,
  wireSettingsSet,
} from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import type { DeviceFiguresVm } from "@/lib/ipc/gen/DeviceFiguresVm";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { deviceFixture, domainsFixture, PEOPLE, statusFixture } from "@/test/hq-status-fixture";
import { activityVm } from "./activity";
import { ageWords, DevicesPlace, devicesVm } from "./devices";
import { DevicesSettings, deviceSettings } from "./devices-settings";
import { type MyDevices, myDevices } from "./devices-signal";
import { DEVICES_SIGN, loadingPlace } from "./later";
import type { NodeAt } from "./module-nodes";
import { type NodeSettings, offerSettings, settingsStore } from "./module-settings";
import { publishedStore, showPlaces } from "./published";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "./requested-place";
import { DEVICE_EVERY_MS, type DeviceRead, type Heard } from "./signals";

const NOW = Date.UTC(2026, 11, 22, 12);
const MINUTE = 60_000;
const AT: readonly NodeAt[] = [{ domain: "alpha", server: "https://hq.example", node: "a-dev" }];

const FACTS: DeviceFactsVm = {
  atMs: NOW - 4_000,
  cpuPercent: 34.4,
  memoryUsedBytes: 6.25 * 1024 ** 3,
  memoryTotalBytes: 16 * 1024 ** 3,
  diskFreeBytes: 212e9,
  diskTotalBytes: 512e9,
  keeper: [
    { name: "keeper", cpuPercent: 1.4, memoryBytes: 400 * 1024 ** 2 },
    { name: "keeperd", cpuPercent: 0.8, memoryBytes: 112 * 1024 ** 2 },
  ],
};

const READ: DeviceRead = { facts: FACTS, failed: false, nowMs: NOW };
const HERE = deviceFixture("laptop", { thisDevice: true });
const heard = (devices: HqDeviceVm[], over = {}): Heard<MyDevices> => ({
  value: myDevices(statusFixture({ devices, ...over })),
  failed: null,
});
/** A server, and no device on it but this one. */
const ALONE = heard([HERE]);

const vmOf = (
  device: DeviceRead | null = READ,
  at: readonly NodeAt[] = [],
  mine: Heard<MyDevices> = ALONE,
) => devicesVm({ device, at, mine }) as PlaceVm;
/** The devices of the list, without what stands under one. */
const listed = (vm: PlaceVm | undefined) =>
  vm?.face.rows.filter(({ inset }) => !inset).map(({ title, detail }) => [title, detail]);
const detail = (vm: PlaceVm, id: string) => vm.face.rows.find((row) => row.id === id)?.detail;

describe("devicesVm", () => {
  it("tells what this device and keeper use", () => {
    const vm = vmOf();
    expect(detail(vm, "device:cpu")).toBe("34% in use");
    expect(detail(vm, "device:memory")).toBe("6.2 of 16 GB in use");
    expect(detail(vm, "device:disk")).toBe("212 GB free of 512 GB");
    expect(detail(vm, "device:keeper")).toBe("2% of the processor, 512 MB of memory");
    expect(vm.face.note).toBe("Read 4 seconds ago.");
    expect(vm.reading).toMatchObject({ tone: "quiet", text: "Processor 34%" });
  });

  it("is reading before the first answer, and has no figures where keeper cannot ask", () => {
    const first = vmOf({ facts: null, failed: false, nowMs: 0 });
    expect(detail(first, "device:cpu")).toBe("Reading");
    const phone = vmOf(null, AT);
    expect(phone.face.rows.map(({ id }) => id)).toEqual(["device:this"]);
    expect(phone.face.note).toBe("A phone does not tell keeper what it uses.");
    expect(vmOf(null)).toBeNull();
  });

  it("says not known, never a zero, of a figure it does not have", () => {
    const none = vmOf({ facts: null, failed: true, nowMs: NOW });
    const facts = {
      ...FACTS,
      cpuPercent: null,
      memoryTotalBytes: null,
      diskFreeBytes: null,
      keeper: [],
    };
    const part = vmOf({ facts, failed: false, nowMs: NOW });
    for (const id of ["device:cpu", "device:memory", "device:disk", "device:keeper"]) {
      expect(detail(none, id)).toBe("not known");
    }
    expect(none.reading.text).toBe("Not known");
    expect(none.face.note).toBe("What this device uses could not be read.");
    expect(part.reading.text).toBe("Memory 6.2 GB");
    expect(detail(part, "device:cpu")).toBe("not known");
    expect(detail(part, "device:memory")).toBe("6.2 GB in use");
    expect(detail(part, "device:disk")).toBe("not known");
    expect(detail(part, "device:keeper")).toBe("not known");
  });

  it.each([
    [0, "Read just now."],
    [1_000, "Read 1 second ago."],
    [20_000, "Last read 20 seconds ago."],
    [8 * MINUTE, "Last read 8 minutes ago."],
    [3 * 60 * MINUTE, "Last read 3 hours ago."],
  ])("tells the age of figures read %i ms ago", (age, words) => {
    expect(ageWords({ facts: FACTS, failed: false, nowMs: FACTS.atMs + age })).toBe(words);
  });

  it("keeps the last figure with its age once a read failed (E05-REQ-06)", () => {
    const old = vmOf({ facts: FACTS, failed: true, nowMs: FACTS.atMs + 8 * MINUTE });
    expect(old.reading.text).toBe("Processor 34%, 8 minutes ago");
    expect(detail(old, "device:cpu")).toBe("34% in use");
    expect(old.face.note).toBe("Last read 8 minutes ago.");
  });

  it("stands on the drives that have its node, and says nothing beside another (E05-REQ-07)", () => {
    const vm = vmOf(undefined, AT);
    expect(vm.folders).toEqual(["keeper://d/alpha/node/a-dev"]);
    expect(vm.within?.(["alpha"])?.reading.text).toBe("Processor 34%");
    expect(vm.within?.(["beta"])).toBeNull();
    expect(vmOf().within?.(["alpha"])).toBeNull();
  });
});

describe("the person's devices", () => {
  const PHONE = deviceFixture("phone 2");
  const TABLET = deviceFixture("Tablet");
  const OLD = deviceFixture("another laptop", { revoked: true });

  it("are this one first, though it comes second, then the others by name (E05-REQ-08)", () => {
    const vm = vmOf(READ, AT, heard([TABLET, HERE, deviceFixture("phone 10"), PHONE]));
    expect(listed(vm)).toEqual([
      ["laptop", "This device"],
      ["phone 2", "Shares no figures"],
      ["phone 10", "Shares no figures"],
      ["Tablet", "Shares no figures"],
    ]);
    // What this one uses stands under it, before the next.
    expect(vm.face.rows.map(({ inset }) => inset === true).join()).toBe(
      "false,true,true,true,true,false,false,false",
    );
    expect(vm.face.note).toBe("Read 4 seconds ago.");
  });

  it("have a removed one last, which says so (E05-REQ-08)", () => {
    const vm = vmOf(READ, AT, heard([OLD, TABLET, HERE]));
    expect(listed(vm)).toEqual([
      ["laptop", "This device"],
      ["Tablet", "Shares no figures"],
      ["another laptop", "Removed"],
    ]);
  });

  it("have no figure where they share none, and no zero (E05-REQ-10)", () => {
    const { rows } = vmOf(READ, AT, heard([HERE, TABLET, OLD])).face;
    const others = rows.slice(rows.findIndex(({ title }) => title === "Tablet"));
    expect(others).toHaveLength(2);
    for (const row of others) {
      expect(row.inset).toBeUndefined();
      expect(row.detail).not.toMatch(/\d/);
    }
  });

  it.each([
    ["noServer", "no agents server is set"],
    ["keyringClosed", "your desktop keyring is closed"],
    ["notPaired", "this device is not connected to your agents server"],
    ["refused", "keeper will not contact the address of your agents server"],
  ] as const)("are this one alone while %s, and it is said why (E05-REQ-08)", (phase, why) => {
    const vm = vmOf(READ, AT, heard([], { phase, device: null }));
    expect(listed(vm)).toEqual([["This device", null]]);
    expect(detail(vm, "device:cpu")).toBe("34% in use");
    expect(vm.face.note).toBe(`Read 4 seconds ago. Your other devices are not known: ${why}.`);
  });

  it("are as last known while the server does not recognise this one", () => {
    const removed = { phase: "removed" as const };
    const vm = vmOf(READ, AT, heard([TABLET, { ...HERE, revoked: true }], removed));
    expect(listed(vm)).toEqual([
      ["laptop", "This device, Removed"],
      ["Tablet", "Shares no figures"],
    ]);
    const why = "your agents server does not recognise this device";
    expect(vm.face.note).toContain(`The others as last known: ${why}.`);
    expect(listed(vmOf(READ, AT, heard([], removed)))).toEqual([
      ["laptop", "This device, Not recognised by your agents server"],
    ]);
  });

  it("are not said to be none before the list is here, or when it did not come", () => {
    const yet = "Read 4 seconds ago. Your other devices are not known yet.";
    expect(vmOf(READ, AT, { value: null, failed: null }).face.note).toBe(yet);
    expect(vmOf(READ, AT, heard([])).face.note).toBe(yet);
    expect(listed(vmOf(READ, AT, heard([])))).toEqual([["laptop", "This device"]]);
    const failed = "Your other devices could not be read.";
    expect(vmOf(READ, AT, { value: null, failed }).face.note).toBe(`Read 4 seconds ago. ${failed}`);
  });

  it("are listed on a phone that knows others, also where no drive has the node", () => {
    expect(listed(vmOf(null, [], heard([HERE, TABLET])))).toEqual([
      ["laptop", "This device"],
      ["Tablet", "Shares no figures"],
    ]);
  });
});

describe("what another device shares (E05-REQ-09, E05-REQ-10)", () => {
  const FIGURES: DeviceFiguresVm = {
    atMs: NOW - 40_000,
    cpuPercent: 61.2,
    memoryUsedBytes: 21.5 * 1024 ** 3,
    memoryTotalBytes: 32 * 1024 ** 3,
    diskFreeBytes: null,
    diskTotalBytes: null,
    keeperCpuPercent: 0.4,
    keeperMemoryBytes: 690 * 1024 ** 2,
  };
  const desk = (over: Partial<HqDeviceVm>) => deviceFixture("desk", over);
  const shown = (over: Partial<HqDeviceVm>) =>
    vmOf(READ, AT, heard([desk(over), HERE])).face.rows.slice(5);

  it("stands under it, with the time it was measured", () => {
    const [device, ...rows] = shown({ sharing: "shares", figures: FIGURES });
    expect(device).toMatchObject({ title: "desk", detail: "Shares its figures" });
    expect(device.atMs).toBe(FIGURES.atMs);
    expect(rows.map(({ title, detail, inset }) => [title, detail, inset])).toEqual([
      ["Processor", "61% in use", true],
      ["Memory", "22 of 32 GB in use", true],
      ["Disk", "not known", true],
      ["keeper", "under 1% of the processor, 690 MB of memory", true],
    ]);
    const ids = vmOf(READ, AT, heard([desk({ figures: FIGURES }), HERE])).face.rows.map(
      ({ id }) => id,
    );
    expect(new Set(ids).size).toBe(ids.length);
  });

  it.each([
    ["away", "Away, or no longer sharing"],
    ["nothing", "Shares no figures"],
    ["unknown", "Its figures are not known now"],
    ["shares", "Shares figures only a newer keeper reads"],
  ] as const)("has no figure and no zero where it is %s, and says so", (sharing, words) => {
    const rows = shown({ sharing });
    expect(rows.map(({ title, detail, atMs }) => [title, detail, atMs])).toEqual([
      ["desk", words, undefined],
    ]);
    expect(words).not.toMatch(/\d/);
  });

  it("is gone with a device that was removed", () => {
    const rows = shown({ sharing: "shares", figures: FIGURES, revoked: true });
    expect(rows.map(({ detail }) => detail)).toEqual(["Removed"]);
  });

  it("is never said to be for this window alone while this device tells it", () => {
    const own = (sharing: HqDeviceVm["sharing"]) =>
      vmOf(READ, AT, heard([{ ...HERE, sharing }])).face;
    expect(own("nothing").lead).toContain("Only you see it, here.");
    expect(own("nothing").rows[0].detail).toBe("This device");
    expect(own("shares").lead).not.toContain("Only you");
    expect(own("shares").lead).toContain("It tells your other devices");
    expect(own("shares").rows[0].detail).toBe("This device, shares its figures");
  });
});

describe("DevicesPlace", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "devices");
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW });
    vi.mocked(deviceFacts)
      .mockReset()
      .mockImplementation(async () => ({ ...FACTS, atMs: Date.now() }));
    platformStore.setState({ disclosure: null });
    vi.mocked(hqStatusUnsubscribe).mockClear();
    vi.mocked(hqStatusSubscribe)
      .mockReset()
      .mockImplementation(async (hear) => {
        hear(statusFixture({ devices: [HERE] }));
        return "status";
      });
    vi.mocked(hqDomainsSubscribe).mockImplementation(async (hear) => {
      hear(domainsFixture({ alpha: "personal", beta: "group", gamma: "general" }));
      return "domains";
    });
    showPlaces(["devices"]);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("asks what the device uses only while a person sees it, and at once when they do", async () => {
    showPlaces(["messages", "activity"]);
    render(<DevicesPlace at={AT} />);
    await later(MINUTE);
    expect(place()?.reading.text).toBe("Reading");
    expect(deviceFacts).not.toHaveBeenCalled();
    act(() => showPlaces(["messages", "devices"]));
    await later(0);
    expect(deviceFacts).toHaveBeenCalledTimes(1);
    act(() => showPlaces([]));
    await later(8 * MINUTE);
    expect(deviceFacts).toHaveBeenCalledTimes(1);
    // The old figures are said to be old until the new ones are here.
    let answer = (_facts: DeviceFactsVm) => {};
    vi.mocked(deviceFacts).mockReturnValueOnce(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    act(() => showPlaces(["devices"]));
    expect(place()?.face.note).toBe("Last read 8 minutes ago.");
    answer({ ...FACTS, atMs: Date.now() });
    await later(0);
    expect(place()?.face.note).toBe("Read just now.");
  });

  it("asks a phone nothing about itself, and is there only for its node", async () => {
    platformStore.setState({
      disclosure: { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" },
    });
    const { rerender } = render(<DevicesPlace at={[]} />);
    await later(MINUTE);
    expect(place()).toBeUndefined();
    rerender(<DevicesPlace at={AT} />);
    await later(MINUTE);
    expect(deviceFacts).not.toHaveBeenCalled();
    expect(place()?.reading.text).toBe("Not read here");
    expect(listed(place())).toEqual([["laptop", "This device"]]);
    expect(place()?.face.note).toBe("A phone does not tell keeper what it uses.");
  });

  it("stands on the person's own drive alone, never on one of several people (INV-1)", async () => {
    const at = ["alpha", "beta", "gamma"].map((domain) => ({ ...AT[0], domain, node: "dev" }));
    render(<DevicesPlace at={at} />);
    await later(0);
    expect(place()?.folders).toEqual(["keeper://d/alpha/node/dev"]);
    expect(place()?.within?.(["alpha", "beta"])).not.toBeNull();
    expect(place()?.within?.(["beta", "gamma"])).toBeNull();
  });

  it("says nothing in a drive's activity while its code is on the way (INV-1)", () => {
    const parts = [loadingPlace(DEVICES_SIGN)];
    const activity = activityVm({ agents: { value: [], failed: null }, parts });
    expect(activity.face.rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["Devices", "Loading"],
    ]);
    expect(activity.within?.(["beta"])?.face.rows).toEqual([]);
  });

  it("leaves a drive of the person's own as soon as somebody else is in it (INV-1)", async () => {
    let say = (_drives: Parameters<typeof domainsFixture>[0]) => {};
    vi.mocked(hqDomainsSubscribe).mockImplementation(async (hear) => {
      say = (drives) => hear(domainsFixture(drives));
      say({ alpha: ["personal", PEOPLE.unknown] });
      return "domains";
    });
    render(<DevicesPlace at={AT} />);
    await later(0);
    expect(place()?.folders).toEqual([]);
    act(() => say({ alpha: "personal" }));
    expect(place()?.folders).toEqual(["keeper://d/alpha/node/a-dev"]);
    act(() => say({ alpha: ["personal", PEOPLE.both] }));
    expect(place()?.folders).toEqual([]);
    expect(place()?.within?.(["alpha"])).toBeNull();
  });

  it("stands on no drive's node while it is not known whose the drive is (INV-1)", async () => {
    vi.mocked(hqDomainsSubscribe).mockRejectedValue(new Error("no answer"));
    render(<DevicesPlace at={AT} />);
    await later(0);
    expect(place()?.folders).toEqual([]);
    expect(place()?.within?.(["alpha"])).toBeNull();
    expect(listed(place())).toEqual([["laptop", "This device"]]);
  });

  it("follows the list, over one subscription that ends with the map", async () => {
    let say = (_devices: HqDeviceVm[]) => {};
    vi.mocked(hqStatusSubscribe).mockImplementation(async (hear) => {
      say = (devices) => hear(statusFixture({ devices }));
      say([HERE]);
      return "status";
    });
    const { unmount } = render(
      <>
        <DevicesPlace at={AT} />
        <DevicesPlace at={AT} />
      </>,
    );
    await later(0);
    act(() => say([deviceFixture("Tablet"), HERE]));
    expect(listed(place())).toHaveLength(2);
    act(() => say([deviceFixture("Tablet", { revoked: true }), HERE]));
    expect(listed(place())?.[1]).toEqual(["Tablet", "Removed"]);
    expect(hqStatusSubscribe).toHaveBeenCalledTimes(1);
    expect(hqStatusUnsubscribe).not.toHaveBeenCalled();
    unmount();
    expect(vi.mocked(hqStatusUnsubscribe).mock.calls).toEqual([["status"]]);
  });

  it("takes the figures of a device away as soon as it is (E05-REQ-10)", async () => {
    let say = (_devices: HqDeviceVm[]) => {};
    vi.mocked(hqStatusSubscribe).mockImplementation(async (hear) => {
      say = (devices) => hear(statusFixture({ devices }));
      return "status";
    });
    render(<DevicesPlace at={AT} />);
    await later(0);
    const { keeper: _, ...facts } = FACTS;
    const figures = { ...facts, keeperCpuPercent: null, keeperMemoryBytes: null };
    act(() => say([HERE, deviceFixture("desk", { sharing: "shares", figures })]));
    const of = () => place()?.face.rows.filter(({ id }) => id.startsWith("device:of:"));
    expect(of()).toHaveLength(5);
    act(() => say([HERE, deviceFixture("desk", { sharing: "away" })]));
    expect(of()?.map(({ detail }) => detail)).toEqual(["Away, or no longer sharing"]);
  });

  it("tells when the device stopped answering, and stops with the map", async () => {
    const { unmount } = render(<DevicesPlace at={AT} />);
    await later(0);
    expect(place()?.face.note).toBe("Read just now.");
    await later(DEVICE_EVERY_MS * 2);
    expect(deviceFacts).toHaveBeenCalledTimes(3);
    vi.mocked(deviceFacts).mockRejectedValue(new Error("no answer"));
    await later(8 * MINUTE);
    expect(place()?.face.note).toBe("Last read 8 minutes ago.");
    expect(place()?.reading.text).toBe("Processor 34%, 8 minutes ago");
    unmount();
    const asked = vi.mocked(deviceFacts).mock.calls.length;
    await later(MINUTE);
    expect(deviceFacts).toHaveBeenCalledTimes(asked);
  });
});

describe("the settings of this device (E05-REQ-04)", () => {
  const named = (over: Partial<DeviceNameVm> = {}): DeviceNameVm => ({
    name: "laptop",
    source: "you",
    system: "host-7",
    sentence: "You named it.",
    ...over,
  });

  const turn = vi.fn(async () => null);
  const settingsOf = (read: Parameters<typeof deviceSettings>[0]) =>
    deviceSettings(read, turn).settings ?? [];
  const reads = (shareFigures: boolean) => ({ shareFigures }) as WireSettingsVm;
  const said = () => settingsStore.getState().devices as NodeSettings;
  const opened = async (settings: Parameters<typeof DevicesSettings>[0]["settings"] = []) => {
    offerSettings(["devices"]);
    settingsStore.setState({ devices: "asked" });
    render(<DevicesSettings settings={settings} />);
    await vi.waitFor(() => expect(said()).not.toBe("asked"));
  };
  const share = () => said().settings?.find(({ id }) => id === "share-figures");

  beforeEach(() => {
    platformStore.setState({ disclosure: null });
    vi.mocked(deviceNameGet).mockReset().mockResolvedValue(named());
    vi.mocked(wireSettingsGet).mockReset().mockResolvedValue(reads(false));
    vi.mocked(wireSettingsSet).mockReset();
    vi.mocked(hqDomainsSubscribe).mockImplementation(async (hear) => {
      hear(domainsFixture({ alpha: "personal", beta: "group" }));
      return "domains";
    });
  });
  afterEach(() => offerSettings([]));

  it("are its name and who gave it", () => {
    const [mine] = settingsOf({ name: named() });
    expect(mine).toMatchObject({ value: "laptop", layer: "this device", control: null });
    expect(mine.off).toBe("It is changed in Settings.");
    const [its] = settingsOf({ name: named({ name: "host-7", source: "system" }) });
    expect(its).toMatchObject({ value: "host-7", layer: "the system" });
  });

  it("share nothing until the person turns it on here, and say to whom it goes (E05-REQ-11)", async () => {
    await opened();
    expect(share()).toMatchObject({ value: "Off", layer: "keeper's own", off: null });
    expect(said().note).toContain("your agents hear it too");
    expect(wireSettingsSet).not.toHaveBeenCalled();
    vi.mocked(wireSettingsSet).mockResolvedValue(reads(true));
    const flip = async (on: boolean) => {
      const { control } = share() ?? {};
      if (control?.kind !== "switch") throw new Error("no switch");
      let why: string | null = null;
      await act(async () => {
        why = await control.turn(on);
      });
      return why;
    };
    expect(await flip(true)).toBeNull();
    expect(wireSettingsSet).toHaveBeenLastCalledWith({ shareFigures: true });
    expect(share()).toMatchObject({ value: "On", layer: "this device" });
    // One that was not kept stays as it was, with why.
    vi.mocked(wireSettingsSet).mockRejectedValue({ code: "internal", message: "no lock" });
    expect(await flip(false)).toBe("no lock");
    expect(share()?.value).toBe("On");
  });

  it("say that nobody is told where the person has no drive of their own", async () => {
    vi.mocked(hqDomainsSubscribe).mockImplementation(async (hear) => {
      hear(domainsFixture({ alpha: ["personal", PEOPLE.both], beta: "group" }));
      return "domains";
    });
    await opened();
    await vi.waitFor(() => expect(said().note).toContain("so nobody is told"));
  });

  it("have no switch where nothing can be shared, and say when it could not be read", async () => {
    vi.mocked(wireSettingsGet).mockRejectedValue({ code: "unsupported", message: "no" });
    await opened();
    expect(share()).toBeUndefined();
    expect(said().note).toBeNull();
    vi.mocked(wireSettingsGet).mockRejectedValue({ code: "internal", message: "no" });
    await opened();
    expect(share()).toBeUndefined();
    expect(said().note).toBe("Whether it shares what it uses could not be read.");
    platformStore.setState({
      disclosure: { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" },
    });
    vi.mocked(wireSettingsGet).mockClear();
    await opened();
    expect(share()).toBeUndefined();
    expect(wireSettingsGet).not.toHaveBeenCalled();
  });

  it("lead to its section, and say so when the name could not be read", async () => {
    resetRequestedPlaceForTest();
    settingsUiStore.getState().clearReveal();
    vi.mocked(deviceNameGet).mockRejectedValue(new Error("no answer"));
    const mine = { ...AT[0], node: "a-set", title: "My devices" };
    // A node of a drive of several people configures nothing of the person's devices.
    await opened([mine, { ...mine, domain: "beta", title: "Gadgets" }]);
    expect(said()).toMatchObject({
      settings: [{ id: "share-figures" }],
      links: [{ title: "Settings" }, { title: "My devices", verb: "Configures" }],
    });
    expect(said().note).toContain("This device's name could not be read.");
    const { target } = said().links[0];
    if (target.to !== "elsewhere") throw new Error("Settings is not on the map");
    act(() => target.run());
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe("settings");
    expect(settingsUiStore.getState().reveal).toBeNull();
    resetRequestedPlaceForTest();
  });
});
