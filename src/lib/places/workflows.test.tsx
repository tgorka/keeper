import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
  jobsPlacement: vi.fn(async (database: string) => ({
    domain: database,
    nodePlacement: true,
    forbidden: false,
  })),
  jobsSubscribe: vi.fn(),
  jobsUnsubscribe: vi.fn(async () => undefined),
  agentsSessionsSubscribe: vi.fn(async () => "sessions"),
  agentsSessionsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  companionOpen,
  type JobsPlacementVm,
  type JobsVm,
  type JobVm,
  jobsPlacement,
  jobsSubscribe,
} from "@/lib/ipc/client";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { CompanionWorkflowsVm } from "@/lib/ipc/gen/CompanionWorkflowsVm";
import type { WorkflowQuestionVm } from "@/lib/ipc/gen/WorkflowQuestionVm";
import type { WorkflowRunVm } from "@/lib/ipc/gen/WorkflowRunVm";
import { companionStore } from "@/lib/stores/companion";
import { ActivityPlace } from "./activity";
import { publishedStore, showPlaces } from "./published";
import { WorkflowsPlace } from "./workflows";
import {
  clearAnswerReasonDraft,
  clearStartDraft,
  loadAnswerReasonDraft,
  loadStartDraft,
  saveAnswerReasonDraft,
  saveStartDraft,
  validateJobInputEnvelope,
  validateSchemaFormValues,
  validateWorkflowJsonInput,
  type WorkflowInputSchema,
} from "./workflows-form";
import { isSafeWebLink, isSafeWorkflowLink, parseRemoteWorkflowLink } from "./workflows-link";
import {
  domainEligibility,
  type WorkflowsGo,
  type WorkflowsState,
  workflowsVm,
} from "./workflows-model";

const NOW = Date.UTC(2026, 11, 24, 12, 0, 0);
const MINUTE = 60_000;

function connectedStatus(): CompanionStatusVm {
  return {
    available: true,
    enabled: true,
    found: true,
    version: "0.1.17",
    connected: true,
    history: "keeping",
    reason: null,
    sentence: "",
  };
}

function localRun(runId: string, over: Partial<WorkflowRunVm> = {}): WorkflowRunVm {
  return {
    runId,
    workflow: "weekly-digest",
    version: 2,
    title: "Weekly digest",
    status: "running",
    detail: null,
    resultPreview: null,
    pauses: 0,
    retired: false,
    resumesAtMs: null,
    parentRunId: null,
    tags: [],
    doneSteps: 1,
    failedSteps: 0,
    currentStep: {
      name: "Drafting summary",
      kind: "agent",
      status: "running",
      startedAtMs: NOW - 2 * MINUTE,
    },
    startedAtMs: NOW - 5 * MINUTE,
    updatedAtMs: NOW - MINUTE,
    endedAtMs: null,
    ...over,
  };
}

function localQuestion(runId: string, over: Partial<WorkflowQuestionVm> = {}): WorkflowQuestionVm {
  return {
    runId,
    name: "approve-release",
    kind: "decision",
    title: "Publish release notes?",
    choices: [
      { value: "Approve", description: "Publish now", requireReason: false },
      { value: "Revise", description: "Ask for edits", requireReason: true },
    ],
    body: "All checks passed.",
    links: [
      { label: "Checklist", url: "https://docs.example/checklist" },
      { label: "Unsafe", url: "javascript:alert(1)" },
    ],
    askedAtMs: NOW - 3 * MINUTE,
    threadId: null,
    threadEnvironmentId: null,
    ...over,
  };
}

function localSnapshot(over: Partial<CompanionWorkflowsVm> = {}): CompanionWorkflowsVm {
  return {
    environmentId: "env-local",
    revision: 1,
    live: true,
    workflows: [
      { name: "weekly-digest", version: 2, triggers: ["manual"], asks: [] },
      { name: "release-check", version: 1, triggers: ["manual"], asks: [] },
    ],
    runs: [],
    questions: [],
    definitionProblem: null,
    unlistedRuns: 0,
    unlistedQuestions: 0,
    ...over,
  };
}

