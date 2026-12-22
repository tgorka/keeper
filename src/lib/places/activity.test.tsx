import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  agentsSessionsSubscribe: vi.fn(async () => "sessions"),
  agentsSessionsUnsubscribe: vi.fn(async () => undefined),
  jobsSubscribe: vi.fn(async () => "jobs"),
  jobsUnsubscribe: vi.fn(async () => undefined),
  deviceFacts: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import {
  type AgentSessionRowVm,
  agentsSessionsSubscribe,
  deviceFacts,
  type JobsVm,
  type JobVm,
  jobsSubscribe,
  jobsUnsubscribe,
} from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { ActivityPlace, type ActivityRead, activityVm, ageWords } from "./activity";
import { publishedStore, showPlaces } from "./published";
import { DEVICE_EVERY_MS } from "./signals";
import { jobName } from "./work";

const NOW = Date.UTC(2026, 11, 22, 12);
const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;

function session(sessionId: string, over: Partial<AgentSessionRowVm> = {}): AgentSessionRowVm {
  return {
    database: "tgdrive",
    sessionId,
    title: "Harbor plan",
    titleWrite: { state: "settled" } as never,
    displayName: "Nixi · Harbor plan",
    handle: `nixi-${sessionId}`,
    createdAtMs: NOW - DAY,
    trust: "Trusted",
    instances: [],
    agentActor: "nixi",
    agentName: "Nixi",
    agentMark: "N",
    archived: false,
    lastActivityMs: NOW - MINUTE,
    attention: "working",
    choosesDrives: false,
    choosesModel: false,
    ...over,
  };
}

function job(id: string, state: JobVm["state"], over: Partial<JobVm> = {}): JobVm {
  return {
    id,
    kind: "files.import",
    state,
    attempts: 1,
    maxAttempts: 3,
    runsOn: "server",
    ranOn: { clientId: "c", name: "keeper-hq worker" },
    submitter: { actorId: "ana", name: "Ana", client: { clientId: "m", name: "asteria" } },
    submittedAtMs: NOW - 10 * MINUTE,
    updatedAtMs: NOW - 5 * MINUTE,
    endedAtMs: state === "claimed" ? null : NOW - 5 * MINUTE,
    cancelRequestedAtMs: null,
    result: null,
    failure:
      state === "failed" || state === "dead"
        ? { code: "files.import.moved", sentence: "The folder moved." }
        : null,
    waiting: null,
    cancel: null,
    ...over,
  };
}

const jobs = (...all: JobVm[]): JobsVm => ({
  domains: [{ domain: "neuradrive", freshness: "current", asOfMs: NOW, jobs: all, pending: [] }],
});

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

const vmOf = (over: Partial<ActivityRead> = {}) =>
  activityVm(
    {
      agents: { value: [], failed: null },
      jobs: { value: jobs(), failed: null },
      device: { facts: FACTS, failed: false, nowMs: NOW },
      ...over,
    },
    NOW,
  );
const detail = (vm: PlaceVm, id: string) => vm.face.rows.find((row) => row.id === id)?.detail;

