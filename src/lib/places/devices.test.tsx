import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  deviceFacts: vi.fn(),
  deviceNameGet: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { type DeviceNameVm, deviceFacts, deviceNameGet } from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import { platformStore } from "@/lib/stores/platform";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { ageWords, DevicesPlace, devicesVm } from "./devices";
import { DevicesSettings, deviceSettings } from "./devices-settings";
import type { NodeAt } from "./module-nodes";
import { type NodeSettings, offerSettings, settingsStore } from "./module-settings";
import { publishedStore, showPlaces } from "./published";
import { DEVICE_EVERY_MS, type DeviceRead } from "./signals";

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

const vmOf = (
  device: DeviceRead | null = { facts: FACTS, failed: false, nowMs: NOW },
  at: readonly NodeAt[] = [],
) => devicesVm({ device, at }) as PlaceVm;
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

  it("is reading before the first answer, and has no rows where keeper cannot ask", () => {
    const first = vmOf({ facts: null, failed: false, nowMs: 0 });
    expect(detail(first, "device:cpu")).toBe("Reading");
    expect(vmOf(null, AT)?.face).toMatchObject({ rows: [], note: null });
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

describe("DevicesPlace", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "devices");
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW });
    vi.mocked(deviceFacts)
      .mockReset()
      .mockImplementation(async () => ({ ...FACTS, atMs: Date.now() }));
    platformStore.setState({ disclosure: null });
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
    expect(place()?.face).toMatchObject({
      rows: [],
      note: null,
      empty: "A phone does not tell keeper what it uses.",
    });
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

  it("are its name and who gave it", () => {
    const [mine] = deviceSettings(named()).settings ?? [];
    expect(mine).toMatchObject({ value: "laptop", layer: "this device", control: null });
    expect(mine.off).toBe("It is changed in Settings.");
    const [its] = deviceSettings(named({ name: "host-7", source: "system" })).settings ?? [];
    expect(its).toMatchObject({ value: "host-7", layer: "the system" });
  });

  it("lead to its section, and say so when the name could not be read", async () => {
    vi.mocked(deviceNameGet).mockRejectedValue(new Error("no answer"));
    offerSettings(["devices"]);
    settingsStore.setState({ devices: "asked" });
    render(<DevicesSettings settings={[{ ...AT[0], node: "a-set", title: "My devices" }]} />);
    const said = () => settingsStore.getState().devices as NodeSettings;
    await vi.waitFor(() => expect(said()).not.toBe("asked"));
    expect(said()).toMatchObject({
      settings: [],
      note: "This device's name could not be read.",
      links: [{ title: "Settings" }, { title: "My devices", verb: "Configures" }],
    });
    const { target } = said().links[0];
    if (target.to !== "elsewhere") throw new Error("Settings is not on the map");
    act(() => target.run());
    expect(settingsUiStore.getState().reveal?.section).toBe("device-name");
    offerSettings([]);
  });
});
