/**
 * Settings › Sync & drives › Jobs (story 122.4, UX-DR-E122-1; story 5.2, C5-REQ-05): the jobs of
 * every domain this person holds, as Rust's view model says them.
 *
 * Renders `JobsVm` only; every sentence about a job (what it waits for, a cancel requested, a
 * pending command, a refusal, its current step, and whether this person may cancel it) is Rust's —
 * this component adds only labels, layout, and the Cancel button wired to `jobs.cancel`. On every
 * tier, behind no capability.
 */

import { useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import {
  type DomainJobsVm,
  type JobCommandVm,
  type JobsVm,
  type JobVm,
  jobsSubscribe,
  jobsUnsubscribe,
} from "@/lib/ipc/client";
import { cancelJob } from "@/lib/jobs-cancel";

export const JOBS_TITLE = "Jobs";
export const JOBS_NOTE =
  "What runs on your behalf in the domains you belong to: its state, its attempts, where it ran and what it produced. Only your domains are listed.";
export const JOBS_READING = "Reading your jobs…";
export const JOBS_NONE = "No jobs in your domains.";
export const JOBS_READ_FAILED = "Could not read your jobs.";

const STATE_LABEL: Record<JobVm["state"], string> = {
  queued: "Queued",
  claimed: "Running",
  succeeded: "Succeeded",
  failed: "Failed",
  cancelled: "Cancelled",
  dead: "Gave up",
};

export function asOf(ms: number): string {
  return `as of ${new Date(ms).toLocaleString()}`;
}

function JobRow({ job }: { job: JobVm }) {
  const submitterName = job.submitter.name ?? job.submitter.actorId;
  const submitterClient = job.submitter.client.name ?? job.submitter.client.clientId;
  const submittedAt = new Date(job.submittedAtMs).toLocaleString();
  const step = job.note?.trim() || null;
  const [cancelling, setCancelling] = useState(false);
  const [cancelError, setCancelError] = useState<string | null>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    if (!job.canCancel) {
      setCancelError(null);
    }
  }, [job.canCancel]);

  const handleCancel = async () => {
    if (cancelling) return;
    setCancelling(true);
    setCancelError(null);
    const refusal = await cancelJob(job.id);
    if (!mounted.current) return;
    setCancelling(false);
    if (refusal !== null) {
      setCancelError(refusal);
    }
  };

  return (
    <li
      data-job={job.id}
      className="flex min-w-0 flex-col gap-0.5 rounded-md border p-2 [overflow-wrap:anywhere]"
    >
      <div className="flex items-start justify-between gap-2">
        <p>
          <span className="font-medium">{job.kind}</span>
          {" — "}
          <span>{STATE_LABEL[job.state]}</span>
        </p>
        {job.canCancel ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={cancelling}
            onClick={() => void handleCancel()}
          >
            {cancelling ? "Cancelling…" : "Cancel"}
          </Button>
        ) : null}
      </div>
      {step !== null ? <p className="text-xs">Step: {step}</p> : null}
      <p className="text-xs">
        Attempts {job.attempts} of {job.maxAttempts} · runs on {job.runsOn}
      </p>
      {job.ranOn !== null ? (
        <p className="text-xs">Ran on {job.ranOn.name ?? job.ranOn.clientId}</p>
      ) : null}
      <p className="text-xs">
        Submitted by {submitterName} on {submitterClient}, {submittedAt}
      </p>
      {job.endedAtMs !== null ? (
        <p className="text-xs">Ended {new Date(job.endedAtMs).toLocaleString()}</p>
      ) : null}
      {job.result !== null ? (
        <p className="text-xs">
          Result: {job.result.blobId ?? "inline"} ({job.result.bytes} bytes)
        </p>
      ) : null}
      {job.failure !== null ? (
        <p role="note">
          {job.failure.code}
          {job.failure.sentence ? `: ${job.failure.sentence}` : ""}
        </p>
      ) : null}
      {job.waiting ? <p className="text-muted-foreground">{job.waiting}</p> : null}
      {job.cancel ? <p>{job.cancel}</p> : null}
      {cancelError !== null ? (
        <p role="alert" className="text-xs text-destructive">
          {cancelError}
        </p>
      ) : null}
    </li>
  );
}

