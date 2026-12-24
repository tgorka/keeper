/**
 * The logs of the person's devices on the map (graph-modules E05 S5, D-94): which there are, how old each is,
 * and that they stand on the person's own drive alone. How one opens is `logs-open.test.tsx`, and what is
 * masked in one is Rust's to test (`keeper_core::hq::logs`, `log_ipc.rs`).
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  accountSendLog: vi.fn(),
  logRead: vi.fn(),
  logsList: vi.fn(),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => undefined),
  hqDomainsSubscribe: vi.fn(),
  hqDomainsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));
const invoked = vi.hoisted(() => ({ commands: [] as string[] }));
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn(async (command: string) => {
    invoked.commands.push(command);
    throw new Error("nobody answers");
  }),
}));

import type { PlaceAct, PlaceVm } from "@/components/graph-journey/places/contract";
import RiverView from "@/components/graph-journey/river-view";
import { SEND_LOG_NEEDS_ACCOUNT } from "@/lib/device-log";
import {
  accountSendLog,
  hqDomainsSubscribe,
  hqStatusSubscribe,
  logRead,
  logsList,
} from "@/lib/ipc/client";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import type { LogsVm } from "@/lib/ipc/gen/LogsVm";
import type { SentLogVm } from "@/lib/ipc/gen/SentLogVm";
import { accountStore } from "@/lib/stores/account";
import { deviceFixture, domainsFixture, PEOPLE, statusFixture } from "@/test/hq-status-fixture";
import { NO_PINS, rig, river, shellWith } from "@/test/river-map-rig";
import { growRiver, TOPIC_DRIVES, topicRiver } from "../../../dev/river-fixture";
import { placesPort } from "../../../dev/river-places-fixture";
import { ActivityPlace, activityVm } from "./activity";
import { type MyDevices, myDevices } from "./devices-signal";
import { LOGS_SIGN, loadingPlace } from "./later";
import { logAt } from "./log-at";
import { LogsPlace, type LogsState, logsVm } from "./logs";
import { type DriveLogs, LOGS_EVERY_MS } from "./logs-signal";
import type { NodeAt } from "./module-nodes";
import { offerSettings } from "./module-settings";
import { publishedPlaces, publishedStore, showPlaces } from "./published";
import type { Heard } from "./signals";

const NOW = Date.UTC(2026, 11, 23, 12);
const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const SERVER = "https://hq.example";
const AT: readonly NodeAt[] = ["alpha", "beta"].map((domain) => ({
  domain,
  server: SERVER,
  node: `${domain}-logs`,
}));

const HERE = deviceFixture("laptop", { thisDevice: true });
const DESK = deviceFixture("desk");
const PHONE = deviceFixture("phone");
const heard = (devices: HqDeviceVm[], over = {}): Heard<MyDevices> => ({
  value: myDevices(statusFixture({ devices, ...over })),
  failed: null,
});

const sentBy = (name: string, ago: number | null, over: Partial<SentLogVm> = {}): SentLogVm => ({
  deviceId: `id-${name}`,
  clientId: `ana.${name}`,
  name,
  thisDevice: name === "laptop",
  atMs: ago === null ? null : NOW - ago,
  ...over,
});
const logsOf = (sent: SentLogVm[] | null, over: Partial<LogsVm> = {}): LogsVm => ({
  hereAtMs: NOW - 2 * MINUTE,
  sent: { drive: true, logs: sent },
  ...over,
});
const TWO = logsOf([sentBy("laptop", 5 * 60 * MINUTE), sentBy("desk", DAY)]);
const drive = (logs: LogsVm | null, over: Partial<DriveLogs> = {}): DriveLogs => ({
  domain: "alpha",
  logs,
  failed: null,
  oldMs: null,
  ...over,
});

const SEND: PlaceAct = { id: "send", label: "Send log now", run: () => null };
const vmOf = (drives: DriveLogs[] | null, over: Partial<LogsState> = {}) =>
  logsVm({
    read: { drives, failed: null, nowMs: NOW },
    mine: heard([DESK, HERE, PHONE]),
    send: SEND,
    ...over,
  }) as PlaceVm;
const listed = (vm: Pick<PlaceVm, "face"> | null | undefined) =>
  vm?.face.rows.map(({ title, detail }) => [title, detail]);
/** Which log the row `title` opens. */
const opens = (vm: PlaceVm, title: string) => {
  const target = vm.face.rows.find((row) => row.title === title)?.target;
  return target?.to === "open" ? [target.what.module, logAt(target.what.id)] : null;
};