function wfJob(id: string, state: JobVm["state"], over: Partial<JobVm> = {}): JobVm {
  return {
    id,
    kind: "workflow.run",
    state,
    attempts: 1,
    maxAttempts: 3,
    runsOn: "node:workflow",
    ranOn: { clientId: "c-remote", name: "runner-node" },
    submitter: { actorId: "ada", name: "Ada", client: { clientId: "m", name: "laptop" } },
    submittedAtMs: NOW - 10 * MINUTE,
    updatedAtMs: NOW - 2 * MINUTE,
    endedAtMs: state === "succeeded" || state === "failed" ? NOW - 2 * MINUTE : null,
    cancelRequestedAtMs: null,
    result: null,
    failure: null,
    waiting: null,
    cancel: null,
    note: null,
    canCancel: state === "queued" || state === "claimed",
    workflow: {
      workflowName: "nightly-sync",
      version: "2",
      runId: "wf-remote-1",
      state: state === "claimed" ? "running" : state,
      step: "sync-notes",
      url: "/linked/t3/runner-node/wf-remote-1",
      links: [],
      proposals: [],
    },
    ...over,
  };
}

function stubGo(over: Partial<WorkflowsGo> = {}): WorkflowsGo {
  return {
    openStart: vi.fn(),
    openAnswer: vi.fn(),
    openDetail: vi.fn(),
    back: vi.fn(),
    pickAnswerChoice: vi.fn(),
    editAnswerReason: vi.fn(),
    sendAnswer: vi.fn(async () => null),
    pickStartTarget: vi.fn(),
    editStartDraft: vi.fn(),
    submitStart: vi.fn(async () => null),
    cancelLocal: vi.fn(async () => null),
    cancelJob: vi.fn(async () => null),
    openRemoteWorkflow: vi.fn(async () => null),
    openLocalRun: vi.fn(async () => null),
    openLink: vi.fn(async () => null),
    ...over,
  };
}

function makeState(over: Partial<WorkflowsState> = {}): WorkflowsState {
  return {
    local: { vm: localSnapshot(), status: connectedStatus(), failed: null },
    jobs: {
      value: {
        domains: [
          {
            domain: "alpha",
            freshness: "current",
            asOfMs: NOW,
            jobs: [],
            pending: [],
            capabilities: ["workflow"],
          },
        ],
      },
      failed: null,
    },
    domains: [
      {
        id: "d-alpha",
        domain: "alpha",
        name: "alpha",
        server: "https://hq.example",
        kind: "synced",
      } as never,
    ],
    placements: {
      alpha: { domain: "alpha", nodePlacement: true, forbidden: false },
    },
    mode: { kind: "list" },
    nowMs: NOW,
    go: stubGo(),
    ...over,
  };
}

describe("workflows-link safety and parsing (C5-REQ-11)", () => {
  it("allows only safe link prefixes and rejects scripts, data URLs and protocol-relative URLs", () => {
    expect(isSafeWorkflowLink("/linked/t3/runner-node/wf-1")).toBe(true);
    expect(isSafeWorkflowLink("https://docs.example/run")).toBe(true);
    expect(isSafeWorkflowLink("http://127.0.0.1:4100/workflows")).toBe(true);
    expect(isSafeWorkflowLink("keeper://d/alpha/node/n1")).toBe(true);
    expect(isSafeWorkflowLink("//evil.example/phish")).toBe(false);
    expect(isSafeWorkflowLink("javascript:alert(1)")).toBe(false);
    expect(isSafeWorkflowLink("data:text/html,<script>alert(1)</script>")).toBe(false);
    expect(isSafeWorkflowLink("file:///etc/passwd")).toBe(false);
    expect(isSafeWebLink("https://docs.example/run")).toBe(true);
    expect(isSafeWebLink("keeper://d/alpha/node/n1")).toBe(false);
  });

  it("parses remote T3 workflow links with optional question id", () => {
    expect(parseRemoteWorkflowLink("/linked/t3/runner-node/wf-42?question=q-7")).toEqual({
      environmentId: "runner-node",
      runId: "wf-42",
      questionId: "q-7",
    });
    expect(parseRemoteWorkflowLink("/workflows?env=runner-node&run=wf-9")).toEqual({
      environmentId: "runner-node",
      runId: "wf-9",
    });
    expect(parseRemoteWorkflowLink("javascript:alert(1)")).toBeNull();
  });
});