function PendingRow({ item }: { item: JobCommandVm }) {
  const action = item.descriptor === "jobs.cancel" ? "Cancel" : "Submit";
  return (
    <li
      data-request={item.requestId}
      data-state={item.state}
      className="rounded-md border p-2 [overflow-wrap:anywhere]"
    >
      {action} {item.kind ?? item.jobId}: {item.sentence}
    </li>
  );
}

function DomainSection({ domain }: { domain: DomainJobsVm }) {
  return (
    <section
      aria-label={domain.domain}
      data-domain={domain.domain}
      className="flex min-w-0 flex-col gap-2"
    >
      <h4 className="font-medium">{domain.domain}</h4>
      {domain.freshness === "offline" ? (
        <p role="status" className="text-xs">
          Offline: the last state held{domain.asOfMs !== null ? `, ${asOf(domain.asOfMs)}` : ""}.
        </p>
      ) : null}
      {domain.freshness === "local" ? (
        <p className="text-xs">This domain does not sync on this device.</p>
      ) : null}
      {domain.jobs.length > 0 ? (
        <ul aria-label={`Jobs in ${domain.domain}`} className="flex min-w-0 flex-col gap-2">
          {domain.jobs.map((job) => (
            <JobRow key={job.id} job={job} />
          ))}
        </ul>
      ) : null}
      {domain.pending.length > 0 ? (
        <ul
          aria-label={`Waiting to reach ${domain.domain}`}
          className="flex min-w-0 flex-col gap-1 text-xs"
        >
          {domain.pending.map((item) => (
            <PendingRow key={item.requestId} item={item} />
          ))}
        </ul>
      ) : null}
    </section>
  );
}

function JobsBody({ failed, view }: { failed: boolean; view: JobsVm | null }) {
  if (failed) {
    return <p role="alert">{JOBS_READ_FAILED}</p>;
  }
  if (view === null) {
    return <p>{JOBS_READING}</p>;
  }
  const activeDomains = view.domains.filter((d) => d.jobs.length > 0 || d.pending.length > 0);
  if (activeDomains.length === 0) {
    return <p>{JOBS_NONE}</p>;
  }
  return activeDomains.map((domain) => <DomainSection key={domain.domain} domain={domain} />);
}

export function JobsSection({ open }: { open: boolean }) {
  const id = useId();
  const [view, setView] = useState<JobsVm | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    let subscriptionId: string | null = null;
    setFailed(false);

    jobsSubscribe((next) => {
      if (!cancelled) {
        setView(next);
      }
    })
      .then((subId) => {
        if (cancelled) {
          void jobsUnsubscribe(subId).catch(logFailure("jobs.unsubscribe"));
          return;
        }
        subscriptionId = subId;
      })
      .catch((raw: unknown) => {
        if (cancelled) return;
        logFailure("jobs.subscribe")(raw);
        setFailed(true);
      });

    return () => {
      cancelled = true;
      if (subscriptionId !== null) {
        const subId = subscriptionId;
        subscriptionId = null;
        void jobsUnsubscribe(subId).catch(logFailure("jobs.unsubscribe"));
      }
    };
  }, [open]);

  return (
    <section
      id="settings-jobs"
      aria-labelledby={`${id}-title`}
      aria-busy={!failed && view === null}
      className="flex min-w-0 flex-col gap-3 border-t pt-4 text-sm"
    >
      <h3 id={`${id}-title`} className="font-medium">
        {JOBS_TITLE}
      </h3>
      <p className="text-muted-foreground text-xs">{JOBS_NOTE}</p>
      <JobsBody failed={failed} view={view} />
    </section>
  );
}
