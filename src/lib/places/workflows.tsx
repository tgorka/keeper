/**
 * Workflows place under Activity on the river map (story 5.4, C5-REQ-10, C5-REQ-11, C5-REQ-12).
 *
 * Loaded lazily after the map draws (`laterFeed`, `AFTER_MAP`) so only `WORKFLOWS_SIGN` sits in
 * the river's initial chunk. Combines local T3 workflows (`companion.workflows`, long-polled while
 * visible) with domain `workflow.run` jobs (`jobsSignal`) and domain placement preflight
 * (`jobsPlacement`), publishing a single {@link PlaceVm}.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { coreClient, isCoreError } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { type JobsPlacementVm, jobsPlacement } from "@/lib/ipc/client";
import type { CompanionWorkflowsVm } from "@/lib/ipc/gen/CompanionWorkflowsVm";
import type { WorkflowQuestionVm } from "@/lib/ipc/gen/WorkflowQuestionVm";
import { cancelJob } from "@/lib/jobs-cancel";
import { openKeeperLink } from "@/lib/links/open-link";
import { lookAtCompanion, useCompanion } from "@/lib/stores/companion";
import { openCompanion } from "@/lib/stores/companion-inside";
import { syncErrorMessage } from "@/lib/stores/sync";
import { WORKFLOWS_SIGN } from "./later";
import { publishPlace } from "./published";
import { jobsSignal, useSignal } from "./signals";
import { useSeen } from "./views-here";
import {
  clearAnswerReasonDraft,
  clearStartDraft,
  loadAnswerReasonDraft,
  loadStartDraft,
  saveAnswerReasonDraft,
  saveStartDraft,
  validateJobInputEnvelope,
  validateSchemaFormValues,
  validateWorkflowIdentifier,
  validateWorkflowJsonInput,
  type WorkflowInputSchema,
  type WorkflowStartDraft,
} from "./workflows-form";
import { isSafeWebLink, isSafeWorkflowLink, type RemoteWorkflowTarget } from "./workflows-link";
import {
  domainEligibility,
  LOCAL_TARGET,
  type WorkflowsGo,
  type WorkflowsMode,
  workflowsVm,
} from "./workflows-model";

const ID = WORKFLOWS_SIGN.id;
const MINUTE_MS = 60_000;
const RETRY_DELAY_MS = 2_000;

function makeId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `wf-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`;
}

function errorSentence(raw: unknown, fallback: string): string {
  if (isCoreError(raw) && raw.message) return raw.message;
  return syncErrorMessage(raw, fallback);
}

function questionDraftKey(runId: string, name: string, askedAtMs?: number): string {
  return askedAtMs === undefined ? `${runId}:${name}` : `${runId}:${name}:${askedAtMs}`;
}

export interface WorkflowsPlaceProps {
  /** Optional known input schemas keyed by `domain:workflow` or `workflow`. */
  schemas?: Readonly<Record<string, WorkflowInputSchema>>;
}