describe("logsVm", () => {
  it("has a row for this device and for the one that sent its log yesterday, each with its age, and each opens (E05-REQ-15)", () => {
    const vm = vmOf([drive(TWO)], { mine: heard([DESK, HERE]) });
    expect(listed(vm)).toEqual([
      ["laptop", "This device, last line 2 minutes ago, sent 5 hours ago"],
      ["desk", "Sent 1 day ago"],
    ]);
    expect(opens(vm, "laptop")).toEqual(["logs", { domain: "alpha", device: null }]);
    expect(opens(vm, "desk")).toEqual(["logs", { domain: "alpha", device: "id-desk" }]);
    expect(vm.reading).toMatchObject({ tone: "quiet", text: "2 sent, newest 5 hours ago" });
    expect(vm.face.note).toBeNull();
  });

  it("says of a device that never sent one that no log was sent (E05-REQ-15)", () => {
    const vm = vmOf([drive(TWO)]);
    expect(listed(vm)?.[2]).toEqual(["phone", "No log was sent"]);
    expect(opens(vm, "phone")).toBeNull();
    const none = vmOf([drive(logsOf([], { hereAtMs: null }))], { mine: heard([HERE]) });
    expect(listed(none)).toEqual([["laptop", "This device, no log written yet"]]);
    expect(opens(none, "laptop")).toBeNull();
    expect(none.reading.text).toBe("None sent");
  });

  it("lists a log whose device is not in the list, a removed one's, and one without a time", () => {
    const logs = logsOf([
      sentBy("desk", null),
      sentBy("tablet", 3 * DAY),
      sentBy("gone", 4 * DAY, { clientId: null, name: null }),
    ]);
    const vm = vmOf([drive(logs)], { mine: heard([HERE, { ...DESK, revoked: true }, PHONE]) });
    expect(listed(vm)?.slice(1)).toEqual([
      // The log of nobody known may be the phone's.
      ["phone", "Not known"],
      ["desk", "Sent, when is not known, removed"],
      ["tablet", "Sent 3 days ago"],
      ["A device without a name", "Sent 4 days ago"],
    ]);
    expect(vm.reading.text).toBe("3 sent, newest 3 days ago");
  });

  it("does not say that nothing was sent where that is not known (E05-REQ-06)", () => {
    const away = vmOf([drive(logsOf(null))]);
    expect(listed(away)).toEqual([
      ["laptop", "This device, last line 2 minutes ago"],
      ["desk", "Not known"],
      ["phone", "Not known"],
    ]);
    expect(away.reading).toMatchObject({ text: "Not known", unknown: "now" });
    expect(away.face.note).toContain("is not known on this device yet");

    const NOT_READ = "Which logs there are could not be read.";
    const failed = vmOf([drive(null, { failed: NOT_READ })]);
    expect(failed.reading).toMatchObject({ text: "Not known", unknown: "now" });
    expect(failed.face).toMatchObject({ rows: [], empty: "No log is known.", note: NOT_READ });
    const old = vmOf([drive(TWO, { failed: NOT_READ, oldMs: 8 * MINUTE })]);
    expect(old.reading.text).toBe("2 sent, newest 5 hours ago, as of 8 minutes ago");
    expect(old.face.note).toBe(NOT_READ);

    expect(vmOf(null).reading).toMatchObject({ text: "Checking", unknown: "yet" });
    const read = { drives: null, failed: "Your drives could not be read.", nowMs: NOW };
    const unknown = vmOf(null, { read });
    expect(unknown.reading).toMatchObject({ text: "Not known", unknown: "now" });
    expect(unknown.face.note).toContain("Your drives could not be read.");
  });

  it("says where no log can go yet, and why other devices are missing", () => {
    const vm = vmOf([drive(logsOf([], { sent: { drive: false, logs: [] } }))], {
      mine: heard([], { phase: "notPaired", device: null }),
    });
    expect(listed(vm)).toEqual([["This device", "Last line 2 minutes ago"]]);
    expect(vm.face.note).toBe(
      "No device can send its log yet: your drive for logs has not been created. " +
        "Your other devices are not known: this device is not connected to your agents server.",
    );
  });

  it("is nowhere without a drive of the person's own, and says of each only what is sent there", () => {
    expect(vmOf([])).toBeNull();
    const gamma = drive(logsOf([sentBy("desk", 2 * DAY)]), { domain: "gamma" });
    const both = vmOf([drive(TWO), gamma], { mine: heard([HERE, DESK]) });
    expect(both.face.rows.map(({ title, drive }) => [title, drive?.domain])).toEqual([
      ["laptop", undefined],
      ["desk", "alpha"],
      ["desk", "gamma"],
    ]);
    expect(listed(both.within?.(["gamma"]) as PlaceVm)).toEqual([
      ["laptop", "This device, last line 2 minutes ago"],
      ["desk", "Sent 2 days ago"],
    ]);
    expect(both.within?.(["beta"])).toBeNull();
  });
});

