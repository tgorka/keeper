import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  JOBS_NONE,
  JOBS_READ_FAILED,
  JOBS_TITLE,
  JobsSection,
} from "@/components/settings/jobs-section";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { type JobsVm, type JobVm, jobsSubscribe, jobsUnsubscribe } from "@/lib/ipc/client";

vi.mock("@/lib/ipc/client", () => ({
  jobsSubscribe: vi.fn(),
  jobsUnsubscribe: vi.fn(() => Promise.resolve()),
}));

function shows(view: JobsVm): void {
  vi.mocked(jobsSubscribe).mockImplementation(async (on) => {
    on(view);
    return "sub-1";
  });
}

function job(extra: Partial<JobVm> = {}): JobVm {
  return {
    id: "01JOB",
    kind: "test.annotate",
    state: "succeeded",
    attempts: 1,
    maxAttempts: 3,
    runsOn: "server",
    ranOn: { clientId: "w1", name: "server worker" },
    submitter: {
      actorId: "ana",
      name: "Ana",
      client: { clientId: "c-ana", name: "Ana's laptop" },
    },
    submittedAtMs: 1_700_000_000_000,
    updatedAtMs: 1_700_000_000_000,
    endedAtMs: 1_700_000_100_000,
    cancelRequestedAtMs: null,
    result: { blobId: null, bytes: 12 },
    failure: null,
    waiting: null,
    cancel: null,
    note: null,
    canCancel: false,
    ...extra,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  resetCoreClientForTest();
});

