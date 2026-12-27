/**
 * Pure view model for the Workflows place under Activity on the river map
 * (story 5.4, C5-REQ-10, C5-REQ-11, C5-REQ-12).
 *
 * Combines runs & open questions of this machine's local T3 (`companion.workflows`)
 * with `workflow.run` jobs of the person's domains (`jobs.ls` / `jobs_subscribe`):
 * - Deduplicates a `workflow.run` job and the local T3 run it started (matching
 *   `runId`) into one row.
 * - Orders rows: what needs the person first, then what runs (with its step),
 *   what can be started, and what ended lately.
 * - Every row states where it runs.
 * - Local T3 questions are answered in place (choices as T3 gives them, free text
 *   reason where allowed/required, safe links pressed only by the person).
 * - Remote questions are never answered from here; they lead to that machine's T3
 *   via the safe link in the job's note, opened the way 2.3 opens a linked thread.
 * - Starting checks domain eligibility (role, node placement, runner capability)
 *   BEFORE showing the input form, generates fields from a known schema when one
 *   is available, else checks a <= 16 KiB JSON object, and keeps drafts.
 */
import type {
  PlaceAct,
  PlaceChoice,
  PlaceField,
  PlaceReading,
  PlaceRow,
  PlaceSaid,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { DomainVm } from "@/lib/core/gen/operations";
import { countLabel } from "@/lib/count-label";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { CompanionWorkflowsVm } from "@/lib/ipc/gen/CompanionWorkflowsVm";
import type { DomainJobsVm } from "@/lib/ipc/gen/DomainJobsVm";
import type { JobCommandVm } from "@/lib/ipc/gen/JobCommandVm";
import type { JobsPlacementVm } from "@/lib/ipc/gen/JobsPlacementVm";
import type { JobsVm } from "@/lib/ipc/gen/JobsVm";
import type { JobVm } from "@/lib/ipc/gen/JobVm";
import type { WorkflowJobLinkVm } from "@/lib/ipc/gen/WorkflowJobLinkVm";
import type { WorkflowJobProposalVm } from "@/lib/ipc/gen/WorkflowJobProposalVm";
import type { WorkflowQuestionVm } from "@/lib/ipc/gen/WorkflowQuestionVm";
import type { WorkflowRunVm } from "@/lib/ipc/gen/WorkflowRunVm";
import type { WorkflowSummaryVm } from "@/lib/ipc/gen/WorkflowSummaryVm";
import { KEPT } from "@/lib/typed-fields";
import { WORKFLOWS_SIGN } from "./later";
import type { Heard } from "./signals";
import { jobsIn } from "./within";
import { failureWords } from "./work";
import {
  buildSchemaControls,
  validateJobInputEnvelope,
  validateSchemaFormValues,
  validateWorkflowIdentifier,
  validateWorkflowJsonInput,
  type WorkflowInputSchema,
  type WorkflowStartDraft,
} from "./workflows-form";
import {
  isSafeWebLink,
  isSafeWorkflowLink,
  parseRemoteWorkflowLink,
  type RemoteWorkflowTarget,
} from "./workflows-link";

const WORKFLOW_KIND = "workflow.run";
const WORKFLOW_CAPABILITY = "workflow";
const DAY_MS = 24 * 60 * 60_000;
const ENDED_WINDOW_MS = 7 * DAY_MS;

export const LOCAL_TARGET = "local";

export type WorkflowsMode =
  | { kind: "list" }
  | {
      kind: "answer";
      runId: string;
      name: string;
      choice: string | null;
      reason: string;
      error: string | null;
    }
  | {
      kind: "start";
      /** `LOCAL_TARGET` for this device's T3, or `domain:<name>` for a domain runner. */
      target: string;
      draft: WorkflowStartDraft;
      error: string | null;
    }
  | {
      kind: "detail";
      itemId: string;
    };

export interface LocalWorkflowsRead {
  vm: CompanionWorkflowsVm | null;
  status: CompanionStatusVm | null;
  failed: string | null;
}

export interface WorkflowsGo {
  openStart(target?: string, workflow?: string): void;
  openAnswer(question: WorkflowQuestionVm): void;
  openDetail(itemId: string): void;
  back(): void;
  pickAnswerChoice(choice: string): void;
  editAnswerReason(reason: string): void;
  sendAnswer(): Promise<string | null>;
  pickStartTarget(target: string): void;
  editStartDraft(patch: Partial<WorkflowStartDraft>): void;
  submitStart(): Promise<string | null>;
  cancelLocal(runId: string): Promise<string | null>;
  cancelJob(jobId: string): Promise<string | null>;
  openRemoteWorkflow(target: RemoteWorkflowTarget): Promise<string | null>;
  openLocalRun(runId: string, questionId?: string): Promise<string | null>;
  openLink(href: string): Promise<string | null>;
}

export interface WorkflowsState {
  local: LocalWorkflowsRead;
  jobs: Heard<JobsVm>;
  /** Held domains with their server URL, used to target `jobs.submit`. */
  domains: readonly DomainVm[];
  /** Per-domain node placement & access preflight (`GET /<domain>/jobs/placement`). */
  placements: Readonly<Record<string, JobsPlacementVm | undefined>>;
  /** Optional known JSON Schemas by `domain:workflow` or `workflow` name. */
  schemas?: Readonly<Record<string, WorkflowInputSchema>>;
  mode: WorkflowsMode;
  nowMs: number;
  go: WorkflowsGo;
}

export interface DomainEligibility {
  domain: string;
  server: string | null;
  allowed: boolean;
  /** Reason shown BEFORE the form when submission is not permitted. */
  reason: string | null;
}

/**
 * Determine BEFORE showing a start form whether the person may submit a `workflow.run`
 * job to `domainJobs` (role, node placement, and declared `workflow` runner capability).
 */
export function domainEligibility(
  domainJobs: DomainJobsVm,
  placement: JobsPlacementVm | undefined,
  domains: readonly DomainVm[],
): DomainEligibility {
  const domain = domainJobs.domain;
  const server = domains.find((d) => d.domain === domain)?.server ?? null;
  const capabilities = domainJobs.capabilities ?? [];

  if (placement?.forbidden || placement?.role === "reader") {
    return {
      domain,
      server,
      allowed: false,
      reason: `Only an editor, reviewer or owner of ${domain} can start workflows.`,
    };
  }
  if (placement?.nodePlacement === false) {
    return {
      domain,
      server,
      allowed: false,
      reason: `Node placement is switched off in ${domain}. Ask a domain owner to enable it.`,
    };
  }
  if (!capabilities.includes(WORKFLOW_CAPABILITY)) {
    return {
      domain,
      server,
      allowed: false,
      reason: `No workflow runner is declared in ${domain}.`,
    };
  }
  if (domainJobs.freshness === "local") {
    return {
      domain,
      server,
      allowed: false,
      reason: `${domain} does not sync on this device.`,
    };
  }
  return { domain, server, allowed: true, reason: null };
}

interface ListedWorkflowJob {
  domain: string;
  current: boolean;
  job: JobVm;
  atMs: number;
}

interface UnifiedEndedDetail {
  id: string;
  title: string;
  where: string;
  drive?: { domain: string };
  summary: string | null;
  links: readonly WorkflowJobLinkVm[];
  proposals: readonly WorkflowJobProposalVm[];
  runTarget: RemoteWorkflowTarget | null;
  localRunId: string | null;
}

function isTerminalLocalStatus(status: string): boolean {
  return (
    status === "completed" || status === "stopped" || status === "cancelled" || status === "skipped"
  );
}

function localStepWords(run: WorkflowRunVm): string | null {
  if (run.currentStep?.name?.trim()) {
    return run.currentStep.name.trim();
  }
  if (run.detail?.trim()) {
    return run.detail.trim();
  }
  if (run.doneSteps > 0) {
    return `${run.doneSteps} ${run.doneSteps === 1 ? "step" : "steps"} done`;
  }
  return null;
}

function jobWorkflowTitle(job: JobVm): string {
  const name = job.workflow?.workflowName?.trim();
  if (name) {
    const version = job.workflow?.version?.trim();
    return version ? `${name} v${version}` : name;
  }
  return "Workflow";
}

function jobWhereLabel(domain: string, job: JobVm): string {
  const runner = job.ranOn?.name?.trim();
  if (runner) return `${domain} · on ${runner}`;
  if (job.state === "queued") return `${domain} · ${job.waiting ?? "waiting for runner"}`;
  return domain;
}

function jobStepWords(job: JobVm): string | null {
  const step = job.workflow?.step?.trim();
  if (step) return step;
  const note = job.note?.trim();
  if (note) return note;
  return null;
}

function remoteTargetOfJob(job: JobVm): RemoteWorkflowTarget | null {
  const qUrl = job.workflow?.question?.url;
  const fromQuestion = parseRemoteWorkflowLink(qUrl);
  if (fromQuestion !== null) return fromQuestion;
  const fromNote = parseRemoteWorkflowLink(job.workflow?.url);
  if (fromNote !== null) return fromNote;
  for (const link of job.workflow?.links ?? []) {
    if (link.kind === "run") {
      const parsed = parseRemoteWorkflowLink(link.href);
      if (parsed !== null) return parsed;
    }
  }
  return null;
}

function collectWorkflowJobs(jobs: JobsVm | null): ListedWorkflowJob[] {
  const out: ListedWorkflowJob[] = [];
  for (const domainEntry of jobs?.domains ?? []) {
    for (const job of domainEntry.jobs) {
      if (job.kind !== WORKFLOW_KIND) continue;
      out.push({
        domain: domainEntry.domain,
        current: domainEntry.freshness === "current",
        job,
        atMs: job.endedAtMs ?? job.updatedAtMs,
      });
    }
  }
  return out.sort((a, b) => b.atMs - a.atMs);
}

function pendingWorkflowSubmits(
  jobs: JobsVm | null,
): Array<{ domain: string; asked: JobCommandVm }> {
  const out: Array<{ domain: string; asked: JobCommandVm }> = [];
  for (const domainEntry of jobs?.domains ?? []) {
    for (const cmd of domainEntry.pending) {
      if (cmd.kind !== WORKFLOW_KIND || cmd.state === "refused") continue;
      if (domainEntry.jobs.some((j) => j.id === cmd.jobId)) continue;
      out.push({ domain: domainEntry.domain, asked: cmd });
    }
  }
  return out;
}

function schemaFor(
  schemas: Readonly<Record<string, WorkflowInputSchema>> | undefined,
  domain: string | null,
  workflow: string,
): WorkflowInputSchema | null {
  if (!schemas) return null;
  const name = workflow.trim();
  if (name.length === 0) return null;
  if (domain !== null && schemas[`${domain}:${name}`]) {
    return schemas[`${domain}:${name}`];
  }
  return schemas[name] ?? null;
}

function targetDomainName(target: string): string | null {
  return target.startsWith("domain:") ? target.slice("domain:".length) : null;
}

interface UnifiedLists {
  needsRows: PlaceRow[];
  runningRows: PlaceRow[];
  startableRows: PlaceRow[];
  endedRows: PlaceRow[];
  details: Map<string, UnifiedEndedDetail>;
  needsCount: number;
  runningCount: number;
}

function buildLists(state: WorkflowsState): UnifiedLists {
  const { local, jobs, nowMs, go } = state;
  const wfJobs = collectWorkflowJobs(jobs.value);
  const localVm = local.vm;
  const localRuns = localVm?.runs ?? [];
  const localQuestions = localVm?.questions ?? [];
  const localWorkflows = localVm?.workflows ?? [];

  // Map job by runId so a workflow.run job and the local T3 run it started merge into ONE row.
  const jobByRunId = new Map<string, ListedWorkflowJob>();
  for (const item of wfJobs) {
    const runId = item.job.workflow?.runId?.trim();
    if (runId && !jobByRunId.has(runId)) {
      jobByRunId.set(runId, item);
    }
  }
  const mergedJobIds = new Set<string>();
  const runById = new Map<string, WorkflowRunVm>();
  for (const run of localRuns) {
    runById.set(run.runId, run);
  }

  const needsRows: PlaceRow[] = [];
  const runningRows: PlaceRow[] = [];
  const startableRows: PlaceRow[] = [];
  const endedRows: PlaceRow[] = [];
  const details = new Map<string, UnifiedEndedDetail>();
  const runsWithOpenQuestion = new Set<string>();

  // 1a. Local open questions (first: what needs the person).
  const sortedQuestions = [...localQuestions].sort((a, b) => a.askedAtMs - b.askedAtMs);
  for (const question of sortedQuestions) {
    runsWithOpenQuestion.add(question.runId);
    const run = runById.get(question.runId);
    const linkedJob = jobByRunId.get(question.runId);
    if (linkedJob) mergedJobIds.add(linkedJob.job.id);

    const where = linkedJob ? `This device · ${linkedJob.domain}` : "This device";
    const runTitle = run?.title.trim() || run?.workflow || question.runId;
    const acts: PlaceAct[] = [
      {
        id: "answer",
        label: "Answer",
        icon: "check",
        run: () => {
          go.openAnswer(question);
          return null;
        },
      },
    ];
    if (linkedJob?.job.canCancel) {
      acts.push({
        id: "cancel",
        label: "Cancel",
        icon: "stop",
        run: () => go.cancelJob(linkedJob.job.id),
      });
    } else if (run && !isTerminalLocalStatus(run.status)) {
      acts.push({
        id: "cancel",
        label: "Cancel",
        icon: "stop",
        run: () => go.cancelLocal(run.runId),
      });
    }
    needsRows.push({
      id: `ask:${question.runId}:${question.name}`,
      title: question.title,
      detail: `${runTitle} · ${where}`,
      icon: "warning",
      tone: "warn",
      drive: linkedJob ? { domain: linkedJob.domain } : undefined,
      atMs: question.askedAtMs,
      target: { to: "elsewhere", run: () => go.openAnswer(question) },
      acts,
    });
  }

  // 1b & 2a & 4a. Local T3 runs (merged with any matching workflow.run job).
  for (const run of localRuns) {
    const linkedJob = jobByRunId.get(run.runId);
    if (linkedJob) mergedJobIds.add(linkedJob.job.id);
    if (runsWithOpenQuestion.has(run.runId)) {
      // Already represented at the top by its open question row.
      continue;
    }
    const where = linkedJob ? `This device · ${linkedJob.domain}` : "This device";
    const title = run.title.trim() || `${run.workflow} v${run.version}`;
    const drive = linkedJob ? { domain: linkedJob.domain } : undefined;

    if (run.status === "paused" || run.status === "waiting") {
      const step = localStepWords(run);
      const detail = [step ?? (run.status === "paused" ? "Paused" : "Waiting"), where].join(" · ");
      const acts: PlaceAct[] = [
        {
          id: "open",
          label: "Open in T3",
          icon: "agent",
          run: () => go.openLocalRun(run.runId),
        },
        linkedJob?.job.canCancel
          ? {
              id: "cancel",
              label: "Cancel",
              icon: "stop",
              run: () => go.cancelJob(linkedJob.job.id),
            }
          : {
              id: "cancel",
              label: "Cancel",
              icon: "stop",
              run: () => go.cancelLocal(run.runId),
            },
      ];
      needsRows.push({
        id: `local:${run.runId}`,
        title,
        detail,
        icon: "warning",
        tone: "warn",
        drive,
        atMs: run.updatedAtMs,
        target: { to: "elsewhere", run: () => void go.openLocalRun(run.runId) },
        acts,
      });
    } else if (run.status === "running") {
      const step = localStepWords(run);
      const detail = [step ?? "Running", where].join(" · ");
      const acts: PlaceAct[] = [
        linkedJob?.job.canCancel
          ? {
              id: "cancel",
              label: "Cancel",
              icon: "stop",
              run: () => go.cancelJob(linkedJob.job.id),
            }
          : {
              id: "cancel",
              label: "Cancel",
              icon: "stop",
              run: () => go.cancelLocal(run.runId),
            },
      ];
      runningRows.push({
        id: `local:${run.runId}`,
        title,
        detail,
        icon: "motion",
        tone: "live",
        drive,
        atMs: run.updatedAtMs,
        target: { to: "elsewhere", run: () => void go.openLocalRun(run.runId) },
        acts,
      });
    } else if (run.status !== "skipped") {
      const endedAt = run.endedAtMs ?? run.updatedAtMs;
      if (nowMs - endedAt <= ENDED_WINDOW_MS) {
        const stateLabel =
          run.status === "completed"
            ? "Completed"
            : run.status === "cancelled"
              ? "Cancelled"
              : "Stopped";
        const summary = linkedJob?.job.workflow?.summary ?? run.resultPreview ?? run.detail ?? null;
        const rowId = `ended-local:${run.runId}`;
        const links = linkedJob?.job.workflow?.links ?? [];
        const proposals = linkedJob?.job.workflow?.proposals ?? [];
        details.set(rowId, {
          id: rowId,
          title,
          where,
          drive,
          summary,
          links,
          proposals,
          runTarget: null,
          localRunId: run.runId,
        });
        endedRows.push({
          id: rowId,
          title,
          detail: [summary ? `${stateLabel}: ${summary}` : stateLabel, where].join(" · "),
          icon: run.status === "stopped" ? "warning" : "check",
          tone: run.status === "stopped" ? "warn" : "quiet",
          drive,
          atMs: endedAt,
          target: { to: "elsewhere", run: () => go.openDetail(rowId) },
        });
      }
    }
  }

  // 1c, 2b, 4b. Unmerged remote `workflow.run` jobs.
  for (const item of wfJobs) {
    if (mergedJobIds.has(item.job.id)) continue;
    const { domain, current, job, atMs } = item;
    const title = jobWorkflowTitle(job);
    const where = jobWhereLabel(domain, job);
    const remoteTarget = remoteTargetOfJob(job);
    const safeUrl = isSafeWorkflowLink(job.workflow?.question?.url)
      ? job.workflow?.question?.url
      : isSafeWorkflowLink(job.workflow?.url)
        ? job.workflow?.url
        : null;

    const openRemoteAct = (): PlaceAct | null => {
      if (remoteTarget !== null) {
        return {
          id: "open-t3",
          label: "Open in T3",
          icon: "agent",
          run: () => go.openRemoteWorkflow(remoteTarget),
        };
      }
      if (safeUrl !== null) {
        return {
          id: "open-link",
          label: "Open link",
          icon: "arrow",
          run: () => go.openLink(safeUrl),
        };
      }
      return null;
    };

    const cancelAct: PlaceAct | null = job.canCancel
      ? {
          id: "cancel",
          label: "Cancel",
          icon: "stop",
          run: () => go.cancelJob(job.id),
        }
      : null;

    if (
      job.state === "claimed" &&
      (job.workflow?.question != null || job.workflow?.state === "waiting")
    ) {
      const prompt = job.workflow?.question?.prompt ?? jobStepWords(job) ?? "Needs your answer";
      const openAct = openRemoteAct();
      const acts = [openAct, cancelAct].filter((a): a is PlaceAct => a !== null);
      needsRows.push({
        id: `job:${job.id}`,
        title: `${title}: ${prompt}`,
        detail: [job.workflow?.step ?? "Waiting", where].join(" · "),
        icon: "warning",
        tone: "warn",
        drive: { domain },
        atMs,
        target:
          remoteTarget !== null
            ? { to: "elsewhere", run: () => void go.openRemoteWorkflow(remoteTarget) }
            : safeUrl !== null
              ? { to: "elsewhere", run: () => void go.openLink(safeUrl) }
              : undefined,
        acts: acts.length > 0 ? acts : undefined,
      });
    } else if (job.state === "claimed" || job.state === "queued") {
      const step = jobStepWords(job);
      const statusText = !current
        ? step
          ? `${step} · last known while offline`
          : "Last known while offline"
        : job.cancel !== null
          ? job.cancel
          : (step ?? (job.state === "queued" ? "Queued" : "Running"));
      const openAct = openRemoteAct();
      const acts = [openAct, cancelAct].filter((a): a is PlaceAct => a !== null);
      runningRows.push({
        id: `job:${job.id}`,
        title,
        detail: `${statusText} · ${where}`,
        icon: "motion",
        tone: current && job.state === "claimed" ? "live" : "quiet",
        drive: { domain },
        atMs,
        target:
          remoteTarget !== null
            ? { to: "elsewhere", run: () => void go.openRemoteWorkflow(remoteTarget) }
            : undefined,
        acts: acts.length > 0 ? acts : undefined,
      });
    } else if (nowMs - atMs <= ENDED_WINDOW_MS) {
      const rowId = `ended-job:${job.id}`;
      const failed = job.state === "failed" || job.state === "dead";
      const summary = failed ? failureWords(job) : (job.workflow?.summary ?? null);
      const stateLabel =
        job.state === "succeeded"
          ? job.workflow?.state === "partial"
            ? "Partial"
            : "Completed"
          : job.state === "cancelled"
            ? "Cancelled"
            : job.state === "dead"
              ? "Gave up"
              : "Failed";
      const proposalsCount = job.workflow?.proposals?.length ?? 0;
      const proposalHint =
        proposalsCount > 0
          ? countLabel(proposalsCount, { one: "proposal", many: "proposals" })
          : null;
      details.set(rowId, {
        id: rowId,
        title,
        where,
        drive: { domain },
        summary,
        links: (job.workflow?.links ?? []).filter((l) => isSafeWorkflowLink(l.href)),
        proposals: job.workflow?.proposals ?? [],
        runTarget: remoteTarget,
        localRunId: null,
      });
      endedRows.push({
        id: rowId,
        title,
        detail: [summary ? `${stateLabel}: ${summary}` : stateLabel, proposalHint, where]
          .filter(Boolean)
          .join(" · "),
        icon: failed ? "warning" : "check",
        tone: failed ? "warn" : "quiet",
        drive: { domain },
        atMs,
        target: { to: "elsewhere", run: () => go.openDetail(rowId) },
      });
    }
  }

  // Pending submits written on this device.
  for (const { domain, asked } of pendingWorkflowSubmits(jobs.value)) {
    runningRows.push({
      id: `asked:${asked.requestId}`,
      title: "Workflow (submitting)",
      detail: `${asked.sentence} · ${domain}`,
      icon: "motion",
      tone: "quiet",
      drive: { domain },
      atMs: asked.queuedAtMs,
    });
  }

  // 3. What can be started (local workflows listed by T3 + domains).
  for (const wf of localWorkflows) {
    const triggers = wf.triggers.length > 0 ? wf.triggers.join(", ") : "manual";
    startableRows.push({
      id: `start-local:${wf.name}`,
      title: `${wf.name} v${wf.version}`,
      detail: `Start on this device · ${triggers}`,
      icon: "play",
      tone: "quiet",
      target: { to: "elsewhere", run: () => go.openStart(LOCAL_TARGET, wf.name) },
      acts: [
        {
          id: "start",
          label: "Start",
          icon: "play",
          run: () => {
            go.openStart(LOCAL_TARGET, wf.name);
            return null;
          },
        },
      ],
    });
  }

  return {
    needsRows,
    runningRows,
    startableRows,
    endedRows,
    details,
    needsCount: needsRows.length,
    runningCount: runningRows.length,
  };
}

function readingOf(state: WorkflowsState, lists: UnifiedLists): PlaceReading {
  if (lists.needsCount > 0) {
    const label = countLabel(lists.needsCount, { one: "needs you", many: "need you" });
    return { tone: "warn", text: label, icon: "warning", onlyFresh: true };
  }
  if (lists.runningCount > 0) {
    const label = countLabel(lists.runningCount, { one: "workflow", many: "workflows" });
    return { tone: "live", text: `${label} running`, icon: "motion" };
  }
  const jobsLoading = state.jobs.value === null && state.jobs.failed === null;
  const localLoading =
    state.local.status?.connected === true &&
    state.local.vm === null &&
    state.local.failed === null;
  if (jobsLoading || localLoading) {
    return { tone: "quiet", text: "Checking", icon: "motion", unknown: "yet" };
  }
  if (state.jobs.failed !== null && state.local.vm === null) {
    return { tone: "warn", text: "Not checked", icon: "warning" };
  }
  return { tone: "quiet", text: "None running", icon: "motion" };
}

function answerFace(
  state: WorkflowsState,
  mode: Extract<WorkflowsMode, { kind: "answer" }>,
): PlaceVm["face"] | null {
  const question = state.local.vm?.questions.find(
    (q) => q.runId === mode.runId && q.name === mode.name,
  );
  if (!question) return null;
  const run = state.local.vm?.runs.find((r) => r.runId === mode.runId);
  const selected = question.choices.find((c) => c.value === mode.choice) ?? null;
  const needsReason = selected?.requireReason === true;
  const reasonEmpty = mode.reason.trim().length === 0;
  const off =
    selected === null
      ? "Choose an answer first."
      : needsReason && reasonEmpty
        ? "This choice requires a reason."
        : null;

  const choices: PlaceChoice[] =
    question.choices.length > 0
      ? [
          {
            id: "workflow-answer-choice",
            label: "Choose an answer",
            value: mode.choice,
            options: question.choices.map((c) => ({
              id: c.value,
              label: c.description ? `${c.value} — ${c.description}` : c.value,
            })),
            choose: state.go.pickAnswerChoice,
          },
        ]
      : [];

  const fields: PlaceField[] = [
    {
      id: "workflow-answer-reason",
      label: needsReason ? "Reason (required)" : "Reason (optional)",
      value: mode.reason,
      placeholder: needsReason ? "Explain why..." : "Optional note...",
      change: state.go.editAnswerReason,
      typed: KEPT,
    },
  ];

  const linkRows: PlaceRow[] = question.links
    .filter((link) => isSafeWebLink(link.url))
    .map((link, index) => ({
      id: `qlink:${index}`,
      title: link.label,
      detail: link.url,
      icon: "arrow",
      target: { to: "elsewhere", run: () => void state.go.openLink(link.url) },
    }));

  const leadParts = [
    run?.title ? `${run.title}: ${question.title}` : question.title,
    question.body,
    mode.error,
  ].filter((part): part is string => part !== null && part !== undefined && part.trim() !== "");

  return {
    lead: leadParts.join(" — "),
    choices,
    fields,
    acts: [
      {
        id: "send-answer",
        label: "Send answer",
        icon: "check",
        main: true,
        off,
        run: state.go.sendAnswer,
      },
      {
        id: "open-local",
        label: "Open in T3",
        icon: "agent",
        run: () => state.go.openLocalRun(question.runId, question.name),
      },
    ],
    cancel: state.go.back,
    rows: linkRows,
    empty: "",
    links: [],
  };
}

function startFace(
  state: WorkflowsState,
  mode: Extract<WorkflowsMode, { kind: "start" }>,
): PlaceVm["face"] {
  const localWorkflows: readonly WorkflowSummaryVm[] = state.local.vm?.workflows ?? [];
  const localConnected = state.local.status?.connected === true && state.local.vm !== null;
  const localOff = !localConnected
    ? (state.local.status?.sentence ?? "Local T3 is not connected on this device.")
    : localWorkflows.length === 0
      ? "Local T3 defines no workflows yet."
      : null;

  const domainEligibilities = (state.jobs.value?.domains ?? []).map((domainJobs) =>
    domainEligibility(domainJobs, state.placements[domainJobs.domain], state.domains),
  );

  const targetOptions: PlaceChoice["options"] = [
    {
      id: LOCAL_TARGET,
      label: "This device (local T3)",
      off: localOff,
    },
    ...domainEligibilities.map((elig) => ({
      id: `domain:${elig.domain}`,
      label: elig.domain,
      drive: { domain: elig.domain, server: elig.server },
      off: elig.allowed ? null : elig.reason,
    })),
  ];

  const targetChoice: PlaceChoice = {
    id: "workflow-start-target",
    label: "Where to run",
    value: mode.target,
    options: targetOptions,
    choose: state.go.pickStartTarget,
  };

  // Check if selected target is eligible BEFORE showing any input form.
  const selectedDomain = targetDomainName(mode.target);
  if (mode.target === LOCAL_TARGET && localOff !== null) {
    return {
      lead: mode.error ?? localOff,
      choices: [targetChoice],
      acts: [],
      cancel: state.go.back,
      rows: [],
      empty: "Choose an eligible target above to start a workflow.",
      links: [],
    };
  }
  if (selectedDomain !== null) {
    const elig = domainEligibilities.find((e) => e.domain === selectedDomain);
    if (!elig) {
      return {
        lead: `Domain ${selectedDomain} is not available on this device.`,
        choices: [targetChoice],
        acts: [],
        cancel: state.go.back,
        rows: [],
        empty: "Choose an eligible target above to start a workflow.",
        links: [],
      };
    }
    if (!elig.allowed) {
      return {
        lead: elig.reason ?? `You may not start workflows in ${selectedDomain}.`,
        choices: [targetChoice],
        acts: [],
        cancel: state.go.back,
        rows: [],
        empty: "You cannot submit a workflow to this domain.",
        links: [],
      };
    }
  }

  // Target is eligible: build workflow selector / fields + schema form or checked 16 KiB JSON input.
  const choices: PlaceChoice[] = [targetChoice];
  const fields: PlaceField[] = [];
  let submitOff: string | null = null;

  if (mode.target === LOCAL_TARGET) {
    const pickedName =
      localWorkflows.find((w) => w.name === mode.draft.workflow)?.name ??
      localWorkflows[0]?.name ??
      "";
    choices.push({
      id: "workflow-local-name",
      label: "Workflow",
      value: pickedName || null,
      options: localWorkflows.map((w) => ({
        id: w.name,
        label: `${w.name} v${w.version}`,
      })),
      choose: (name) => state.go.editStartDraft({ workflow: name }),
    });

    const schema = schemaFor(state.schemas, null, pickedName);
    if (schema !== null) {
      const built = buildSchemaControls(schema, mode.draft.schemaValues, (key, val) => {
        state.go.editStartDraft({
          schemaValues: { ...mode.draft.schemaValues, [key]: val },
        });
      });
      choices.push(...built.choices);
      fields.push(...built.fields);
      const checked = validateSchemaFormValues(schema, mode.draft.schemaValues);
      if (!checked.ok) submitOff = checked.error;
    } else {
      fields.push({
        id: "workflow-input-json",
        label: "Input (JSON object, max 16 KiB)",
        value: mode.draft.jsonInput,
        placeholder: '{"key": "value"}',
        change: (jsonInput) => state.go.editStartDraft({ jsonInput }),
        typed: KEPT,
      });
      const checked = validateWorkflowJsonInput(mode.draft.jsonInput);
      if (!checked.ok) submitOff = checked.error;
    }
    if (!pickedName) submitOff = "Choose a workflow to start.";
  } else if (selectedDomain !== null) {
    fields.push(
      {
        id: "workflow-domain-name",
        label: "Workflow name",
        value: mode.draft.workflow,
        placeholder: "inbox-triage",
        change: (workflow) => state.go.editStartDraft({ workflow }),
        typed: KEPT,
      },
      {
        id: "workflow-domain-version",
        label: "Version",
        value: mode.draft.version,
        placeholder: "1",
        change: (version) => state.go.editStartDraft({ version }),
        typed: KEPT,
      },
    );

    const nameErr = validateWorkflowIdentifier(mode.draft.workflow, "workflow");
    const verErr = validateWorkflowIdentifier(mode.draft.version, "version");

    const schema = schemaFor(state.schemas, selectedDomain, mode.draft.workflow);
    if (schema !== null) {
      const built = buildSchemaControls(schema, mode.draft.schemaValues, (key, val) => {
        state.go.editStartDraft({
          schemaValues: { ...mode.draft.schemaValues, [key]: val },
        });
      });
      choices.push(...built.choices);
      fields.push(...built.fields);
      const checked = validateSchemaFormValues(schema, mode.draft.schemaValues);
      if (nameErr) submitOff = nameErr;
      else if (verErr) submitOff = verErr;
      else if (!checked.ok) submitOff = checked.error;
      else {
        submitOff = validateJobInputEnvelope(
          mode.draft.workflow,
          mode.draft.version,
          checked.value,
        );
      }
    } else {
      fields.push({
        id: "workflow-input-json",
        label: "Input (JSON object, max 16 KiB)",
        value: mode.draft.jsonInput,
        placeholder: '{"drive": "alpha"}',
        change: (jsonInput) => state.go.editStartDraft({ jsonInput }),
        typed: KEPT,
      });
      const checked = validateWorkflowJsonInput(mode.draft.jsonInput);
      if (nameErr) submitOff = nameErr;
      else if (verErr) submitOff = verErr;
      else if (!checked.ok) submitOff = checked.error;
      else {
        submitOff = validateJobInputEnvelope(
          mode.draft.workflow,
          mode.draft.version,
          checked.value,
        );
      }
    }
  }

  return {
    lead:
      mode.error ??
      (selectedDomain ? `Start a workflow on ${selectedDomain}.` : "Start a local T3 workflow."),
    choices,
    fields,
    acts: [
      {
        id: "submit-start",
        label: "Start workflow",
        icon: "play",
        main: true,
        off: submitOff,
        run: state.go.submitStart,
      },
    ],
    cancel: state.go.back,
    rows: [],
    empty: "",
    links: [],
  };
}

function detailFace(state: WorkflowsState, detail: UnifiedEndedDetail): PlaceVm["face"] {
  const rows: PlaceRow[] = [];
  for (const proposal of detail.proposals) {
    rows.push({
      id: `proposal:${proposal.id}`,
      title: proposal.summary ?? `${proposal.kind} proposal`,
      detail: `${proposal.kind} · ${proposal.id}`,
      icon: "bookmark",
      drive: detail.drive,
    });
  }
  for (let i = 0; i < detail.links.length; i += 1) {
    const link = detail.links[i];
    if (!isSafeWorkflowLink(link.href)) continue;
    const remote = parseRemoteWorkflowLink(link.href);
    rows.push({
      id: `link:${i}:${link.href}`,
      title: link.label,
      detail: link.kind ? `${link.kind} · ${link.href}` : link.href,
      icon: remote ? "agent" : "arrow",
      target: {
        to: "elsewhere",
        run: () => {
          if (remote !== null) void state.go.openRemoteWorkflow(remote);
          else void state.go.openLink(link.href);
        },
      },
    });
  }
  const acts: PlaceAct[] = [];
  if (detail.localRunId !== null) {
    const runId = detail.localRunId;
    acts.push({
      id: "open-local",
      label: "Open in T3",
      icon: "agent",
      run: () => state.go.openLocalRun(runId),
    });
  } else if (detail.runTarget !== null) {
    const target = detail.runTarget;
    acts.push({
      id: "open-remote",
      label: "Open in T3",
      icon: "agent",
      run: () => state.go.openRemoteWorkflow(target),
    });
  }

  return {
    lead: [detail.title, detail.summary, detail.where].filter(Boolean).join(" — "),
    acts,
    cancel: state.go.back,
    done: true,
    rows,
    empty: "No links or proposals recorded.",
    links: [],
  };
}

/** Pure Workflows PlaceVm. */
export function workflowsVm(state: WorkflowsState): PlaceVm {
  const lists = buildLists(state);
  const reading = readingOf(state, lists);

  let face: PlaceVm["face"] | null = null;
  if (state.mode.kind === "answer") {
    face = answerFace(state, state.mode);
  } else if (state.mode.kind === "start") {
    face = startFace(state, state.mode);
  } else if (state.mode.kind === "detail") {
    const found = lists.details.get(state.mode.itemId);
    if (found) face = detailFace(state, found);
  }

  if (face === null) {
    const rows: PlaceRow[] = [
      ...lists.needsRows,
      ...lists.runningRows,
      ...lists.startableRows,
      ...lists.endedRows,
    ];
    const leadParts = [
      state.jobs.failed,
      state.local.failed,
      state.local.vm?.definitionProblem,
    ].filter((s): s is string => s !== null && s !== undefined && s.trim() !== "");

    const hasAnyTarget =
      (state.local.status?.connected === true && (state.local.vm?.workflows.length ?? 0) > 0) ||
      (state.jobs.value?.domains.length ?? 0) > 0;

    face = {
      lead: leadParts.length > 0 ? leadParts.join(" ") : null,
      acts: [
        {
          id: "start",
          label: "Start workflow",
          icon: "play",
          main: true,
          off: hasAnyTarget ? null : "Connect local T3 or a domain to start a workflow.",
          run: () => {
            state.go.openStart();
            return null;
          },
        },
      ],
      rows,
      empty: "No workflows running or waiting.",
      links: [
        {
          id: "jobs",
          verb: "Runs via",
          title: "Jobs",
          icon: "job",
          target: { to: "place", id: "jobs" },
        },
      ],
    };
  }

  return {
    ...WORKFLOWS_SIGN,
    folders: [],
    reading,
    face,
    ties: [],
    within: (domains): PlaceSaid => {
      const scoped = workflowsVm({
        ...state,
        local: { vm: null, status: null, failed: null },
        jobs: jobsIn(state.jobs, domains),
        domains: state.domains.filter((d) => domains.includes(d.domain)),
      });
      return { reading: scoped.reading, face: scoped.face };
    },
  };
}
