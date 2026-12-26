import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  deviceSource: vi.fn(),
  deviceSourceSync: vi.fn(),
  deviceSourceAutomatic: vi.fn(),
  deviceSourceSeen: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import {
  deviceSource,
  deviceSourceAutomatic,
  deviceSourceSeen,
  deviceSourceSync,
  frontendErrorReport,
} from "@/lib/ipc/client";
import type { DeviceSourceVm } from "@/lib/ipc/gen/DeviceSourceVm";
import { deviceSourceSignal, everyWords, sourceRows } from "./device-source";
import { devicesVm } from "./devices";
import { showPlaces } from "./published";

const NOW = Date.UTC(2026, 11, 25, 12);
const MINUTE = 60_000;

const OMI: DeviceSourceVm = {
  name: "Omi",
  page: "activity/devices/omi.md",
  automatic: true,
  everyMinutes: 120,
  running: null,
  last: { endedMs: NOW - 5 * MINUTE, end: "done", recordings: 2, sentence: "2 new recordings." },
  nextMs: NOW + 115 * MINUTE,
  batteryPct: 81,
  batteryMs: NOW - 5 * MINUTE,
  warnings: [],
  room: { freeSeconds: 28 * 3_600, capacitySeconds: 31 * 3_600 },
};
const MISSING: DeviceSourceVm["warnings"][number] = {
  kind: "missing",
  atMs: NOW,
  sentence: "About 40 minutes did not arrive. They are lost, or another app took them.",
};
const rows = (over: Partial<DeviceSourceVm> = {}) =>
  sourceRows({ answer: { device: { ...OMI, ...over }, problem: null }, nowMs: NOW });
const words = (over: Partial<DeviceSourceVm> = {}) =>
  rows(over).map(({ title, detail }) => [title, detail]);

afterEach(() => {
  vi.clearAllMocks();
  showPlaces([]);
});