describe("JobsSection", () => {
  it("renders what the view model says", async () => {
    shows({
      domains: [
        {
          domain: "neuradrive",
          freshness: "current",
          asOfMs: null,
          jobs: [job()],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    expect(await screen.findByText("test.annotate")).toBeTruthy();
    expect(screen.getByText("Succeeded")).toBeTruthy();
    expect(screen.getByText("Attempts 1 of 3 · runs on server")).toBeTruthy();
    expect(screen.getByText("Ran on server worker")).toBeTruthy();
    expect(screen.getByText(/Submitted by Ana on Ana's laptop/)).toBeTruthy();
    expect(screen.getByText("Result: inline (12 bytes)")).toBeTruthy();
    expect(screen.getByRole("list", { name: "Jobs in neuradrive" })).toBeTruthy();
  });

  it("shows Rust's waiting and cancel sentences verbatim", async () => {
    shows({
      domains: [
        {
          domain: "neuradrive",
          freshness: "current",
          asOfMs: null,
          jobs: [
            job({
              id: "01WAIT",
              state: "queued",
              ranOn: null,
              endedAtMs: null,
              result: null,
              waiting: "waits for a server worker",
            }),
            job({
              id: "01CANCEL",
              state: "claimed",
              endedAtMs: null,
              result: null,
              cancelRequestedAtMs: 1_700_000_050_000,
              cancel: "Cancel requested: it ends at the attempt's next renewal.",
            }),
          ],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    expect(await screen.findByText("waits for a server worker")).toBeTruthy();
    expect(
      screen.getByText("Cancel requested: it ends at the attempt's next renewal."),
    ).toBeTruthy();
    expect(screen.getByText("Running")).toBeTruthy();
  });

  it("shows a pending command with Rust's sentence and never as Succeeded", async () => {
    shows({
      domains: [
        {
          domain: "neuradrive",
          freshness: "current",
          asOfMs: null,
          jobs: [],
          pending: [
            {
              requestId: "r1",
              descriptor: "jobs.submit",
              jobId: "01NEW",
              kind: "test.annotate",
              state: "pending",
              sentence: "Pending: sent, waiting for the server's receipt.",
              code: null,
              queuedAtMs: 1,
            },
          ],
        },
      ],
    });

    render(<JobsSection open />);

    const list = await screen.findByRole("list", { name: "Waiting to reach neuradrive" });
    expect(
      within(list).getByText(
        "Submit test.annotate: Pending: sent, waiting for the server's receipt.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("Succeeded")).toBeNull();
  });

  it("shows the last state held when offline", async () => {
    shows({
      domains: [
        {
          domain: "neuradrive",
          freshness: "offline",
          asOfMs: 1_700_000_000_000,
          jobs: [job()],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    const status = await screen.findByRole("status");
    expect(status.textContent?.startsWith("Offline: the last state held, as of")).toBe(true);
  });

  it("lists only the domains in the view model", async () => {
    shows({
      domains: [
        {
          domain: "neuradrive",
          freshness: "current",
          asOfMs: null,
          jobs: [job()],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    expect(await screen.findByText("neuradrive")).toBeTruthy();
    expect(screen.getByRole("heading", { name: JOBS_TITLE })).toBeTruthy();
    expect(document.body.textContent).not.toContain("tgdrive");
  });

  it("shows the empty state when there are no jobs", async () => {
    shows({
      domains: [
        {
          domain: "neuradrive",
          freshness: "current",
          asOfMs: null,
          jobs: [],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    expect(await screen.findByText(JOBS_NONE)).toBeTruthy();
  });

  it("shows an alert when subscribing fails", async () => {
    vi.mocked(jobsSubscribe).mockRejectedValueOnce(new Error("ipc down"));

    render(<JobsSection open />);

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe(JOBS_READ_FAILED);
  });

  it("unsubscribes on unmount", async () => {
    shows({ domains: [] });

    const { unmount } = render(<JobsSection open />);

    await screen.findByText(JOBS_NONE);
    unmount();

    expect(jobsUnsubscribe).toHaveBeenCalledWith("sub-1");
  });

  it("shows the current step and renders unknown/new kinds sensibly (C5-REQ-05)", async () => {
    shows({
      domains: [
        {
          domain: "alpha",
          freshness: "current",
          asOfMs: null,
          jobs: [
            job({
              id: "01WF",
              kind: "workflow.run",
              state: "claimed",
              endedAtMs: null,
              note: "Step 2: awaiting review",
              result: { blobId: null, bytes: 240 },
              canCancel: true,
            }),
          ],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    expect(await screen.findByText("workflow.run")).toBeTruthy();
    expect(screen.getByText("Running")).toBeTruthy();
    expect(screen.getByText("Step: Step 2: awaiting review")).toBeTruthy();
    expect(screen.getByText("Result: inline (240 bytes)")).toBeTruthy();
  });

  it("offers Cancel only when canCancel is true and calls jobs.cancel (C5-REQ-05)", async () => {
    const call = vi.fn(async () => ({
      domain: "alpha",
      descriptor: "jobs.cancel",
      request_id: "r1",
      job_id: "01MINE",
      outcome: "accepted",
      sentence: "Accepted: the job shows here after the next sync.",
    }));
    resetCoreClientForTest({ call } as unknown as CoreClient);

    shows({
      domains: [
        {
          domain: "alpha",
          freshness: "current",
          asOfMs: null,
          jobs: [
            job({
              id: "01MINE",
              kind: "workflow.run",
              state: "claimed",
              endedAtMs: null,
              result: null,
              canCancel: true,
            }),
            job({
              id: "01OTHER",
              kind: "workflow.run",
              state: "claimed",
              endedAtMs: null,
              result: null,
              canCancel: false,
            }),
          ],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    const list = await screen.findByRole("list", { name: "Jobs in alpha" });
    const items = within(list).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(within(items[0]).getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(within(items[1]).queryByRole("button", { name: "Cancel" })).toBeNull();

    await act(async () => {
      fireEvent.click(within(items[0]).getByRole("button", { name: "Cancel" }));
    });
    expect(call).toHaveBeenCalledWith("jobs.cancel", { job_id: "01MINE" });
  });

  it("shows the refusal sentence when jobs.cancel is refused (C5-REQ-05)", async () => {
    const call = vi.fn(async () => ({
      domain: "alpha",
      descriptor: "jobs.cancel",
      request_id: "r2",
      job_id: "01MINE",
      outcome: "refused",
      code: "forbidden",
      sentence: "Only the submitter may cancel this job.",
    }));
    resetCoreClientForTest({ call } as unknown as CoreClient);

    shows({
      domains: [
        {
          domain: "alpha",
          freshness: "current",
          asOfMs: null,
          jobs: [
            job({
              id: "01MINE",
              state: "queued",
              endedAtMs: null,
              result: null,
              canCancel: true,
            }),
          ],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe("Only the submitter may cancel this job.");
  });

  it("shows an error alert when jobs.cancel rejects with a CoreError", async () => {
    const call = vi.fn(async () => {
      throw {
        code: "INVALID_ARGUMENT",
        reason: "terminal",
        message: "This job has already ended.",
        retryable: false,
      };
    });
    resetCoreClientForTest({ call } as unknown as CoreClient);

    shows({
      domains: [
        {
          domain: "alpha",
          freshness: "current",
          asOfMs: null,
          jobs: [
            job({
              id: "01MINE",
              state: "claimed",
              endedAtMs: null,
              result: null,
              canCancel: true,
            }),
          ],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe("This job has already ended.");
  });

  it("renders workflow.run step and question notes in words rather than raw JSON", async () => {
    shows({
      domains: [
        {
          domain: "alpha",
          freshness: "current",
          asOfMs: null,
          jobs: [
            job({
              id: "01WF",
              kind: "workflow.run",
              state: "claimed",
              endedAtMs: null,
              result: null,
              note: "confirm-archive — Archive 12 notes?",
            }),
          ],
          pending: [],
        },
      ],
    });

    render(<JobsSection open />);

    expect(await screen.findByText("Step: confirm-archive — Archive 12 notes?")).toBeTruthy();
    expect(document.body.textContent).not.toContain('{"state"');
  });
});