describe("workflows-form validation and drafts (C5-REQ-12)", () => {
  beforeEach(() => {
    clearStartDraft("domain:alpha");
    clearAnswerReasonDraft("wf-1:approve");
  });

  it("validates plain JSON object input and enforces the 16 KiB limit before sending", () => {
    expect(validateWorkflowJsonInput("")).toEqual({ ok: true, value: {}, json: "{}", bytes: 2 });
    expect(validateWorkflowJsonInput('{"drive":"alpha"}')).toMatchObject({
      ok: true,
      value: { drive: "alpha" },
    });
    expect(validateWorkflowJsonInput("[1, 2]").ok).toBe(false);
    expect(validateWorkflowJsonInput('"hello"').ok).toBe(false);
    expect(validateWorkflowJsonInput("{broken").ok).toBe(false);

    const huge = JSON.stringify({ pad: "a".repeat(16 * 1024 + 5) });
    const tooLarge = validateWorkflowJsonInput(huge);
    expect(tooLarge.ok).toBe(false);
    if (!tooLarge.ok) expect(tooLarge.error).toContain("16 KiB");

    const nearLimit = { pad: "a".repeat(16 * 1024 - 10) };
    expect(validateJobInputEnvelope("nightly-sync", "1", nearLimit)).toContain("16 KiB");

    // Top-level "keeper" field is reserved for the workflow runner's domain/job_id stamp.
    const reservedJson = validateWorkflowJsonInput('{"keeper":{"domain":"other"},"ok":true}');
    expect(reservedJson.ok).toBe(false);
    if (!reservedJson.ok) expect(reservedJson.error).toContain("reserved");
    expect(validateJobInputEnvelope("nightly-sync", "1", { keeper: {} })).toContain("reserved");
    const reservedSchema = validateSchemaFormValues(
      { type: "object", properties: { keeper: { type: "string" } } },
      { keeper: "spoof" },
    );
    expect(reservedSchema.ok).toBe(false);
    if (!reservedSchema.ok) expect(reservedSchema.error).toContain("reserved");
  });

  it("validates schema-generated form inputs including required fields, enums, numbers and booleans", () => {
    const schema: WorkflowInputSchema = {
      type: "object",
      required: ["drive", "count"],
      properties: {
        drive: { type: "string", title: "Drive" },
        mode: { type: "string", enum: ["fast", "thorough"] },
        count: { type: "integer" },
        dryRun: { type: "boolean", default: true },
      },
    };
    expect(validateSchemaFormValues(schema, { drive: "", count: "2" }).ok).toBe(false);
    expect(validateSchemaFormValues(schema, { drive: "alpha", count: "1.5" }).ok).toBe(false);
    expect(
      validateSchemaFormValues(schema, {
        drive: "alpha",
        mode: "thorough",
        count: "3",
        dryRun: "false",
      }),
    ).toMatchObject({
      ok: true,
      value: { drive: "alpha", mode: "thorough", count: 3, dryRun: false },
    });
  });

  it("persists start and answer reason drafts across reopen", () => {
    saveStartDraft("domain:alpha", {
      workflow: "nightly-sync",
      version: "2",
      jsonInput: '{"dryRun":true}',
      schemaValues: {},
    });
    expect(loadStartDraft("domain:alpha")).toMatchObject({
      workflow: "nightly-sync",
      version: "2",
      jsonInput: '{"dryRun":true}',
    });
    clearStartDraft("domain:alpha");
    expect(loadStartDraft("domain:alpha").workflow).toBe("");

    saveAnswerReasonDraft("wf-1:approve", "Wait until Tuesday");
    expect(loadAnswerReasonDraft("wf-1:approve")).toBe("Wait until Tuesday");
    clearAnswerReasonDraft("wf-1:approve");
    expect(loadAnswerReasonDraft("wf-1:approve")).toBe("");
  });
});

