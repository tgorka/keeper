import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  jobsSubscribe: vi.fn(),
  jobsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  type JobCommandVm,
  type JobsVm,
  type JobVm,
  jobsSubscribe,
  jobsUnsubscribe,
} from "@/lib/ipc/client";
import type { JobsFreshness } from "@/lib/ipc/gen/JobsFreshness";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { JobsPlace, jobsVm } from "./jobs";
import type { NodeAt } from "./module-nodes";
import { publishedStore, showPlaces } from "./published";
import { jobName } from "./work";

const NOW = Date.UTC(2026, 11, 22, 12);
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const AT: readonly NodeAt[] = [{ domain: "alpha", server: "https://hq.example", node: "a-jobs" }];

function job(id: string, state: JobVm["state"], over: Partial<JobVm> = {}): JobVm {
  return {
    id,
    kind: "files.import",
    state,
    attempts: 1,
    maxAttempts: 3,
    runsOn: "server",
    ranOn: { clientId: "c", name: "keeper-hq worker" },
    submitter: { actorId: "ada", name: "Ada", client: { clientId: "m", name: "laptop" } },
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
    note: null,
    canCancel: false,
    ...over,
  };
}

const asked = (jobId: string, over: Partial<JobCommandVm> = {}): JobCommandVm => ({
  requestId: `r-${jobId}`,
  descriptor: "jobs.submit",
  jobId,
  kind: "okf.describe",
  state: "pending",
  sentence: "Waits to reach the server.",
  code: null,
  queuedAtMs: NOW - MINUTE,
  ...over,
});
const domain = (
  name: string,
  jobs: JobVm[],
  over: { freshness?: JobsFreshness; asOfMs?: number | null; pending?: JobCommandVm[] } = {},
): JobsVm["domains"][number] => ({
  domain: name,
  freshness: "current",
  asOfMs: NOW,
  pending: [],
  jobs,
  ...over,
});
const jobs = (...all: JobVm[]): JobsVm => ({ domains: [domain("alpha", all)] });
const vmOf = (value: JobsVm | null, failed: string | null = null) =>
  jobsVm({ jobs: { value, failed }, nowMs: NOW }) as PlaceVm;
const detail = (vm: PlaceVm, id: string) => vm.face.rows.find((row) => row.id === id)?.detail;