const place = () => publishedStore.getState().places.find(({ id }) => id === "logs");
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
let drives: Parameters<typeof domainsFixture>[0] = {};
let sayDrives = (_drives: typeof drives) => {};

beforeEach(() => {
  drives = { alpha: "personal", beta: "group", gamma: "general" };
  invoked.commands = [];
  publishedStore.setState({ places: [] });
  vi.mocked(logsList).mockReset().mockResolvedValue(TWO);
  vi.mocked(logRead).mockReset();
  vi.mocked(accountSendLog).mockReset();
  vi.mocked(hqStatusSubscribe).mockImplementation(async (hear) => {
    hear(statusFixture({ devices: [HERE, DESK, PHONE] }));
    return "status";
  });
  vi.mocked(hqDomainsSubscribe).mockImplementation(async (hear) => {
    sayDrives = (next) => hear(domainsFixture(next));
    sayDrives(drives);
    return "domains";
  });
});
afterEach(() => {
  vi.useRealTimers();
  showPlaces([]);
});

describe("the feed of Logs", () => {
  beforeEach(() => {
    vi.useFakeTimers({ now: NOW });
    showPlaces([]);
  });

  it("stands on the person's own drive alone, and asks of no other (E05-REQ-16, INV-1)", async () => {
    render(<LogsPlace at={AT} />);
    await pass(0);
    expect(place()?.folders).toEqual(["keeper://d/alpha/node/alpha-logs"]);
    expect(place()?.within?.(["beta"])).toBeNull();
    expect(place()?.within?.(["alpha", "beta"])).not.toBeNull();
    expect(vi.mocked(logsList).mock.calls).toEqual([["alpha"]]);
    // Somebody came into it: it is theirs too, so there are no logs any more.
    await act(async () => sayDrives({ alpha: ["personal", PEOPLE.both], beta: "group" }));
    await pass(0);
    expect(place()).toBeUndefined();
    await act(async () => sayDrives({ alpha: ["personal", PEOPLE.unknown] }));
    await pass(0);
    expect(place()).toBeUndefined();
  });

  it("names no logs in a drive of several people while its code is on the way (INV-1)", () => {
    const activity = activityVm({
      agents: { value: [], failed: null },
      parts: [loadingPlace(LOGS_SIGN)],
    });
    expect(listed(activity)).toEqual([["Logs", "Loading"]]);
    expect(activity.within?.(["beta"])?.face.rows).toEqual([]);
  });

  it("reads which logs there are for an hour, no line of one, and writes nothing (INV-5)", async () => {
    render(<LogsPlace at={AT} />);
    await pass(0);
    expect(logsList).toHaveBeenCalledTimes(1);
    await pass(4 * LOGS_EVERY_MS);
    expect(logsList, "nobody looks").toHaveBeenCalledTimes(1);
    act(() => showPlaces(["logs"]));
    await pass(60 * MINUTE);
    expect(logsList).toHaveBeenCalledTimes(2 + (60 * MINUTE) / LOGS_EVERY_MS);
    expect(logRead).not.toHaveBeenCalled();
    expect(accountSendLog).not.toHaveBeenCalled();
    // Every other command of keeper would have come this way.
    expect(invoked.commands).toEqual([]);
  });

  it("keeps what it read with its age when it cannot read again (E05-REQ-06)", async () => {
    render(<LogsPlace at={AT} />);
    act(() => showPlaces(["activity"]));
    await pass(0);
    expect(place()?.reading.text).toBe("2 sent, newest 5 hours ago");
    vi.mocked(logsList).mockRejectedValue(new Error("no answer"));
    await pass(5 * LOGS_EVERY_MS);
    expect(place()?.reading.text).toBe("2 sent, newest 5 hours ago, as of 2 minutes ago");
    expect(listed(place())?.[1]).toEqual(["desk", "Sent 1 day ago"]);
  });

  it("sends this device's log as Settings does, and says what came of it", async () => {
    offerSettings(["logs"]);
    accountStore.setState(accountStore.getInitialState());
    render(<LogsPlace at={AT} />);
    await pass(0);
    const send = () => place()?.face.acts.find(({ id }) => id === "send");
    const press = async () => {
      let refusal: unknown;
      await act(async () => {
        refusal = await send()?.run();
      });
      return refusal;
    };
    expect(send()).toMatchObject({ label: "Send log now", off: SEND_LOG_NEEDS_ACCOUNT });
    const { vm } = accountStore.getState();
    const signedIn = { identity: { login: "ana" }, device: { name: "laptop" } };
    act(() => accountStore.setState({ vm: { ...vm, ...signedIn } as typeof vm }));
    expect(send()?.off).toBeNull();

    const waits = "The log waits on this device: the log's drive has not been created yet.";
    vi.mocked(accountSendLog).mockResolvedValueOnce({ outcome: "waiting", sentence: waits });
    expect(await press()).toBe(waits);
    const sentence = "Sent. This device's log is in your log drive at .keeper-logs/id-laptop.log.";
    vi.mocked(accountSendLog).mockResolvedValueOnce({ outcome: "sent", sentence });
    vi.mocked(logsList).mockResolvedValue(logsOf([sentBy("laptop", 0)]));
    expect(await press()).toBeNull();
    expect(place()?.face.note).toBe(sentence);
    expect(place()?.reading.text).toBe("1 sent, newest just now");
    vi.mocked(accountSendLog).mockRejectedValueOnce("no answer");
    expect(await press()).toBe("keeper could not send this device's log.");
    // What the press before it said is not true of this one.
    expect(place()?.face.note).toBeNull();
    offerSettings([]);
  });
});