describe("workflowsVm ordering, deduplication, questions and eligibility (C5-REQ-10, -11, -12)", () => {
  it("orders needs-you first, then running (with step), startable, and ended lately; deduplicates matching runId", () => {
    const go = stubGo();
    const sharedRunId = "wf-shared-1";
    const vm = workflowsVm(
      makeState({
        go,
        local: {
          status: connectedStatus(),
          failed: null,
          vm: localSnapshot({
            runs: [
              localRun("wf-asking", {
                title: "Release check",
                status: "waiting",
                currentStep: {
                  name: "Confirm notes",
                  kind: "ask",
                  status: "waiting",
                  startedAtMs: NOW - 3 * MINUTE,
                },
              }),
              localRun(sharedRunId, {
                title: "Shared run",
                status: "running",
                currentStep: {
                  name: "Indexing",
                  kind: "agent",
                  status: "running",
                  startedAtMs: NOW - MINUTE,
                },
              }),
              localRun("wf-done", {
                title: "Yesterday digest",
                status: "completed",
                resultPreview: "Published 2 notes.",
                currentStep: null,
                endedAtMs: NOW - 20 * MINUTE,
              }),
            ],
            questions: [localQuestion("wf-asking")],
          }),
        },
        jobs: {
          failed: null,
          value: {
            domains: [
              {
                domain: "alpha",
                freshness: "current",
                asOfMs: NOW,
                capabilities: ["workflow"],
                pending: [],
                jobs: [
                  // Same runId as local run -> MUST deduplicate into one row!
                  wfJob("j-shared", "claimed", {
                    workflow: {
                      workflowName: "weekly-digest",
                      version: "2",
                      runId: sharedRunId,
                      state: "running",
                      step: "Indexing",
                      links: [],
                      proposals: [],
                    },
                  }),
                  // Remote run asking a question
                  wfJob("j-remote-q", "claimed", {
                    note: "confirm-archive — Archive 12 notes?",
                    workflow: {
                      workflowName: "nightly-sync",
                      version: "2",
                      runId: "wf-remote-q",
                      state: "waiting",
                      step: "confirm-archive",
                      url: "/linked/t3/runner-node/wf-remote-q",
                      question: {
                        id: "q-arch",
                        prompt: "Archive 12 notes?",
                        url: "/linked/t3/runner-node/wf-remote-q?question=q-arch",
                      },
                      links: [],
                      proposals: [],
                    },
                  }),
                  // Remote ended run
                  wfJob("j-remote-done", "succeeded", {
                    workflow: {
                      workflowName: "triage",
                      version: "1",
                      runId: "wf-remote-done",
                      state: "succeeded",
                      summary: "Sorted 5 notes.",
                      links: [
                        { label: "Report", href: "https://docs.example/r", kind: "report" },
                        { label: "Bad", href: "javascript:alert(1)", kind: "report" },
                      ],
                      proposals: [{ id: "p-1", kind: "move", summary: "Move 2 drafts" }],
                    },
                  }),
                ],
              },
            ],
          },
        },
      }),
    );

    expect(vm.reading).toMatchObject({ tone: "warn", text: "2 need you" });

    const ids = vm.face.rows.map((r) => r.id);
    // 2 questions first, then 1 deduplicated running row, then 2 startable workflows, then 2 ended rows
    expect(ids.slice(0, 2)).toEqual(["ask:wf-asking:approve-release", "job:j-remote-q"]);
    expect(ids[2]).toBe(`local:${sharedRunId}`);
    expect(ids.filter((id) => id.includes(sharedRunId) || id.includes("j-shared"))).toHaveLength(1);
    expect(ids.slice(3, 5)).toEqual(["start-local:weekly-digest", "start-local:release-check"]);
    expect(ids.slice(5)).toEqual(["ended-local:wf-done", "ended-job:j-remote-done"]);

    // Every row states where it runs
    expect(vm.face.rows[0].detail).toContain("This device");
    expect(vm.face.rows[1].detail).toContain("alpha · on runner-node");
    // Deduplicated row carries both local device and domain label
    expect(vm.face.rows[2].detail).toContain("This device · alpha");
    expect(vm.face.rows[2].detail).toContain("Indexing");

    // Remote question offers "Open in T3" only, never an in-place answer button
    const remoteQActs = vm.face.rows[1].acts ?? [];
    expect(remoteQActs.map((a) => a.label)).toEqual(["Open in T3", "Cancel"]);
    void remoteQActs[0].run();
    expect(go.openRemoteWorkflow).toHaveBeenCalledWith({
      environmentId: "runner-node",
      runId: "wf-remote-q",
      questionId: "q-arch",
    });

    // Local question opens in-place answer face
    const localQActs = vm.face.rows[0].acts ?? [];
    expect(localQActs.map((a) => a.label)).toEqual(["Answer", "Cancel"]);
  });

  it("enforces requireReason on local answers and filters unsafe question links", () => {
    const q = localQuestion("wf-asking");
    const base = makeState({
      local: {
        status: connectedStatus(),
        failed: null,
        vm: localSnapshot({
          runs: [localRun("wf-asking", { status: "waiting" })],
          questions: [q],
        }),
      },
    });

    // Revise requires a reason -> Send answer disabled while reason empty
    const needsReason = workflowsVm({
      ...base,
      mode: {
        kind: "answer",
        runId: "wf-asking",
        name: "approve-release",
        choice: "Revise",
        reason: "   ",
        error: null,
      },
    });
    const sendAct = needsReason.face.acts.find((a) => a.id === "send-answer");
    expect(sendAct?.off).toContain("requires a reason");
    // Only safe https link kept; javascript: link stripped
    expect(needsReason.face.rows.map((r) => r.title)).toEqual(["Checklist"]);

    // Once reason provided -> enabled
    const ready = workflowsVm({
      ...base,
      mode: {
        kind: "answer",
        runId: "wf-asking",
        name: "approve-release",
        choice: "Revise",
        reason: "Add the migration note",
        error: null,
      },
    });
    expect(ready.face.acts.find((a) => a.id === "send-answer")?.off).toBeNull();
  });

  it("refuses ineligible domains BEFORE showing the start form (role, node placement, runner capability)", () => {
    const domainJobs = {
      domain: "alpha",
      freshness: "current" as const,
      asOfMs: NOW,
      jobs: [],
      pending: [],
      capabilities: ["workflow"],
    };
    const domains = makeState().domains;

    // 1. Reader / forbidden
    const readerElig = domainEligibility(
      domainJobs,
      { domain: "alpha", nodePlacement: true, forbidden: true },
      domains,
    );
    expect(readerElig.allowed).toBe(false);
    expect(readerElig.reason).toContain("editor, reviewer or owner");

    // 2. Node placement off
    const offElig = domainEligibility(
      domainJobs,
      { domain: "alpha", nodePlacement: false, forbidden: false },
      domains,
    );
    expect(offElig.allowed).toBe(false);
    expect(offElig.reason).toContain("Node placement is switched off");

    // 3. No workflow runner declared
    const noRunnerElig = domainEligibility(
      { ...domainJobs, capabilities: ["files"] },
      { domain: "alpha", nodePlacement: true, forbidden: false },
      domains,
    );
    expect(noRunnerElig.allowed).toBe(false);
    expect(noRunnerElig.reason).toContain("No workflow runner is declared");

    // Start face for ineligible domain shows NO input fields and NO submit act
    const blockedFace = workflowsVm(
      makeState({
        placements: { alpha: { domain: "alpha", nodePlacement: false, forbidden: false } },
        mode: {
          kind: "start",
          target: "domain:alpha",
          draft: { workflow: "", version: "1", jsonInput: "{}", schemaValues: {} },
          error: null,
        },
      }),
    ).face;
    expect(blockedFace.lead).toContain("Node placement is switched off");
    expect(blockedFace.fields ?? []).toHaveLength(0);
    expect(blockedFace.acts).toHaveLength(0);
  });

  it("builds schema-driven form controls when a workflow schema is known, else checks 16 KiB JSON", () => {
    const schema: WorkflowInputSchema = {
      type: "object",
      required: ["topic"],
      properties: {
        topic: { type: "string", title: "Topic" },
        scope: { type: "string", title: "Scope", enum: ["week", "month"] },
      },
    };
    const withSchema = workflowsVm(
      makeState({
        schemas: { "alpha:digest": schema },
        mode: {
          kind: "start",
          target: "domain:alpha",
          draft: {
            workflow: "digest",
            version: "1",
            jsonInput: "{}",
            schemaValues: { topic: "harbor", scope: "week" },
          },
          error: null,
        },
      }),
    ).face;
    expect(withSchema.fields?.map((f) => f.id)).toEqual([
      "workflow-domain-name",
      "workflow-domain-version",
      "schema:topic",
    ]);
    expect(withSchema.choices?.map((c) => c.id)).toContain("schema:scope");
    expect(withSchema.acts.find((a) => a.id === "submit-start")?.off).toBeNull();

    // Without schema: invalid JSON disables Start workflow before sending
    const badJson = workflowsVm(
      makeState({
        mode: {
          kind: "start",
          target: "domain:alpha",
          draft: {
            workflow: "nightly-sync",
            version: "2",
            jsonInput: "{not-json",
            schemaValues: {},
          },
          error: null,
        },
      }),
    ).face;
    expect(badJson.acts.find((a) => a.id === "submit-start")?.off).toContain("valid JSON");
  });

  it("renders ended detail with proposals and safe links only, stripping unsafe links", () => {
    const vm = workflowsVm(
      makeState({
        jobs: {
          failed: null,
          value: {
            domains: [
              {
                domain: "alpha",
                freshness: "current",
                asOfMs: NOW,
                capabilities: ["workflow"],
                pending: [],
                jobs: [
                  wfJob("j-ended", "succeeded", {
                    workflow: {
                      workflowName: "triage",
                      version: "1",
                      runId: "wf-ended-1",
                      state: "succeeded",
                      summary: "Sorted 6 items.",
                      links: [
                        { label: "Run", href: "/linked/t3/runner-node/wf-ended-1", kind: "run" },
                        { label: "Report", href: "https://docs.example/triage", kind: "report" },
                        { label: "XSS", href: "javascript:alert(1)", kind: "report" },
                      ],
                      proposals: [{ id: "prop-1", kind: "move", summary: "Move 2 notes" }],
                    },
                  }),
                ],
              },
            ],
          },
        },
        mode: { kind: "detail", itemId: "ended-job:j-ended" },
      }),
    );

    expect(vm.face.lead).toContain("Sorted 6 items.");
    expect(vm.face.rows.map((r) => r.title)).toEqual(["Move 2 notes", "Run", "Report"]);
  });
});