describe("activityVm", () => {
  it("lets a failed job win over agents at work, and lists them all", () => {
    const vm = vmOf({
      agents: {
        value: [
          session("1", { lastActivityMs: NOW - 2 * MINUTE }),
          session("2", { agentName: "Ferry", title: " " }),
          session("3", { attention: "doneUnread" }),
        ],
        failed: null,
      },
      jobs: {
        value: jobs(job("j1", "claimed", { attempts: 2 }), job("j2", "failed")),
        failed: null,
      },
    });
    expect(vm.reading).toMatchObject({ tone: "warn", text: "1 job failed" });
    expect(vm.face.rows.slice(0, 4).map(({ title, detail }) => [title, detail])).toEqual([
      ["Ferry", "Working on nixi-2"],
      ["Nixi", "Working on Harbor plan"],
      ["Files import", "Running on keeper-hq worker, attempt 2 of 3"],
      ["Files import", "Failed: The folder moved."],
    ]);
  });

  it("says what runs when nothing failed", () => {
    const agents = { value: [session("1"), session("2")], failed: null };
    const running = { value: jobs(job("j1", "claimed")), failed: null };
    expect(vmOf({ agents, jobs: running }).reading).toMatchObject({
      tone: "live",
      text: "2 agents working",
    });
    expect(vmOf({ jobs: running }).reading).toMatchObject({ tone: "live", text: "1 job running" });
    expect(vmOf().reading).toMatchObject({ tone: "quiet", text: "Quiet" });
  });

  it("does not call a job running that it only heard of before the domain was lost", () => {
    const [domain] = jobs(job("j1", "claimed")).domains;
    const lost = { domains: [{ ...domain, freshness: "offline" as const }] };
    const vm = vmOf({ jobs: { value: lost, failed: null } });
    expect(vm.reading.text).toBe("Quiet");
    expect(detail(vm, "job:j1")).toBe("Was running when its domain was last in reach");
  });

  it("is never quiet about what it could not read", () => {
    const failed = { value: null, failed: "Your jobs could not be read." };
    const vm = vmOf({ jobs: failed });
    expect(vm.reading).toMatchObject({ tone: "warn", text: "Not checked" });
    expect(vm.face.lead).toBe("Your jobs could not be read.");
    expect(vmOf({ jobs: { value: null, failed: null } }).reading.text).toBe("Checking");
  });

  it("speaks of a failure for a day, lists it for a week, and then lets it go", () => {
    const ended = (ago: number) => ({
      value: jobs(job("j", "dead", { endedAtMs: NOW - ago })),
      failed: null,
    });
    expect(vmOf({ jobs: ended(DAY - 1) }).reading.text).toBe("1 job failed");
    const listed = vmOf({ jobs: ended(2 * DAY) });
    expect(listed.reading.text).toBe("Quiet");
    expect(detail(listed, "job:j")).toBe("Gave up: The folder moved.");
    expect(detail(vmOf({ jobs: ended(8 * DAY) }), "job:j")).toBeUndefined();
  });

  it("tells what this device and keeper use", () => {
    const vm = vmOf();
    expect(detail(vm, "device:cpu")).toBe("34% in use");
    expect(detail(vm, "device:memory")).toBe("6.2 of 16 GB in use");
    expect(detail(vm, "device:disk")).toBe("212 GB free of 512 GB");
    expect(detail(vm, "device:keeper")).toBe("2% of the processor, 512 MB of memory");
    expect(vm.face.note).toBe("Read 4 seconds ago.");
  });

  it("is reading before the first answer, and has no rows where keeper cannot ask", () => {
    const first = vmOf({ device: { facts: null, failed: false, nowMs: 0 } });
    expect(detail(first, "device:cpu")).toBe("Reading");
    expect(vmOf({ device: null }).face).toMatchObject({ rows: [], note: null });
  });

  it("says not known, never a zero, of a figure it does not have", () => {
    const none = vmOf({ device: { facts: null, failed: true, nowMs: NOW } });
    const part = vmOf({
      device: {
        facts: {
          ...FACTS,
          cpuPercent: null,
          memoryTotalBytes: null,
          diskFreeBytes: null,
          keeper: [],
        },
        failed: false,
        nowMs: NOW,
      },
    });
    for (const id of ["device:cpu", "device:memory", "device:disk", "device:keeper"]) {
      expect(detail(none, id)).toBe("not known");
    }
    expect(none.face.note).toBe("What this device uses could not be read.");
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

  it("names a job's kind as a person would", () => {
    expect(jobName("files.extract")).toBe("Reading files");
    expect(jobName("test.annotate")).toBe("Test annotate");
  });
});

describe("ActivityPlace", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "activity");
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW });
    vi.mocked(agentsSessionsSubscribe)
      .mockReset()
      .mockImplementation(async (hear) => {
        hear({ ops: [{ op: "reset", rows: [session("1")] }], total: 1 });
        return "sessions";
      });
    vi.mocked(jobsSubscribe)
      .mockReset()
      .mockImplementation(async (hear) => {
        hear(jobs());
        return "jobs";
      });
    vi.mocked(jobsUnsubscribe).mockClear();
    vi.mocked(deviceFacts)
      .mockReset()
      .mockImplementation(async () => ({ ...FACTS, atMs: Date.now() }));
    agentSessionsStore.setState({ rows: [], loaded: false, error: null });
    platformStore.setState({ disclosure: null });
    showPlaces(["activity"]);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("asks what the device uses only while a person sees it, and at once when they do", async () => {
    showPlaces(["messages"]);
    render(<ActivityPlace />);
    await later(MINUTE);
    expect(place()?.reading.text).toBe("1 agent working");
    expect(deviceFacts).not.toHaveBeenCalled();
    act(() => showPlaces(["messages", "activity"]));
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
    act(() => showPlaces(["activity"]));
    expect(place()?.face.note).toBe("Last read 8 minutes ago.");
    answer({ ...FACTS, atMs: Date.now() });
    await later(0);
    expect(place()?.face.note).toBe("Read just now.");
  });

  it("asks a phone nothing about itself", async () => {
    platformStore.setState({
      disclosure: { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" },
    });
    render(<ActivityPlace />);
    await later(MINUTE);
    expect(deviceFacts).not.toHaveBeenCalled();
    expect(place()?.face.rows.map(({ id }) => id)).toEqual(["agent:tgdrive:1"]);
    expect(place()?.face.note).toBeNull();
  });

  it("tells when the device stopped answering, and stops with the map", async () => {
    const { unmount } = render(<ActivityPlace />);
    await later(0);
    expect(place()?.reading.text).toBe("1 agent working");
    expect(place()?.face.note).toBe("Read just now.");
    await later(DEVICE_EVERY_MS * 2);
    expect(deviceFacts).toHaveBeenCalledTimes(3);
    vi.mocked(deviceFacts).mockRejectedValue(new Error("no answer"));
    await later(8 * MINUTE);
    expect(place()?.face.note).toBe("Last read 8 minutes ago.");
    expect(detail(place() as PlaceVm, "device:cpu")).toBe("34% in use");
    unmount();
    const asked = vi.mocked(deviceFacts).mock.calls.length;
    await later(MINUTE);
    expect(deviceFacts).toHaveBeenCalledTimes(asked);
    expect(jobsUnsubscribe).toHaveBeenCalledWith("jobs");
  });

  it("asks again for a stream that did not open", async () => {
    vi.mocked(jobsSubscribe).mockRejectedValueOnce({ code: "internal", message: "Not yet." });
    agentSessionsStore.setState({ rows: [], loaded: true });
    render(<ActivityPlace />);
    await later(0);
    expect(place()?.face.lead).toBe("Not yet.");
    await later(30_000);
    expect(place()?.face.lead).toBeNull();
  });

  it("opens the conversation of an agent, and the jobs in Settings", async () => {
    vi.mocked(jobsSubscribe).mockImplementation(async (hear) => {
      hear(jobs(job("j", "claimed")));
      return "jobs";
    });
    render(<ActivityPlace />);
    await later(0);
    const press = (id: string) => {
      const target = place()?.face.rows.find((row) => row.id === id)?.target;
      if (target?.to !== "elsewhere") throw new Error(`${id} does not leave the map`);
      act(() => target.run());
    };
    press("agent:tgdrive:1");
    expect(primaryViewStore.getState().view).toBe("agents");
    expect(agentSessionsStore.getState().selected).toEqual({ database: "tgdrive", sessionId: "1" });
    press("job:j");
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "jobs", focusId: null });
  });
});