describe("Logs on the map", () => {
  const strip = () => river().querySelector<HTMLElement>("[data-place-strip]");
  const open = async (domain: string) => {
    topicRiver();
    for (const at of ["alpha", "beta"]) {
      growRiver.folder(`${at}-logs`, `Logbook of ${at}`, `${at[0]}-root`, {
        module: "logs",
        priority: 1,
      });
    }
    rig({ domains: TOPIC_DRIVES, keep: true });
    const port = { ...placesPort([], NO_PINS), feeds: publishedPlaces, showing: showPlaces };
    const at = TOPIC_DRIVES.map((one) => ({ ...one, node: `${one.domain}-logs` }));
    render(
      <>
        <RiverView shell={shellWith(port)} />
        <LogsPlace at={at} />
        <ActivityPlace at={[]} />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    await waitFor(() => expect(place()?.folders).toEqual(["keeper://d/alpha/node/alpha-logs"]));
    // Two folders of one module are one stone: each drive's is looked at in its own.
    return domain;
  };
  const stone = (title: string) =>
    [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
      (one) => one.querySelector(".journey-title-text")?.textContent === title,
    );

  it("lists them on the node of the person's own drive (E05-REQ-01)", async () => {
    vi.mocked(logsList).mockResolvedValue({
      ...TWO,
      hereAtMs: Date.now() - 2 * MINUTE,
      sent: { drive: true, logs: [sentBy("desk", null, { atMs: Date.now() - DAY })] },
    });
    await open("alpha");
    await waitFor(() => expect(stone("Logbook of alpha")).toBeDefined());
    fireEvent.click(stone("Logbook of alpha")?.querySelector("[data-stone-button]") as HTMLElement);
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("logs"));
    const parts = [...(strip()?.querySelectorAll(".place-strip-part") ?? [])];
    expect(parts.map(({ textContent }) => textContent)).toEqual([
      "laptopThis device, last line 2 minutes ago",
      "deskSent 1 day ago",
      "phoneNo log was sent",
    ]);
    expect(
      within(strip() as HTMLElement).getByRole("button", { name: /Send log now/ }),
    ).toBeDefined();
  });

  it("gives Activity its line (E05-REQ-03)", async () => {
    await open("alpha");
    const activity = publishedStore.getState().places.find(({ id }) => id === "activity");
    const line = activity?.face.rows.find(({ part }) => part === "logs");
    expect(line).toMatchObject({ title: "Logs" });
    expect(line?.detail).toMatch(/^2 sent, newest /);
    expect(activity?.within?.(["beta"])?.face.rows.map(({ part }) => part)).not.toContain("logs");
  });
});