describe("jobsVm", () => {
  it("lets a failed job win over what runs, and lists them all", () => {
    const vm = vmOf(
      jobs(job("j1", "claimed", { attempts: 2 }), job("j2", "failed"), job("j3", "queued")),
    );
    expect(vm.reading).toMatchObject({ tone: "warn", text: "1 job failed" });
    expect(vm.face.rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["Files import", "Running on keeper-hq worker, attempt 2 of 3"],
      ["Files import", "Failed: The folder moved."],
      ["Files import", "Waiting"],
    ]);
    expect(vm.face.links).toMatchObject([{ id: "notifications", verb: "Raises" }]);
  });

  it("says what runs, what waits, and that nothing does", () => {
    expect(vmOf(jobs(job("j", "claimed"), job("k", "queued"))).reading).toMatchObject({
      tone: "live",
      text: "1 job running",
    });
    expect(vmOf(jobs(job("j", "queued"), job("k", "queued"))).reading).toMatchObject({
      tone: "quiet",
      text: "2 jobs waiting",
    });
    const idle = vmOf(jobs(job("j", "succeeded")));
    expect(idle.reading).toMatchObject({ tone: "quiet", text: "None running" });
    expect(idle.face).toMatchObject({ rows: [], empty: "No job runs or waits.", lead: null });
  });

  it("counts what was asked for here and is not listed yet, once, as graph.level does", () => {
    const pending = [
      asked("j1"),
      asked("j2"),
      asked("j3", { state: "refused" }),
      asked("j1", { requestId: "r-cancel", descriptor: "jobs.cancel", kind: null }),
    ];
    const vm = vmOf({ domains: [domain("alpha", [job("j1", "queued")], { pending })] });
    expect(vm.reading.text).toBe("2 jobs waiting");
    expect(vm.face.rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["Describing documents", "Waits to reach the server."],
      ["Files import", "Waiting"],
    ]);
  });

  it("tells twenty that wait one by one, and how many more there are", () => {
    const many = Array.from({ length: 23 }, (_, at) => job(`j${at}`, "queued"));
    const vm = vmOf(jobs(...many));
    expect(vm.reading.text).toBe("23 jobs waiting");
    expect(vm.face.rows).toHaveLength(21);
    expect(vm.face.rows[20].title).toBe("3 more wait");
  });

  it("speaks of a failure for a day, lists it for a week, and then lets it go", () => {
    const ended = (ago: number) => jobs(job("j", "dead", { endedAtMs: NOW - ago }));
    expect(vmOf(ended(DAY - 1)).reading.text).toBe("1 job failed");
    const listed = vmOf(ended(2 * DAY));
    expect(listed.reading.text).toBe("None running");
    expect(detail(listed, "job:j")).toBe("Gave up: The folder moved.");
    expect(detail(vmOf(ended(8 * DAY)), "job:j")).toBeUndefined();
  });

  it("speaks no more of a failure the same job made good, and says so in its week", () => {
    const vm = vmOf(jobs(job("j", "failed", { madeGood: true })));
    expect(vm.reading).toMatchObject({ tone: "quiet", text: "None running" });
    expect(vm.face.rows[0]).toMatchObject({
      tone: "quiet",
      detail: "Failed: The folder moved. A later run succeeded.",
    });
  });

  it("tells a drive out of reach by its age, and never that nothing runs there (E05-REQ-06)", () => {
    const offline = (asOfMs: number | null, ...all: JobVm[]) =>
      domain("alpha", all, { freshness: "offline", asOfMs });
    const old = vmOf({ domains: [offline(NOW - 2 * HOUR, job("j", "claimed"))] });
    expect(old.reading).toMatchObject({ text: "Last heard 2 hours ago", unknown: "now" });
    expect(detail(old, "job:j")).toBe("Was running when its domain was last in reach");
    // On a drive's node the lead is what stands beside the reading.
    expect(old.face.lead).toBe("alpha is out of reach: its jobs are as they were 2 hours ago.");
    expect(vmOf({ domains: [offline(NOW)] }).face.empty).toBe("No job is known to run or wait.");

    const never = vmOf({ domains: [offline(null)] });
    expect(never.reading.text).toBe("Not known");
    expect(never.face.lead).toBe("What the jobs of alpha do is not known on this device now.");

    const partly = vmOf({ domains: [offline(NOW - HOUR), domain("beta", [])] });
    expect(partly.reading).toMatchObject({ text: "None running in reach", unknown: "now" });

    // A failure of a drive out of reach is told with how old that is.
    const failed = vmOf({ domains: [offline(NOW - 2 * HOUR, job("j", "failed"))] });
    expect(failed.within?.(["alpha"])).toMatchObject({
      reading: { text: "1 job failed" },
      face: { lead: "alpha is out of reach: its jobs are as they were 2 hours ago." },
    });
  });

  it("does not call a drive idle whose jobs were not read: the answer leaves it out (E05-REQ-06)", () => {
    // As keeper answers when it starts out of reach of its server.
    const none = { value: { domains: [] }, failed: null };
    const vm = jobsVm({ jobs: none, nowMs: NOW, at: AT }) as PlaceVm;
    expect(vm.reading).toMatchObject({ text: "Not known", unknown: "now" });
    expect(vm.face).toMatchObject({
      lead: "What the jobs of alpha do is not known on this device now.",
      empty: "No job is known to run or wait.",
    });
    expect(vm.within?.(["alpha"])?.reading.text).toBe("Not known");
    // One of two is missing: the other's answer does not speak for it.
    const half = vmOf({ domains: [domain("beta", [])] });
    expect(half.within?.(["alpha", "beta"])?.reading.text).toBe("None running in reach");
    expect(half.within?.(["alpha"])?.reading.text).toBe("Not known");
    expect(half.within?.(["beta"])?.reading.text).toBe("None running");
  });

  it("shows workflow.run jobs with their parsed step and question in words, never raw JSON", () => {
    const vm = vmOf(
      jobs(
        job("j-wf", "claimed", {
          kind: "workflow.run",
          ranOn: { clientId: "c-remote", name: "runner-node" },
          note: "confirm-archive — Archive 12 notes?",
          workflow: {
            workflowName: "nightly-sync",
            version: "2",
            runId: "wf-1",
            state: "waiting",
            step: "confirm-archive",
            question: { id: "q-1", prompt: "Archive 12 notes?" },
            links: [],
            proposals: [],
          },
        }),
      ),
    );
    expect(vm.face.rows[0]).toMatchObject({
      title: "Workflow run",
      detail: "confirm-archive — Archive 12 notes? · on runner-node",
    });
    expect(vm.face.rows[0].detail).not.toContain("{");
  });

  it("is never quiet about what it could not read", () => {
    const vm = vmOf(null, "Your jobs could not be read.");
    expect(vm.reading).toMatchObject({ tone: "warn", text: "Not checked" });
    expect(vm.face).toMatchObject({
      lead: "Your jobs could not be read.",
      empty: "What runs is not known.",
    });
    expect(vmOf(null).reading.text).toBe("Checking");
  });

  it("is not here where no drive could have a job, unless one has the node", () => {
    expect(vmOf({ domains: [] })).toBeNull();
    const heard = { value: { domains: [] }, failed: null };
    expect(jobsVm({ jobs: heard, nowMs: NOW, at: AT })?.folders).toEqual([
      "keeper://d/alpha/node/a-jobs",
    ]);
  });

  it("says on one drive's node what is that drive's (E05-REQ-07)", () => {
    const vm = vmOf({
      domains: [
        domain("alpha", [job("j1", "claimed")]),
        domain("beta", [job("j2", "failed")], { freshness: "offline" }),
      ],
    });
    expect(vm.reading.text).toBe("1 job failed");
    expect(vm.face.rows.map(({ drive }) => drive?.domain)).toEqual(["alpha", "beta"]);
    const alone = vm.within?.(["alpha"]);
    expect(alone?.reading.text).toBe("1 job running");
    expect(alone?.face.rows.map(({ id }) => id)).toEqual(["job:j1"]);
    expect(JSON.stringify(alone)).not.toContain("beta");
    expect(vm.within?.(["alpha", "beta"])?.reading).toEqual(vm.reading);
  });

  it("names a job's kind as a person would", () => {
    expect(jobName("files.extract")).toBe("Reading files");
    expect(jobName("test.annotate")).toBe("Test annotate");
    expect(jobName("workflow.run")).toBe("Workflow run");
  });

  it("shows the current step for running and waiting jobs, including unknown kinds (C5-REQ-05)", () => {
    const vm = vmOf(
      jobs(
        job("j1", "claimed", {
          kind: "workflow.run",
          note: "Drafting reply",
          ranOn: { clientId: "n1", name: "runner-a" },
        }),
        job("j2", "claimed", {
          kind: "workflow.run",
          note: "Waiting for answer",
          ranOn: null,
          attempts: 2,
          maxAttempts: 3,
        }),
        job("j3", "queued", {
          kind: "custom.batch_run",
          note: "Paused after batch 1",
          waiting: "waits for a server worker",
        }),
        job("j4", "claimed", {
          kind: "workflow.run",
          note: "Still running step",
          cancelRequestedAtMs: NOW - MINUTE,
          cancel: "Cancel requested: it ends at the attempt's next renewal.",
        }),
      ),
    );
    expect(vm.face.rows.map(({ id, title, detail }) => [id, title, detail])).toEqual([
      ["job:j1", "Workflow run", "Drafting reply · on runner-a"],
      ["job:j2", "Workflow run", "Waiting for answer · attempt 2 of 3"],
      ["job:j4", "Workflow run", "Cancel requested: it ends at the attempt's next renewal."],
      ["job:j3", "Custom batch run", "Paused after batch 1 · waits for a server worker"],
    ]);
  });

  it("offers Cancel only when Rust says canCancel, and calls jobs.cancel (C5-REQ-05)", async () => {
    const call = vi.fn<CoreClient["call"]>(async () => ({
      domain: "alpha",
      descriptor: "jobs.cancel",
      request_id: "r1",
      job_id: "j1",
      outcome: "accepted",
      sentence: "Accepted: the job shows here after the next sync.",
    }));
    resetCoreClientForTest({ call } as unknown as CoreClient);
    try {
      const vm = vmOf(
        jobs(
          job("j1", "claimed", { canCancel: true }),
          job("j2", "claimed", { canCancel: false }),
          job("j3", "queued", { canCancel: true }),
          job("j4", "failed", { canCancel: false }),
        ),
      );
      const rowOf = (id: string) => vm.face.rows.find((r) => r.id === id);
      expect(rowOf("job:j1")?.acts).toMatchObject([
        { id: "cancel", label: "Cancel", icon: "stop" },
      ]);
      expect(rowOf("job:j3")?.acts).toMatchObject([
        { id: "cancel", label: "Cancel", icon: "stop" },
      ]);
      expect(rowOf("job:j2")?.acts).toBeUndefined();
      expect(rowOf("job:j4")?.acts).toBeUndefined();

      const accepted = await rowOf("job:j1")?.acts?.[0].run();
      expect(accepted).toBeNull();
      expect(call).toHaveBeenCalledWith("jobs.cancel", { job_id: "j1" });

      call.mockResolvedValueOnce({
        domain: "alpha",
        descriptor: "jobs.cancel",
        request_id: "r2",
        job_id: "j3",
        outcome: "refused",
        code: "forbidden",
        sentence: "Only the submitter may cancel this job.",
      });
      const refused = await rowOf("job:j3")?.acts?.[0].run();
      expect(refused).toBe("Only the submitter may cancel this job.");
    } finally {
      resetCoreClientForTest();
    }
  });
});

