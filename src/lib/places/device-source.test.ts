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
  take: true,
  fetched: { endedMs: NOW - 5 * MINUTE, end: "done", recordings: 2, sentence: "2 new recordings." },
  said: {
    atMs: NOW - 5 * MINUTE,
    waitingSeconds: 0,
    model: "Omi",
    firmware: "3.0",
    hardware: "5.0",
    charging: false,
    signalDbm: -62,
  },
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
      ["Not connected, on purpose", "In reach 5 minutes ago. keeper connects only to sync"],
      ["Battery", "81%, 5 minutes ago"],
      ["Waiting on Omi", "No sound, 5 minutes ago"],
      ["Room for sound", "About 28 of 31 hours free"],
      ["Last sync, 5 minutes ago", "2 new recordings."],
      ["Automatic", "every 2 hours, next in 2 hours"],
      ["Omi", "Firmware 3.0, hardware 5.0, signal good (-62 dBm)"],
    ]);
    expect(rows()[0]).toMatchObject({ tone: "quiet", atMs: NOW - 5 * MINUTE, actsStay: true });
  });

  it("says how far a run is, and takes no second press meanwhile", () => {
    const running = {
      words: "48 of 120 minutes copied, about 4 minutes left",
      percent: 40,
      connected: true,
    };
    const [row] = rows({ running });
    expect(row).toMatchObject({
      detail: "48 of 120 minutes copied, about 4 minutes left, 40%",
      tone: "live",
      atMs: null,
    });
    expect(row?.acts?.[0]?.off).toBe("It is under way already.");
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
    const { warnings: _, room: __, take: ___, said: ____, fetched: _____, ...before } = OMI;
    const old = sourceRows({
      answer: { device: before as DeviceSourceVm, problem: null },
      nowMs: NOW,
    });
    expect(old[0]).toMatchObject({ tone: "quiet" });
    // Nor of its last fetch, so nothing is said of one.
    expect(old.map(({ title, detail }) => [title, detail])).toEqual([
      ["Omi", "2 new recordings."],
      ["Not connected, on purpose", "In reach 5 minutes ago. keeper connects only to sync"],
      ["Battery", "81%, 5 minutes ago"],
      ["Automatic", "every 2 hours, next in 2 hours"],
    ]);
    expect(old[0]?.acts?.[0]?.label).toBe("Sync now");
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
    expect(words({ room })).toContainEqual([
      "Room for sound",
      "Less than an hour of 31 hours free",
    ]);
  });

  it("offers the switch it does not stand on", async () => {
    const flip = (all: ReturnType<typeof rows>) =>
      all.find(({ id }) => id === "source:automatic")?.acts?.[0]?.run();
    vi.mocked(deviceSourceAutomatic).mockResolvedValue(null);
    await flip(rows());
    expect(deviceSourceAutomatic).toHaveBeenLastCalledWith(false);
    const off = rows({ automatic: false, nextMs: null });
    expect(off.find(({ id }) => id === "source:automatic")).toMatchObject({
      title: "Automatic",
      detail: "Off. When on, every 2 hours",
    });
    await flip(off);
    expect(deviceSourceAutomatic).toHaveBeenLastCalledWith(true);
  });

  it("says look, and not sync, where a run may take nothing", () => {
    const look = rows({ take: false, fetched: null });
    expect(look[0]?.acts?.[0]).toMatchObject({ label: "Look now", icon: "search" });
    expect(look[1]).toMatchObject({
      title: "Set up to look only",
      detail: "A look reads its battery and takes nothing off it",
    });
    expect(look.some(({ id }) => id === "source:fetched")).toBe(false);
    expect(rows()[0]?.acts?.[0]).toMatchObject({ label: "Sync now", icon: "sync" });
    expect(rows().some(({ id }) => id === "source:looks")).toBe(false);
  });

  it("says that it is let go on purpose, when it is connected, and no such thing after a run that went wrong", () => {
    const line = (over: Partial<DeviceSourceVm>) => {
      const row = rows(over).find(({ id }) => id === "source:connection");
      return [row?.title, row?.detail, row?.tone];
    };
    expect(line({})[0]).toBe("Not connected, on purpose");
    const run = { words: "Connecting to Omi", percent: null };
    expect(line({ running: { ...run, connected: false } })).toEqual([
      "Connecting",
      "It must be near, and no other app may hold it",
      "live",
    ]);
    expect(line({ running: { ...run, connected: true } })).toEqual([
      "Connected now",
      "keeper lets go of it as soon as this is done",
      "live",
    ]);
    // While it saves nobody knows, and nothing is said of it.
    expect(line({ running: { ...run, connected: null } })[0]).toBeUndefined();
    const held = { kind: "connected" as const, atMs: NOW, sentence: "Omi is still connected. x" };
    expect(line({ warnings: [held] })).toEqual([
      "Still connected",
      "keeper let go of it, and this computer did not",
      "warn",
    ]);
    expect(line({ warnings: [held], running: { ...run, connected: false } })[0]).toBeUndefined();
    // Whatever went wrong, nobody let go of it on purpose then.
    for (const end of ["failed", "partly"] as const) {
      const last = { endedMs: NOW, end, recordings: 0, sentence: "x" };
      const reached = "In reach 5 minutes ago. keeper connects only to sync";
      expect(line({ last })).toEqual(["Not connected", reached, undefined]);
      expect(line({ last, said: null })[1]).toBe(reached);
    }
    expect(line({ last: null, said: null, batteryMs: null })[1]).toBe(
      "keeper connects only to sync, to save its battery",
    );
  });

  it("says that it charges, and how much waits", () => {
    const said = OMI.said && { ...OMI.said, charging: true, waitingSeconds: 7_500 };
    const all = words({ said });
    expect(all).toContainEqual(["Battery", "81%, charging, 5 minutes ago"]);
    expect(all).toContainEqual(["Waiting on Omi", "2 h 5 min of sound, 5 minutes ago"]);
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
    expect(ids.slice(ids.indexOf("source"))).toEqual([
      "source",
      "source:connection",
      "source:battery",
      "source:waiting",
      "source:room",
      "source:fetched",
      "source:automatic",
      "source:itself",
    ]);
  });

  it("has its Sync on the folder itself, with how the run goes, in the drive that has the node", () => {
    const running = {
      words: "48 of 120 minutes copied, about 4 minutes left",
      percent: 40,
      connected: true,
    };
    const strip = (device: DeviceSourceVm | null) =>
      devicesVm({
        device: { facts: null, failed: false, nowMs: NOW },
        mine: { value: null, failed: null },
        source: { answer: { device, problem: null }, nowMs: NOW },
        at: [{ domain: "alpha", server: "https://hq.example", node: "a-dev" }],
      });
    const face = strip({ ...OMI, running })?.within?.(["alpha"])?.face;
    // Its own line, and the computer's as it was — with no duplicated non-part source* rows or ids.
    expect(face?.lead).toMatch(/^Your devices/);
    const allIds = face?.rows.map(({ id }) => id) ?? [];
    expect(new Set(allIds).size).toBe(allIds.length);
    expect(
      face?.rows.filter(
        ({ part, id }) => part === undefined && (id === "source" || id.startsWith("source:")),
      ),
    ).toEqual([]);
    expect(strip({ ...OMI, running })?.within?.(["alpha"])?.more).toBe(false);
    const parts = (one: typeof face) => one?.rows.filter(({ part }) => part !== undefined);
    expect(parts(face)?.map(({ title, detail }) => [title, detail])).toEqual([
      ["Omi", "48 of 120 minutes copied, about 4 minutes left, 40%"],
      ["Bluetooth", "Connected now"],
      ["Battery", "81%, 5 minutes ago"],
      ["Room", "About 28 of 31 hours free"],
      ["Last sync", "5 minutes ago"],
      ["Next", "in 2 hours"],
    ]);
    expect(parts(face)?.[0]?.tone).toBe("live");
    for (const partRow of parts(face) ?? []) {
      expect(partRow.target).toEqual({ to: "place", id: "devices", own: true });
    }
    const idle = parts(strip(OMI)?.within?.(["alpha"])?.face);
    expect(idle?.slice(1, 4).map(({ title, detail }) => [title, detail])).toEqual([
      ["Bluetooth", "Let go on purpose, in reach 5 minutes ago"],
      ["Battery", "81%, 5 minutes ago"],
      ["Waiting", "No sound, 5 minutes ago"],
    ]);
    const never = {
      ...OMI,
      last: null,
      said: null,
      fetched: null,
      batteryPct: null,
      batteryMs: null,
    };
    expect(parts(strip(never)?.within?.(["alpha"])?.face)?.[1]).toMatchObject({
      title: "Bluetooth",
      detail: "Not connected, on purpose",
    });
    expect(strip({ ...OMI, take: false })?.within?.(["alpha"])?.face?.acts[0]?.label).toBe(
      "Look at Omi",
    );
    expect(face?.acts[0]).toMatchObject({ label: "Sync Omi", off: "It is under way already." });
    // Little room, and its name stands before it: the whole sentence is under All of Devices.
    for (const [sentence, short] of [
      [
        "Omi did not answer. It is out of reach, or another app is connected to it.",
        "Did not answer.",
      ],
      [
        "Looked only: about 39 minutes wait on Omi. Nothing was taken off it.",
        "Looked only: about 39 minutes wait on Omi.",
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