export function WorkflowsPlace({ schemas }: WorkflowsPlaceProps = {}) {
  const jobs = useSignal(jobsSignal);
  const companionStatus = useCompanion((s) => s.status);
  const seenSelf = useSeen(ID);
  const seenActivity = useSeen("activity");
  const seen = seenSelf || seenActivity;

  const [localVm, setLocalVm] = useState<CompanionWorkflowsVm | null>(null);
  const [localFailed, setLocalFailed] = useState<string | null>(null);
  const [domains, setDomains] = useState<readonly DomainVm[]>([]);
  const [placements, setPlacements] = useState<
    Readonly<Record<string, JobsPlacementVm | undefined>>
  >({});
  const [mode, setMode] = useState<WorkflowsMode>({ kind: "list" });
  const [minute, setMinute] = useState(() => Date.now());

  // Stable caller-chosen idempotency ids reused across retries after a lost connection.
  const answerIds = useRef(new Map<string, string>());
  const startKeys = useRef(new Map<string, string>());
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const localVmRef = useRef(localVm);
  localVmRef.current = localVm;
  const jobsRef = useRef(jobs);
  jobsRef.current = jobs;
  const domainsRef = useRef(domains);
  domainsRef.current = domains;
  const placementsRef = useRef(placements);
  placementsRef.current = placements;

  // Refresh age labels once a minute while visible.
  useEffect(() => {
    if (!seen) return;
    setMinute(Date.now());
    const timer = setInterval(() => setMinute(Date.now()), MINUTE_MS);
    return () => clearInterval(timer);
  }, [seen]);

  // Ask companion status once if not yet loaded.
  useEffect(() => {
    if (seen && companionStatus === null) {
      void lookAtCompanion();
    }
  }, [seen, companionStatus]);

  // Long-poll `companion.workflows` while visible and local T3 is connected.
  const isConnected = companionStatus?.connected === true;
  const isDisconnected = companionStatus !== null && !companionStatus.connected;
  useEffect(() => {
    if (!seen || !isConnected) {
      if (isDisconnected) {
        setLocalVm(null);
        setLocalFailed(null);
      }
      return;
    }
    let cancelled = false;
    let afterRevision: number | undefined;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const poll = async () => {
      while (!cancelled) {
        try {
          const next = await coreClient().call(
            "companion.workflows",
            afterRevision === undefined ? {} : { afterRevision },
          );
          if (cancelled) return;
          setLocalVm(next);
          setLocalFailed(null);
          afterRevision = next.revision;
        } catch (raw: unknown) {
          if (cancelled) return;
          logFailure("places.workflows.poll")(raw);
          setLocalFailed(errorSentence(raw, "Could not read local workflows."));
          await new Promise<void>((resolve) => {
            timer = setTimeout(resolve, RETRY_DELAY_MS);
          });
          timer = null;
        }
      }
    };
    void poll();
    return () => {
      cancelled = true;
      if (timer !== null) clearTimeout(timer);
    };
  }, [seen, isConnected, isDisconnected]);

  // Load held domains (for `jobs.submit` server target) while visible.
  useEffect(() => {
    if (!seen) return;
    let cancelled = false;
    void coreClient()
      .call("app.domains", {})
      .then((answer) => {
        if (!cancelled) setDomains(answer.domains);
      })
      .catch(logFailure("places.workflows.domains"));
    return () => {
      cancelled = true;
    };
  }, [seen]);

  // Preflight node placement for every held domain in `jobs` so eligibility is known BEFORE the form.
  const domainNamesKey = (jobs.value?.domains ?? []).map((d) => d.domain).join(",");
  useEffect(() => {
    if (!seen || !domainNamesKey) return;
    const names = domainNamesKey.split(",").filter(Boolean);
    let cancelled = false;
    for (const domainName of names) {
      void jobsPlacement(domainName)
        .then((result) => {
          if (!cancelled) {
            setPlacements((prev) => ({ ...prev, [domainName]: result }));
          }
        })
        .catch(logFailure(`places.workflows.placement.${domainName}`));
    }
    return () => {
      cancelled = true;
    };
  }, [seen, domainNamesKey]);

  const pickDefaultTarget = useCallback((): string => {
    const lv = localVmRef.current;
    if (companionStatus?.connected && lv && lv.workflows.length > 0) {
      return LOCAL_TARGET;
    }
    const allDomains = jobsRef.current.value?.domains ?? [];
    for (const dj of allDomains) {
      const elig = domainEligibility(dj, placementsRef.current[dj.domain], domainsRef.current);
      if (elig.allowed) return `domain:${dj.domain}`;
    }
    if (allDomains.length > 0) return `domain:${allDomains[0].domain}`;
    return LOCAL_TARGET;
  }, [companionStatus?.connected]);

  // Which question is open: one that was left no longer closes the next when its answer comes.
  const turn = useRef(0);
  const go = useMemo<WorkflowsGo>(
    () => ({
      openStart(target?: string, workflow?: string) {
        turn.current += 1;
        const chosen = target ?? pickDefaultTarget();
        const loaded = loadStartDraft(chosen);
        const draft: WorkflowStartDraft =
          workflow !== undefined && workflow.trim() !== "" ? { ...loaded, workflow } : loaded;
        if (workflow !== undefined && workflow.trim() !== "") {
          saveStartDraft(chosen, draft);
        }
        setMode({ kind: "start", target: chosen, draft, error: null });
      },

      openAnswer(question: WorkflowQuestionVm) {
        turn.current += 1;
        const key = questionDraftKey(question.runId, question.name, question.askedAtMs);
        const savedReason = loadAnswerReasonDraft(key);
        const defaultChoice = question.choices.length === 1 ? question.choices[0].value : null;
        setMode({
          kind: "answer",
          runId: question.runId,
          name: question.name,
          choice: defaultChoice,
          reason: savedReason,
          error: null,
        });
      },

      openDetail(itemId: string) {
        turn.current += 1;
        setMode({ kind: "detail", itemId });
      },

      back() {
        turn.current += 1;
        setMode({ kind: "list" });
      },

      pickAnswerChoice(choice: string) {
        setMode((current) =>
          current.kind === "answer" ? { ...current, choice, error: null } : current,
        );
      },

      editAnswerReason(reason: string) {
        setMode((current) => {
          if (current.kind !== "answer") return current;
          const q = localVmRef.current?.questions.find(
            (cand) => cand.runId === current.runId && cand.name === current.name,
          );
          saveAnswerReasonDraft(
            questionDraftKey(current.runId, current.name, q?.askedAtMs),
            reason,
          );
          return { ...current, reason, error: null };
        });
      },

      async sendAnswer(): Promise<string | null> {
        const current = modeRef.current;
        if (current.kind !== "answer" || current.choice === null) {
          return "Choose an answer first.";
        }
        const q = localVmRef.current?.questions.find(
          (cand) => cand.runId === current.runId && cand.name === current.name,
        );
        const key = questionDraftKey(current.runId, current.name, q?.askedAtMs);
        const mine = turn.current;
        let answerId = answerIds.current.get(key);
        if (!answerId) {
          answerId = makeId();
          answerIds.current.set(key, answerId);
        }
        try {
          const reason = current.reason.trim();
          await coreClient().call("companion.workflow_answer", {
            runId: current.runId,
            name: current.name,
            choice: current.choice,
            ...(reason.length > 0 ? { reason } : {}),
            answerId,
          });
          answerIds.current.delete(key);
          clearAnswerReasonDraft(key);
          if (turn.current !== mine) return "Your answer had already been sent when you cancelled.";
          setMode({ kind: "list" });
          return null;
        } catch (raw: unknown) {
          const msg = errorSentence(raw, "Could not send your answer.");
          if (turn.current === mine) {
            setMode((prev) => (prev.kind === "answer" ? { ...prev, error: msg } : prev));
          }
          // Told where another question may be open by now.
          return turn.current === mine ? msg : `Your answer to “${current.name}”: ${msg}`;
        }
      },

      pickStartTarget(target: string) {
        const draft = loadStartDraft(target);
        setMode({ kind: "start", target, draft, error: null });
      },

      editStartDraft(patch: Partial<WorkflowStartDraft>) {
        setMode((current) => {
          if (current.kind !== "start") return current;
          const draft: WorkflowStartDraft = { ...current.draft, ...patch };
          saveStartDraft(current.target, draft);
          return { ...current, draft, error: null };
        });
      },

      async submitStart(): Promise<string | null> {
        const current = modeRef.current;
        if (current.kind !== "start") return null;
        const { target, draft } = current;
        const mine = turn.current;
        const went = (workflow: string) =>
          turn.current === mine ? null : `“${workflow}” had already been sent when you cancelled.`;
        // A failure that comes once the question was left says whose it is.
        const failed = (workflow: string, msg: string) =>
          turn.current === mine ? msg : `“${workflow}”: ${msg}`;

        if (target === LOCAL_TARGET) {
          const localWorkflows = localVmRef.current?.workflows ?? [];
          const workflow =
            localWorkflows.find((w) => w.name === draft.workflow)?.name ??
            localWorkflows[0]?.name ??
            "";
          if (!workflow) return "Choose a workflow to start.";
          const schema = schemas?.[workflow] ?? null;
          const checked =
            schema !== null
              ? validateSchemaFormValues(schema, draft.schemaValues)
              : validateWorkflowJsonInput(draft.jsonInput);
          if (!checked.ok) {
            setMode((prev) => (prev.kind === "start" ? { ...prev, error: checked.error } : prev));
            return checked.error;
          }
          // A retry of the same input takes up the run it may have started; another input is
          // another run.
          const keySlot = `${target}:${workflow}:${checked.json}`;
          let idempotencyKey = startKeys.current.get(keySlot);
          if (!idempotencyKey) {
            idempotencyKey = makeId();
            startKeys.current.set(keySlot, idempotencyKey);
          }
          try {
            await coreClient().call("companion.workflow_start", {
              workflow,
              idempotencyKey,
              inputJson: checked.json,
            });
            startKeys.current.delete(keySlot);
            clearStartDraft(target);
            const said = went(workflow);
            if (said === null) setMode({ kind: "list" });
            return said;
          } catch (raw: unknown) {
            const msg = errorSentence(raw, "Could not start the workflow.");
            if (turn.current === mine) {
              setMode((prev) => (prev.kind === "start" ? { ...prev, error: msg } : prev));
            }
            return failed(workflow, msg);
          }
        }

        if (!target.startsWith("domain:")) return "Choose a target first.";
        const domainName = target.slice("domain:".length);
        const domainJobs = jobsRef.current.value?.domains.find((d) => d.domain === domainName);
        if (!domainJobs) return `Domain ${domainName} is not available.`;
        const elig = domainEligibility(
          domainJobs,
          placementsRef.current[domainName],
          domainsRef.current,
        );
        if (!elig.allowed) {
          return elig.reason ?? `You may not start workflows in ${domainName}.`;
        }
        if (!elig.server) {
          return `Server address for ${domainName} is not available yet.`;
        }
        const nameErr = validateWorkflowIdentifier(draft.workflow, "workflow");
        if (nameErr) return nameErr;
        const verErr = validateWorkflowIdentifier(draft.version, "version");
        if (verErr) return verErr;

        const workflow = draft.workflow.trim();
        const version = draft.version.trim();
        const schema = schemas?.[`${domainName}:${workflow}`] ?? schemas?.[workflow] ?? null;
        const checked =
          schema !== null
            ? validateSchemaFormValues(schema, draft.schemaValues)
            : validateWorkflowJsonInput(draft.jsonInput);
        if (!checked.ok) {
          setMode((prev) => (prev.kind === "start" ? { ...prev, error: checked.error } : prev));
          return checked.error;
        }
        const envelopeErr = validateJobInputEnvelope(workflow, version, checked.value);
        if (envelopeErr) {
          setMode((prev) => (prev.kind === "start" ? { ...prev, error: envelopeErr } : prev));
          return envelopeErr;
        }

        try {
          const answer = await coreClient().call("jobs.submit", {
            target: { server: elig.server, domain: domainName },
            kind: "workflow.run",
            runs_on: "node:workflow",
            input: {
              refs: [],
              params: {
                workflow,
                version,
                input: checked.value,
              },
            },
          });
          if (answer.outcome === "refused") {
            const msg = answer.sentence || "The server refused this workflow run.";
            if (turn.current === mine) {
              setMode((prev) => (prev.kind === "start" ? { ...prev, error: msg } : prev));
            }
            return failed(workflow, msg);
          }
          clearStartDraft(target);
          const said = went(workflow);
          if (said === null) setMode({ kind: "list" });
          return said;
        } catch (raw: unknown) {
          const msg = errorSentence(raw, "Could not start the workflow.");
          if (turn.current === mine) {
            setMode((prev) => (prev.kind === "start" ? { ...prev, error: msg } : prev));
          }
          return failed(workflow, msg);
        }
      },

      async cancelLocal(runId: string): Promise<string | null> {
        try {
          await coreClient().call("companion.workflow_cancel", { runId });
          return null;
        } catch (raw: unknown) {
          return errorSentence(raw, "Could not cancel this workflow run.");
        }
      },

      async cancelJob(jobId: string): Promise<string | null> {
        return await cancelJob(jobId);
      },

      async openRemoteWorkflow(target: RemoteWorkflowTarget): Promise<string | null> {
        try {
          await openCompanion({
            environmentId: target.environmentId,
            workflowRunId: target.runId,
            ...(target.questionId !== undefined ? { workflowQuestionId: target.questionId } : {}),
          });
          return null;
        } catch (raw: unknown) {
          const msg = errorSentence(raw, "Could not open this workflow in T3.");
          toast.error(msg);
          return msg;
        }
      },

      async openLocalRun(runId: string, questionId?: string): Promise<string | null> {
        try {
          await openCompanion({
            workflowRunId: runId,
            ...(questionId !== undefined ? { workflowQuestionId: questionId } : {}),
          });
          return null;
        } catch (raw: unknown) {
          const msg = errorSentence(raw, "Could not open this workflow in T3.");
          toast.error(msg);
          return msg;
        }
      },

      async openLink(href: string): Promise<string | null> {
        if (!isSafeWorkflowLink(href)) {
          return "This link is not a safe address.";
        }
        if (href.startsWith("keeper://")) {
          try {
            await openKeeperLink(href);
            return null;
          } catch (raw: unknown) {
            return errorSentence(raw, "Could not open this link.");
          }
        }
        if (isSafeWebLink(href)) {
          try {
            await openUrl(href);
            return null;
          } catch (raw: unknown) {
            return errorSentence(raw, "Could not open this link.");
          }
        }
        return "This link cannot be opened here.";
      },
    }),
    [pickDefaultTarget, schemas],
  );

  const vm = useMemo(
    () =>
      workflowsVm({
        local: { vm: localVm, status: companionStatus, failed: localFailed },
        jobs,
        domains,
        placements,
        schemas,
        mode,
        nowMs: Math.max(minute, Date.now()),
        go,
      }),
    [localVm, companionStatus, localFailed, jobs, domains, placements, schemas, mode, minute, go],
  );

  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