describe("JobsPlace", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "jobs");
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
  let hear: (next: JobsVm) => void;

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW });
    vi.mocked(jobsSubscribe)
      .mockReset()
      .mockImplementation(async (heard) => {
        hear = heard;
        heard(jobs(job("j", "claimed")));
        return "jobs";
      });
    vi.mocked(jobsUnsubscribe).mockClear();
    showPlaces(["jobs"]);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("lets an age grow while a person sees it, with nothing new to hear", async () => {
    const { unmount } = render(<JobsPlace at={AT} />);
    await later(0);
    expect(place()?.reading.text).toBe("1 job running");
    act(() =>
      hear({ domains: [domain("alpha", [], { freshness: "offline", asOfMs: Date.now() })] }),
    );
    await later(5 * MINUTE);
    expect(place()?.reading.text).toBe("Last heard 5 minutes ago");
    unmount();
    expect(place()).toBeUndefined();
    expect(jobsUnsubscribe).toHaveBeenCalledWith("jobs");
  });

  it("lets a failure go after its day while only Activity's flag is in sight", async () => {
    showPlaces(["activity"]);
    render(<JobsPlace at={AT} />);
    await later(0);
    act(() => hear(jobs(job("j", "failed", { endedAtMs: Date.now() - DAY + 3 * MINUTE }))));
    expect(place()?.reading.text).toBe("1 job failed");
    await later(4 * MINUTE);
    expect(place()?.reading.text).toBe("None running");
  });

  it("asks again for a stream that did not open", async () => {
    vi.mocked(jobsSubscribe).mockRejectedValueOnce({ code: "internal", message: "Not yet." });
    render(<JobsPlace at={AT} />);
    await later(0);
    expect(place()?.face.lead).toBe("Not yet.");
    await later(30_000);
    expect(place()?.face.lead).toBeNull();
  });

  it("leads to the jobs in Settings, from a row and from the stone", async () => {
    render(<JobsPlace at={AT} />);
    await later(0);
    const opened = () => [
      primaryViewStore.getState().view,
      settingsUiStore.getState().reveal?.section,
    ];
    const target = place()?.face.rows[0].target;
    if (target?.to !== "elsewhere") throw new Error("a job does not leave the map");
    act(() => target.run());
    expect(opened()).toEqual(["settings", "jobs"]);
    primaryViewStore.getState().setView("home");
    settingsUiStore.getState().clearReveal();
    await act(async () => void (await place()?.face.acts[0].run()));
    expect(opened()).toEqual(["settings", "jobs"]);
  });
});