describe("WorkflowsPlace integration: idempotent answer retry, remote refusal, and Activity rollup", () => {
  let callMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.clearAllMocks();
    clearStartDraft("domain:alpha");
    clearStartDraft("local");
    clearAnswerReasonDraft("wf-q:approve-release");
    publishedStore.setState({ places: [] });
    companionStore.setState({ on: true, status: connectedStatus() });
    showPlaces(["activity", "workflows"]);

    callMock = vi.fn(async (op: string, input: Record<string, unknown>) => {
      if (op === "companion.workflows") {
        if (input.afterRevision !== undefined) {
          return await new Promise(() => {});
        }
        return localSnapshot({
          runs: [localRun("wf-q", { status: "waiting" })],
          questions: [localQuestion("wf-q")],
        });
      }
      if (op === "app.domains") {
        return {
          domains: [
            {
              id: "d-alpha",
              domain: "alpha",
              name: "alpha",
              server: "https://hq.example",
              kind: "synced",
            },
          ],
        };
      }
      if (op === "companion.workflow_answer") {
        return { answerId: input.answerId, alreadyAnswered: false };
      }
      if (op === "jobs.submit") {
        return { outcome: "accepted", job_id: "j-new", sentence: "Accepted." };
      }
      throw new Error(`unexpected op: ${op}`);
    });

    resetCoreClientForTest({
      call: callMock as unknown as CoreClient["call"],
      watch: vi.fn(),
      describe: vi.fn(),
    } as unknown as CoreClient);

    vi.mocked(jobsSubscribe).mockImplementation(async (on) => {
      on({
        domains: [
          {
            domain: "alpha",
            freshness: "current",
            asOfMs: NOW,
            capabilities: ["workflow"],
            jobs: [
              wfJob("j-remote", "claimed", {
                note: "confirm — Proceed?",
                workflow: {
                  workflowName: "nightly-sync",
                  version: "2",
                  runId: "wf-remote-9",
                  state: "waiting",
                  step: "confirm",
                  url: "/linked/t3/runner-node/wf-remote-9",
                  question: {
                    id: "q-9",
                    prompt: "Proceed?",
                    url: "/linked/t3/runner-node/wf-remote-9?question=q-9",
                  },
                  links: [],
                  proposals: [],
                },
              }),
            ],
            pending: [],
          },
        ],
      } satisfies JobsVm);
      return "jobs-sub";
    });

    vi.mocked(jobsPlacement).mockResolvedValue({
      domain: "alpha",
      nodePlacement: true,
      forbidden: false,
    } satisfies JobsPlacementVm);
  });

  afterEach(() => {
    resetCoreClientForTest();
  });

  const place = (id: string): PlaceVm | undefined =>
    publishedStore.getState().places.find((p) => p.id === id);

  it("publishes under Activity and reuses the same answerId on retry after a lost connection", async () => {
    render(
      <>
        <WorkflowsPlace />
        <ActivityPlace at={[]} />
      </>,
    );

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    const wf = place("workflows");
    const actPlace = place("activity");
    expect(wf?.reading).toMatchObject({ tone: "warn", text: "2 need you" });
    expect(actPlace?.face.rows.some((r) => r.id === "part:workflows")).toBe(true);
    expect(actPlace?.reading).toMatchObject({ tone: "warn", text: "2 need you" });

    // Open local answer form
    const answerBtn = wf?.face.rows
      .find((r) => r.id === "ask:wf-q:approve-release")
      ?.acts?.find((a) => a.id === "answer");
    expect(answerBtn).toBeDefined();
    act(() => {
      void answerBtn?.run();
    });

    // Pick "Approve"
    const choiceControl = place("workflows")?.face.choices?.[0];
    act(() => {
      choiceControl?.choose("Approve");
    });

    // First send fails (simulated lost connection); retry must reuse the EXACT same answerId
    let attempts = 0;
    const seenIds: string[] = [];
    callMock.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      if (op === "companion.workflow_answer") {
        attempts += 1;
        seenIds.push(String(input.answerId));
        if (attempts === 1) {
          throw {
            code: "UNAVAILABLE",
            reason: "disconnected",
            message: "Connection lost before receipt.",
            retryable: true,
          };
        }
        return { answerId: input.answerId, alreadyAnswered: false };
      }
      if (op === "companion.workflows") return await new Promise(() => {});
      return {};
    });

    const sendAct1 = place("workflows")?.face.acts.find((a) => a.id === "send-answer");
    await act(async () => {
      const err = await sendAct1?.run();
      expect(err).toBe("Connection lost before receipt.");
    });

    const sendAct2 = place("workflows")?.face.acts.find((a) => a.id === "send-answer");
    await act(async () => {
      const err = await sendAct2?.run();
      expect(err).toBeNull();
    });

    expect(seenIds).toHaveLength(2);
    expect(seenIds[0]).toBe(seenIds[1]);
  });

  it("opens remote questions via companionOpen and surfaces LinkNotPaired / PeerUnreachable refusals", async () => {
    vi.mocked(companionOpen).mockRejectedValueOnce({
      code: "UNAVAILABLE",
      reason: "peer_unreachable",
      message: "That machine's T3 Code is not reachable right now.",
      retryable: true,
    });

    render(<WorkflowsPlace />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    const openRemote = place("workflows")
      ?.face.rows.find((r) => r.id === "job:j-remote")
      ?.acts?.find((a) => a.id === "open-t3");
    expect(openRemote).toBeDefined();

    await act(async () => {
      const err = await openRemote?.run();
      expect(err).toBe("That machine's T3 Code is not reachable right now.");
    });
    expect(companionOpen).toHaveBeenCalledWith({
      environmentId: "runner-node",
      workflowRunId: "wf-remote-9",
      workflowQuestionId: "q-9",
    });
  });

  it("submits a domain workflow.run job with runs_on=node:workflow after passing eligibility", async () => {
    render(<WorkflowsPlace />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    const startBtn = place("workflows")?.face.acts.find((a) => a.id === "start");
    act(() => {
      void startBtn?.run();
    });

    const targetChoice = place("workflows")?.face.choices?.find(
      (c) => c.id === "workflow-start-target",
    );
    act(() => {
      targetChoice?.choose("domain:alpha");
    });

    const fields = place("workflows")?.face.fields ?? [];
    act(() => {
      fields.find((f) => f.id === "workflow-domain-name")?.change("nightly-sync");
      fields.find((f) => f.id === "workflow-domain-version")?.change("2");
      fields.find((f) => f.id === "workflow-input-json")?.change('{"scope":"all"}');
    });

    const submitBtn = place("workflows")?.face.acts.find((a) => a.id === "submit-start");
    expect(submitBtn?.off).toBeNull();
    await act(async () => {
      const err = await submitBtn?.run();
      expect(err).toBeNull();
    });

    expect(callMock).toHaveBeenCalledWith("jobs.submit", {
      target: { server: "https://hq.example", domain: "alpha" },
      kind: "workflow.run",
      runs_on: "node:workflow",
      input: {
        refs: [],
        params: {
          workflow: "nightly-sync",
          version: "2",
          input: { scope: "all" },
        },
      },
    });
  });

  it("takes the same local run up again only for the same input", async () => {
    render(<WorkflowsPlace />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const keys: string[] = [];
    callMock.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      if (op === "companion.workflow_start") {
        keys.push(String(input.idempotencyKey));
        throw { code: "UNAVAILABLE", reason: "x", message: "Lost.", retryable: true };
      }
      return await new Promise(() => {});
    });
    const face = () => place("workflows")?.face;
    act(
      () =>
        void face()
          ?.acts.find((a) => a.id === "start")
          ?.run(),
    );
    act(() =>
      face()
        ?.choices?.find((c) => c.id === "workflow-start-target")
        ?.choose("local"),
    );
    const send = async (text: string) => {
      act(() =>
        face()
          ?.fields?.find((f) => f.id === "workflow-input-json")
          ?.change(text),
      );
      await act(async () => {
        await face()
          ?.acts.find((a) => a.id === "submit-start")
          ?.run();
      });
    };
    await send('{"drive":"alpha"}');
    await send('{"drive":"alpha"}');
    await send('{"drive":"beta"}');
    expect(keys).toHaveLength(3);
    expect(keys[1]).toBe(keys[0]);
    expect(keys[2]).not.toBe(keys[0]);
  });

  it("says that a run had gone when it was cancelled, and leaves what was opened since", async () => {
    render(<WorkflowsPlace />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    let go: () => void = () => {};
    callMock.mockImplementation(
      async (op: string) =>
        await new Promise((done) => {
          if (op === "companion.workflow_start") go = () => done({});
        }),
    );
    const face = () => place("workflows")?.face;
    const open = () =>
      act(
        () =>
          void face()
            ?.acts.find((a) => a.id === "start")
            ?.run(),
      );
    open();
    act(() =>
      face()
        ?.choices?.find((c) => c.id === "workflow-start-target")
        ?.choose("local"),
    );
    let said: unknown;
    await act(async () => {
      const sent = face()?.acts.find((a) => a.id === "submit-start");
      void Promise.resolve(sent?.run()).then((sentence) => {
        said = sentence;
      });
    });
    act(() => face()?.cancel?.());
    open();
    await act(async () => go());
    expect(said).toMatch(/had already been sent when you cancelled\.$/);
    expect(face()?.acts.some((a) => a.id === "submit-start")).toBe(true);
  });

  it("says of a late failure whose it is, and keeps it out of the next question", async () => {
    render(<WorkflowsPlace />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    let go: () => void = () => {};
    callMock.mockImplementation(
      async (op: string) =>
        await new Promise((_, no) => {
          if (op === "companion.workflow_start") go = () => no({ code: "x", message: "Lost." });
        }),
    );
    const face = () => place("workflows")?.face;
    const open = () =>
      act(
        () =>
          void face()
            ?.acts.find((a) => a.id === "start")
            ?.run(),
      );
    open();
    act(() =>
      face()
        ?.choices?.find((c) => c.id === "workflow-start-target")
        ?.choose("local"),
    );
    let said: unknown;
    await act(async () => {
      const sent = face()?.acts.find((a) => a.id === "submit-start");
      void Promise.resolve(sent?.run()).then((sentence) => {
        said = sentence;
      });
    });
    act(() => face()?.cancel?.());
    open();
    await act(async () => go());
    expect(said).toMatch(/^“.+”: /);
    expect(JSON.stringify(face())).not.toContain("Lost.");
    expect(face()?.acts.some((a) => a.id === "submit-start")).toBe(true);
  });
});