describe("the recording device a program serves here", () => {
  it("has no row where none is set up", () => {
    expect(sourceRows({ answer: { device: null, problem: null }, nowMs: NOW })).toEqual([]);
  });

  it("says its last run, when it goes next, and its battery with how old that is", () => {
    expect(words()).toEqual([
      ["Omi", "2 new recordings."],
      ["Automatic", "every 2 hours, next in 2 hours"],
      ["Room for sound", "About 28 of 31 hours free"],
      ["Battery", "81%, 5 minutes ago"],
    ]);
    expect(rows()[0]).toMatchObject({ tone: "quiet", atMs: NOW - 5 * MINUTE, actsStay: true });
  });

  it("says how far a run is, and takes no second press meanwhile", () => {
    const running = { words: "Copying from Omi", percent: 40 };
    const [row] = rows({ running });
    expect(row).toMatchObject({ detail: "Copying from Omi, 40%", tone: "live", atMs: null });
    expect(row?.acts?.[0]?.off).toBe("It is syncing already.");
  });

  it("says why a run failed, and a definition keeper cannot read", () => {
    const sentence = "Omi did not answer. It is out of reach, or another app is connected to it.";
    const [row] = rows({ last: { endedMs: NOW, end: "failed", recordings: 0, sentence } });
    expect(row).toMatchObject({ detail: sentence, tone: "warn" });
    const problem = "Its definition on this computer is not complete.";
    expect(sourceRows({ answer: { device: null, problem }, nowMs: NOW })).toMatchObject([
      { detail: problem, tone: "warn" },
    ]);
  });

  it("warns of what went missing whatever the last run did, until a person has seen it", async () => {
    vi.mocked(deviceSourceSeen).mockResolvedValue(null);
    const connected = {
      kind: "connected" as const,
      atMs: NOW,
      sentence: "Omi is still connected. Turn Bluetooth off and on, or it may record nothing.",
    };
    const [first, missing, held] = rows({ warnings: [MISSING, connected] });
    expect(first).toMatchObject({ detail: "2 new recordings.", tone: "warn" });
    expect(missing).toMatchObject({
      title: "About 40 minutes did not arrive",
      detail: "They are lost, or another app took them.",
      tone: "warn",
      actsStay: true,
    });
    expect(held).toMatchObject({ title: "Omi is still connected", tone: "warn" });
    expect(held?.acts).toBeUndefined();
    await missing?.acts?.[0]?.run();
    expect(deviceSourceSeen).toHaveBeenCalledExactlyOnceWith("missing", NOW);
    // A background service from before says nothing of warnings and of its memory.
    const { warnings: _, room: __, ...before } = OMI;
    const old = sourceRows({
      answer: { device: before as DeviceSourceVm, problem: null },
      nowMs: NOW,
    });
    expect(old[0]).toMatchObject({ tone: "quiet" });
    expect(old).toHaveLength(3);
  });

  it("lets a person put away what is gone, and leaves what a run settles itself", () => {
    const one = (kind: DeviceSourceVm["warnings"][number]["kind"], sentence: string) => ({
      kind,
      atMs: NOW,
      sentence,
    });
    const warnings = [
      MISSING,
      one("overwritten", "About 3 hours were overwritten. Omi was full: sync it more often."),
      one("outstanding", "About 25 minutes are still to come. The next run asks for them."),
      one("connected", "Omi is still connected. Turn Bluetooth off and on."),
    ];
    const acts = rows({ warnings })
      .slice(1, 5)
      .map(({ title, acts }) => [title, acts?.[0]?.label]);
    expect(acts).toEqual([
      ["About 40 minutes did not arrive", "Seen"],
      ["About 3 hours were overwritten", "Seen"],
      ["About 25 minutes are still to come", undefined],
      ["Omi is still connected", undefined],
    ]);
  });

  it("stands on the flag of Devices before any figure", () => {
    const flag = (warnings: DeviceSourceVm["warnings"]) =>
      devicesVm({
        device: { facts: null, failed: false, nowMs: NOW },
        mine: { value: null, failed: null },
        source: { answer: { device: { ...OMI, warnings }, problem: null }, nowMs: NOW },
      })?.reading;
    expect(flag([MISSING])).toEqual({
      tone: "warn",
      text: "About 40 minutes did not arrive",
      icon: "warning",
    });
    expect(flag([])?.tone).toBe("quiet");
  });

  it("says when hardly anything fits any more", () => {
    const room = { freeSeconds: 1_200, capacitySeconds: 31 * 3_600 };
    expect(words({ room })[2]).toEqual(["Room for sound", "Less than an hour of 31 hours free"]);
  });

  it("offers the switch it does not stand on", async () => {
    vi.mocked(deviceSourceAutomatic).mockResolvedValue(null);
    await rows()[1]?.acts?.[0]?.run();
    expect(deviceSourceAutomatic).toHaveBeenLastCalledWith(false);
    const off = rows({
      automatic: false,
      nextMs: null,
      batteryPct: null,
      batteryMs: null,
      room: null,
    });
    expect(off[1]).toMatchObject({ title: "Automatic", detail: "Off. When on, every 2 hours" });
    expect(off).toHaveLength(2);
    await off[1]?.acts?.[0]?.run();
    expect(deviceSourceAutomatic).toHaveBeenLastCalledWith(true);
  });

  it("reads it again right after a press, and passes a refusal on", async () => {
    vi.mocked(deviceSource).mockResolvedValue({ device: OMI, problem: null });
    showPlaces(["devices"]);
    const stop = deviceSourceSignal.subscribe(() => {});
    await vi.waitFor(() => expect(deviceSourceSignal.get().answer.device?.name).toBe("Omi"));
    const before = vi.mocked(deviceSource).mock.calls.length;
    vi.mocked(deviceSourceSync).mockResolvedValue("It is syncing already.");
    expect(await rows()[0]?.acts?.[0]?.run()).toBe("It is syncing already.");
    expect(vi.mocked(deviceSource).mock.calls.length).toBe(before + 1);
    stop();
  });

  it("makes no row of a question that failed, unless a device was seen here before", async () => {
    // An older background service does not know the question.
    vi.mocked(deviceSource).mockRejectedValue(new Error("no such operation"));
    showPlaces(["devices"]);
    let stop = deviceSourceSignal.subscribe(() => {});
    await vi.waitFor(() => expect(deviceSourceSignal.get().nowMs).toBeGreaterThan(0));
    expect(sourceRows(deviceSourceSignal.get())).toEqual([]);
    stop();
    vi.mocked(deviceSource).mockResolvedValueOnce({ device: OMI, problem: null });
    stop = deviceSourceSignal.subscribe(() => {});
    await vi.waitFor(() => expect(deviceSourceSignal.get().answer.device?.name).toBe("Omi"));
    vi.mocked(deviceSourceSync).mockResolvedValue(null);
    await rows()[0]?.acts?.[0]?.run();
    expect(deviceSourceSignal.get().answer.problem).toBe("What it does now could not be read.");
    stop();
  });

  it("logs a question that fails alike each time once", async () => {
    vi.useFakeTimers();
    vi.mocked(deviceSource).mockRejectedValue(new Error("not in this window"));
    showPlaces(["notifications"]);
    const stop = deviceSourceSignal.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(5 * MINUTE);
    expect(vi.mocked(deviceSource).mock.calls.length).toBeGreaterThan(3);
    expect(frontendErrorReport).toHaveBeenCalledOnce();
    stop();
    vi.useRealTimers();
  });

  it("stands on the Devices stone, after this computer", () => {
    const vm = devicesVm({
      device: { facts: null, failed: false, nowMs: NOW },
      mine: { value: null, failed: null },
      source: { answer: { device: OMI, problem: null }, nowMs: NOW },
    });
    const ids = vm?.face?.rows.map(({ id }) => id) ?? [];
    expect(ids[0]).toBe("device:this");
    expect(ids.slice(-4)).toEqual(["source", "source:automatic", "source:room", "source:battery"]);
  });

  it("has its Sync on the folder itself, with how the run goes, in the drive that has the node", () => {
    const running = { words: "Copying from Omi", percent: 40 };
    const strip = (device: DeviceSourceVm | null) =>
      devicesVm({
        device: { facts: null, failed: false, nowMs: NOW },
        mine: { value: null, failed: null },
        source: { answer: { device, problem: null }, nowMs: NOW },
        at: [{ domain: "alpha", server: "https://hq.example", node: "a-dev" }],
      });
    const face = strip({ ...OMI, running })?.within?.(["alpha"])?.face;
    // Its own line, and the computer's as it was.
    expect(face?.lead).toMatch(/^Your devices/);
    const parts = (one: typeof face) => one?.rows.filter(({ part }) => part !== undefined);
    expect(parts(face)).toEqual([
      expect.objectContaining({ title: "Omi", detail: "Copying from Omi, 40%", tone: "live" }),
    ]);
    expect(face?.acts[0]).toMatchObject({ label: "Sync Omi", off: "It is syncing already." });
    // Little room, and its name stands before it: the whole sentence is under All of Devices.
    for (const [sentence, short] of [
      [
        "Omi did not answer. It is out of reach, or another app is connected to it.",
        "Did not answer.",
      ],
      [
        "Omi holds about 39 minutes. It is set up here to be looked at only.",
        "Holds about 39 minutes.",
      ],
      ["The copy from Omi ended early. What came is kept.", "The copy from Omi ended early."],
      ["2 new recordings.", "2 new recordings."],
    ]) {
      const last = { endedMs: NOW, end: "done" as const, recordings: 0, sentence: sentence ?? "" };
      expect(parts(strip({ ...OMI, last })?.within?.(["alpha"])?.face)?.[0]?.detail).toBe(short);
      expect(rows({ last })[0]?.detail).toBe(sentence);
    }
    const lost = parts(strip({ ...OMI, warnings: [MISSING] })?.within?.(["alpha"])?.face)?.[0];
    expect(lost).toMatchObject({
      detail: "About 40 minutes did not arrive.",
      tone: "warn",
    });
    expect(strip(OMI)?.within?.(["beta"])).toBeNull();
    // Without a device it says what it always did.
    expect(parts(strip(null)?.within?.(["alpha"])?.face)).toEqual([]);
  });

  it("words an interval as a person would", () => {
    expect([15, 60, 90, 360].map(everyWords)).toEqual([
      "every 15 minutes",
      "every hour",
      "every 90 minutes",
      "every 6 hours",
    ]);
  });
});
