/**
 * The companion without keeper's core (companion E01 S6): view models as `keeper-companion-api`
 * declares them, and a stand-in that answers the `companion.*` operations from memory. The tests,
 * the places' study page and `bun run dev`'s mock shell read it; the rules are Rust's.
 *
 * The mock shell reads `?companion=`: `off` (the default: switch it on, then connect), `on`
 * (connected), `none`, `other`, `version`, `revoked`, `taken` (revoked, with a choice that stands),
 * `down` (it ran, with a choice that stands), `readers`, `zone`, `disk` and `unavailable`, each one state of `companion.status`.
 */
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import type { CompanionWorkflowsVm } from "@/lib/ipc/gen/CompanionWorkflowsVm";
import type { LinkedMachineVm } from "@/lib/ipc/gen/LinkedMachineVm";
import type { OrganizeInput } from "@/lib/ipc/gen/OrganizeInput";
import type { OtherMachinesVm } from "@/lib/ipc/gen/OtherMachinesVm";
import type { PendingApprovalVm } from "@/lib/ipc/gen/PendingApprovalVm";
import type { RunPhaseVm } from "@/lib/ipc/gen/RunPhaseVm";
import type { SendInput } from "@/lib/ipc/gen/SendInput";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { StopInput } from "@/lib/ipc/gen/StopInput";
import type { ThreadMachineVm } from "@/lib/ipc/gen/ThreadMachineVm";
import type { ThreadProjectVm } from "@/lib/ipc/gen/ThreadProjectVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import type { TranscriptEventVm } from "@/lib/ipc/gen/TranscriptEventVm";
import type { TranscriptInput } from "@/lib/ipc/gen/TranscriptInput";
import type { TranscriptItemVm } from "@/lib/ipc/gen/TranscriptItemVm";
import type { WorkflowAnswerInput } from "@/lib/ipc/gen/WorkflowAnswerInput";
import type { WorkflowCancelInput } from "@/lib/ipc/gen/WorkflowCancelInput";
import type { WorkflowQuestionVm } from "@/lib/ipc/gen/WorkflowQuestionVm";
import type { WorkflowRunVm } from "@/lib/ipc/gen/WorkflowRunVm";
import type { WorkflowStartInput } from "@/lib/ipc/gen/WorkflowStartInput";
import type { WorkflowSummaryVm } from "@/lib/ipc/gen/WorkflowSummaryVm";

/** `CompanionReason::sentence`, word for word (`keeper-companion-api`). */
export const COMPANION_SENTENCE: Record<CompanionReason, string> = {
  unavailable: "The companion is not available in this build of keeper.",
  off: "The companion is switched off on this device.",
  no_cli:
    "keeper cannot find the companion's command line on this device; if it is not on keeper's own PATH, set KEEPER_COMPANION_CLI to its full path and start keeper again.",
  not_running: "The companion server is not running on this device.",
  not_yours: "The companion server on this device is not yours, so keeper does not connect to it.",
  wrong_version: "The companion server speaks a version keeper does not read; update one of them.",
  not_connected: "keeper is not connected to the companion server yet.",
  revoked: "You took keeper's access back in the companion; connect again to use it here.",
  no_consent: "You have not chosen which conversations keeper keeps.",
  readers_changed:
    "The drive's readers changed since you chose it; keeper waits until you choose again.",
  zone_not_kept:
    "The sessions folder is not kept on this device, so keeper writes no conversation there; keep the drive on this device and pin its sessions folder in Files.",
  disk: "keeper could not write a conversation to the disk.",
};

const VERSION = "0.1.17";
/** The server answers, whatever keeps keeper from using it. */
const FOUND: readonly CompanionReason[] = [
  "wrong_version",
  "not_connected",
  "revoked",
  "no_consent",
  "readers_changed",
  "zone_not_kept",
  "disk",
];
const CONNECTED: readonly CompanionReason[] = [
  "no_consent",
  "readers_changed",
  "zone_not_kept",
  "disk",
];

/** The status keeper answers for `reason`; `null` is connected with everything well. */
export function companionStatus(reason: CompanionReason | null): CompanionStatusVm {
  const connected = reason === null || CONNECTED.includes(reason);
  const found = reason === null || FOUND.includes(reason);
  return {
    available: connected,
    enabled: reason !== "off",
    found,
    version: found ? VERSION : null,
    connected,
    history:
      !connected || reason === "no_consent"
        ? "not_chosen"
        : reason === null
          ? "keeping"
          : "stopped",
    reason,
    sentence: reason === null ? "" : COMPANION_SENTENCE[reason],
  };
}

/** A project of the fixture's one server: its `key` is how a session's `t3_projects` names it. */
export const companionProject = (
  id: string,
  title: string,
  folder: string,
  pinnedAtMs: number | null = null,
): ThreadProjectVm => ({
  id,
  key: `env-fixture/${id}`,
  title,
  folder,
  pinnedAtMs,
});

export const HERE: ThreadMachineVm = {
  environmentId: "env-fixture",
  label: "",
  here: true,
  oldMs: null,
};

/** A machine linked in the fixture's one server, called as its environment without `env-`. */
export const companionMachine = (
  environmentId: string,
  parts: Partial<LinkedMachineVm> = {},
): LinkedMachineVm => ({
  environmentId,
  label: environmentId.replace(/^env-/, ""),
  state: "answers",
  heardAtMs: 0,
  complete: true,
  sentence: null,
  ...parts,
});

/** A conversation of `machine`: it says when its rows are from once the machine does not answer. */
export function linkedThread(
  machine: LinkedMachineVm,
  id: string,
  parts: Partial<ThreadRowVm> = {},
): ThreadRowVm {
  const { environmentId, label, state, heardAtMs } = machine;
  const project = parts.project ?? companionProject("orchard", "Orchard", "orchard");
  return companionThread(id, {
    ...parts,
    machine: { environmentId, label, here: false, oldMs: state === "answers" ? null : heardAtMs },
    project: { ...project, key: `${environmentId}/${project.id}` },
  });
}

const OTHERS_ON: OtherMachinesVm = { access: "on", sentence: null };
/** `others_sentence` (`keeper-companion-api`), for a person who did not switch them on. */
const othersOff = (count: number): OtherMachinesVm => ({
  access: "off",
  sentence:
    count === 0
      ? null
      : `The conversations of ${count} other ${count === 1 ? "machine" : "machines"} are left out.`,
});

/** Two linked machines as of `now`: one answers, and one has not since a while. */
export function companionLinked(now: number): { machines: LinkedMachineVm[]; rows: ThreadRowVm[] } {
  const birch = companionMachine("env-birch", { heardAtMs: now });
  const cedar = companionMachine("env-cedar", {
    state: "silent",
    heardAtMs: now - 95 * 60_000,
    sentence: "cedar does not answer.",
  });
  return {
    machines: [birch, cedar],
    rows: [
      linkedThread(birch, "t-graft", {
        title: "Graft the old pear trees",
        state: "needs_you",
        updatedAtMs: now - 3 * 60_000,
      }),
      linkedThread(birch, "t-berths", {
        title: "Count the seedlings",
        state: "working",
        updatedAtMs: now - 6 * 60_000,
      }),
      linkedThread(cedar, "t-roof", {
        title: "Mend the greenhouse roof",
        state: "needs_you",
        updatedAtMs: now - 100 * 60_000,
      }),
    ],
  };
}

export const companionThread = (id: string, parts: Partial<ThreadRowVm> = {}): ThreadRowVm => ({
  id,
  machine: HERE,
  title: id,
  project: companionProject("harbor", "Harbor plan", "harbor-plan"),
  state: "idle",
  needs: null,
  pinned: false,
  pinOrderKey: null,
  group: null,
  tags: [],
  updatedAtMs: 0,
  snoozedUntilMs: null,
  working: parts.state === "working",
  subagents: 0,
  model: null,
  saved: null,
  error: null,
  ...parts,
});

export const companionPage = (
  rows: ThreadRowVm[],
  parts: Partial<ThreadsPageVm> = {},
): ThreadsPageVm => ({
  revision: 1,
  counts: { active: rows.length, settled: 0, archived: 0 },
  rows,
  machines: [],
  others: othersOff(0),
  nextCursor: null,
  asOfMs: 0,
  live: true,
  ...parts,
});

const FERRY = companionProject("ferry", "Ferry timetable", "ferry");
const MINUTE = 60_000;

/** A person's conversations on every shelf, as of `now`. */
export function companionThreads(now: number): ThreadRowVm[] {
  const at = (minutes: number) => now - minutes * MINUTE;
  return [
    companionThread("t-dates", {
      title: "Move the opening dates",
      state: "needs_you",
      needs: "question",
      updatedAtMs: at(2),
    }),
    companionThread("t-berths", {
      title: "Draw the berth map again",
      state: "working",
      subagents: 2,
      pinned: true,
      updatedAtMs: at(1),
    }),
    companionThread("t-prices", {
      title: "Check the ticket prices",
      project: FERRY,
      state: "working",
      updatedAtMs: at(4),
    }),
    companionThread("t-import", {
      title: "Import last year's sailings",
      project: FERRY,
      state: "failed",
      error: "The file could not be read.",
      updatedAtMs: at(50),
    }),
    companionThread("t-winter", {
      title: "Winter timetable",
      project: FERRY,
      state: "snoozed",
      snoozedUntilMs: now + 3 * 24 * 60 * MINUTE,
      updatedAtMs: at(300),
    }),
    companionThread("t-signs", {
      title: "Signs for the north pier",
      updatedAtMs: at(1_500),
      saved: "keeper://d/harbor/path/60-sessions/active/harbor-plan/conversations/signs.md",
    }),
    ...Array.from({ length: 60 }, (_, index) =>
      companionThread(`t-settled-${index}`, {
        title: `Weekly report ${60 - index}`,
        project: index % 3 === 0 ? FERRY : undefined,
        state: "settled",
        updatedAtMs: at(2_000 + index * 1_440),
      }),
    ).map((row) => ({ ...row, project: row.project ?? companionThread("").project })),
    companionThread("t-first", {
      title: "First sketch of the harbor",
      state: "archived",
      updatedAtMs: at(200_000),
    }),
  ];
}

const shelfOf = ({ state }: ThreadRowVm): Shelf =>
  state === "archived" ? "archived" : state === "settled" ? "settled" : "active";
const rankOf = ({ state, pinned }: ThreadRowVm) =>
  pinned ? 0 : state === "needs_you" ? 1 : state === "working" ? 2 : 3;
const comparePinKey = (a: ThreadRowVm, b: ThreadRowVm) => {
  if (!a.pinned || !b.pinned) return 0;
  if (a.pinOrderKey !== null && b.pinOrderKey !== null) {
    return a.pinOrderKey < b.pinOrderKey ? -1 : a.pinOrderKey > b.pinOrderKey ? 1 : 0;
  }
  if (a.pinOrderKey !== null) return -1;
  if (b.pinOrderKey !== null) return 1;
  return 0;
};

export function companionSettings(
  status: CompanionStatusVm,
  parts: Partial<CompanionSettingsVm> = {},
): CompanionSettingsVm {
  const { found, version, connected } = status;
  const speaks = found && version !== null && status.reason !== "wrong_version";
  return {
    status,
    server: speaks
      ? {
          version,
          origin: "http://127.0.0.1:4100",
          accessEndsAtMs: connected ? Date.UTC(2027, 0, 21, 12) : null,
        }
      : null,
    otherMachines: { access: "off", sentence: null },
    projects: connected ? [companionThread("").project, FERRY] : [],
    choices: [],
    // keeper's own, whatever the companion does.
    drives: [
      {
        id: "d-harbor",
        domain: "harbor",
        name: "harbor",
        readers: [
          { id: "ada", name: "Ada", agent: false },
          { id: "bo", name: "Bo", agent: false },
          { id: "scout", name: "Scout", agent: true },
        ],
        sessionsKept: true,
      },
      {
        id: "d-family",
        domain: "family",
        name: "papers",
        readers: [{ id: "ada", name: "Ada", agent: false }],
        sessionsKept: false,
      },
      { id: "d-club", domain: "club", name: "club", readers: null, sessionsKept: true },
    ],
    ...parts,
  };
}

const SCENES: Readonly<Record<string, CompanionReason | null>> = {
  off: "off",
  on: "no_consent",
  none: "not_running",
  command: "no_cli",
  other: "not_yours",
  version: "wrong_version",
  revoked: "revoked",
  taken: "revoked",
  down: "not_running",
  readers: "readers_changed",
  zone: "zone_not_kept",
  disk: "disk",
  unavailable: "unavailable",
};

const refused = (code: string, reason: string, message: string) => ({
  code,
  reason,
  message,
  retryable: code === "UNAVAILABLE",
});

/** The companion in memory: what the mock shell answers `core_call("companion.*")` with. */
export function companionFake(
  scene: string,
  now = Date.now(),
  threads: ThreadRowVm[] = companionThreads(now),
  /** The machines linked in the companion: shown once `companion.other_machines` switched them on. */
  linked: { machines: LinkedMachineVm[]; rows: ThreadRowVm[] } = { machines: [], rows: [] },
) {
  let othersOn = false;
  let reason = scene in SCENES ? SCENES[scene] : "off";
  let rows = threads;
  let revision = 1;
  let choices: CompanionSettingsVm["choices"] = [];
  const waiting = new Set<() => void>();
  /** The archive is counted only once it was asked for, as in Rust (`index/shelf.rs`). */
  let archiveRead = false;

  // Per-thread live transcripts for `companion.transcript`, `companion.send`, and `companion.stop`.
  interface MockThreadStream {
    title: string;
    sequence: number;
    runId: string | null;
    runPhase: RunPhaseVm;
    lastError: string | null;
    pending: PendingApprovalVm | null;
    items: TranscriptItemVm[];
    events: TranscriptEventVm[];
    waiters: Set<() => void>;
    timers: Set<ReturnType<typeof setTimeout>>;
    startedStream: boolean;
  }
  const appliedCommands = new Map<string, { messageId: string; sequence: number }>();
  const streams = new Map<string, MockThreadStream>();

  // Local workflows for story 5.4 (`companion.workflows`, `companion.workflow_*`):
  // one local run that works, one that asks, and one that ended lately.
  let wfRevision = 1;
  const wfWaiters = new Set<() => void>();
  const appliedAnswers = new Set<string>();
  const appliedStarts = new Map<string, { runId: string; workflow: string }>();
  const localWorkflowDefs: WorkflowSummaryVm[] = [
    {
      name: "weekly-digest",
      version: 2,
      triggers: ["manual"],
      asks: [{ kind: "approval", label: "Review draft" }],
    },
    {
      name: "release-check",
      version: 1,
      triggers: ["manual"],
      asks: [{ kind: "decision", label: "Confirm sign-off" }],
    },
  ];
  let localWorkflowRuns: WorkflowRunVm[] = [
    {
      runId: "wf-local-asking",
      workflow: "release-check",
      version: 1,
      title: "Release check — harbor v2.4",
      status: "waiting",
      detail: "Waiting for sign-off before tagging",
      resultPreview: null,
      pauses: 1,
      retired: false,
      resumesAtMs: null,
      parentRunId: null,
      tags: ["release"],
      doneSteps: 2,
      failedSteps: 0,
      currentStep: {
        name: "Confirm release notes",
        kind: "ask",
        status: "waiting",
        startedAtMs: now - 3 * MINUTE,
      },
      startedAtMs: now - 12 * MINUTE,
      updatedAtMs: now - 3 * MINUTE,
      endedAtMs: null,
    },
    {
      runId: "wf-local-working",
      workflow: "weekly-digest",
      version: 2,
      title: "Weekly harbor digest",
      status: "running",
      detail: "Drafting summary from 14 notes",
      resultPreview: null,
      pauses: 0,
      retired: false,
      resumesAtMs: null,
      parentRunId: null,
      tags: ["digest"],
      doneSteps: 1,
      failedSteps: 0,
      currentStep: {
        name: "Drafting weekly summary",
        kind: "agent",
        status: "running",
        startedAtMs: now - 2 * MINUTE,
      },
      startedAtMs: now - 5 * MINUTE,
      updatedAtMs: now - MINUTE,
      endedAtMs: null,
    },
    {
      runId: "wf-local-ended",
      workflow: "weekly-digest",
      version: 2,
      title: "Weekly harbor digest (last week)",
      status: "completed",
      detail: null,
      resultPreview: "Published 3 summaries to Harbor notes.",
      pauses: 0,
      retired: false,
      resumesAtMs: null,
      parentRunId: null,
      tags: ["digest"],
      doneSteps: 4,
      failedSteps: 0,
      currentStep: null,
      startedAtMs: now - 90 * MINUTE,
      updatedAtMs: now - 82 * MINUTE,
      endedAtMs: now - 82 * MINUTE,
    },
  ];
  let localWorkflowQuestions: WorkflowQuestionVm[] = [
    {
      runId: "wf-local-asking",
      name: "approve-release",
      kind: "decision",
      title: "Publish harbor v2.4 release notes?",
      choices: [
        {
          value: "Approve",
          description: "Tag and publish the release notes",
          requireReason: false,
        },
        {
          value: "Revise",
          description: "Send back for edits",
          requireReason: true,
        },
        { value: "Hold", description: "Pause without publishing", requireReason: false },
      ],
      body: "All 4 checks passed and 2 changelog notes were added.",
      links: [{ label: "Release checklist", url: "https://docs.example/harbor/v2-4" }],
      askedAtMs: now - 3 * MINUTE,
      threadId: null,
      threadEnvironmentId: null,
    },
  ];
  const workflowsSnapshot = (): CompanionWorkflowsVm => ({
    environmentId: "env-fixture",
    revision: wfRevision,
    live: !down,
    workflows: localWorkflowDefs,
    runs: localWorkflowRuns,
    questions: localWorkflowQuestions,
    definitionProblem: null,
    unlistedRuns: 0,
    unlistedQuestions: 0,
  });
  const wfMoved = () => {
    wfRevision += 1;
    for (const wake of [...wfWaiters]) wake();
  };

  const wakeStream = (stream: MockThreadStream) => {
    for (const wake of [...stream.waiters]) wake();
  };

  const pushStreamEvent = (stream: MockThreadStream, delta: TranscriptEventVm["delta"]): number => {
    stream.sequence += 1;
    const seq = stream.sequence;
    stream.events.push({ sequence: seq, delta });
    if (delta.kind === "message_updated") {
      const existing = stream.items.find(
        (item): item is Extract<TranscriptItemVm, { kind: "message" }> =>
          item.kind === "message" && item.id === delta.id,
      );
      if (existing) {
        existing.text = delta.text;
        existing.streaming = delta.streaming;
      } else {
        stream.items.push({
          kind: "message",
          id: delta.id,
          role: delta.role,
          text: delta.text,
          streaming: delta.streaming,
          atMs: delta.atMs,
          inherited: false,
          attachments: [],
        });
      }
    } else if (delta.kind === "tool_call_updated") {
      const idx = stream.items.findIndex(
        (item) => item.kind === "tool_call" && item.tool.id === delta.tool.id,
      );
      if (idx === -1) {
        stream.items.push({ kind: "tool_call", tool: delta.tool });
      } else {
        stream.items[idx] = { kind: "tool_call", tool: delta.tool };
      }
    } else if (delta.kind === "run_state") {
      stream.runId = delta.runId || stream.runId;
      stream.runPhase = delta.phase;
      stream.lastError = delta.error;
    } else if (delta.kind === "pending_approval") {
      stream.pending = delta.pending;
    }
    wakeStream(stream);
    return seq;
  };

  const clearStreamTimers = (stream: MockThreadStream) => {
    for (const timer of stream.timers) clearTimeout(timer);
    stream.timers.clear();
  };

  const scheduleReply = (stream: MockThreadStream, chunks: readonly string[], runId: string) => {
    clearStreamTimers(stream);
    const messageId = `msg-${runId}`;
    const toolId = `tool-${runId}`;
    stream.runId = runId;
    stream.runPhase = "running";
    pushStreamEvent(stream, {
      kind: "run_state",
      runId,
      phase: "running",
      error: null,
    });
    pushStreamEvent(stream, {
      kind: "tool_call_updated",
      tool: {
        id: toolId,
        name: "command_execution",
        title: "Read 60-sessions/harbor-plan/berths.md",
        status: "running",
        atMs: Date.now(),
      },
    });
    let accumulated = "";
    const startedAtMs = Date.now();
    const stepMs = 450;
    const tTool = setTimeout(() => {
      stream.timers.delete(tTool);
      pushStreamEvent(stream, {
        kind: "tool_call_updated",
        tool: {
          id: toolId,
          name: "command_execution",
          title: "Read 60-sessions/harbor-plan/berths.md",
          status: "completed",
          atMs: Date.now(),
        },
      });
    }, stepMs);
    stream.timers.add(tTool);

    chunks.forEach((chunk, index) => {
      const isLast = index === chunks.length - 1;
      accumulated += chunk;
      const wholeText = accumulated;
      const timer = setTimeout(
        () => {
          stream.timers.delete(timer);
          pushStreamEvent(stream, {
            kind: "message_updated",
            id: messageId,
            role: "assistant",
            text: wholeText,
            streaming: !isLast,
            atMs: startedAtMs,
          });
          if (isLast) {
            pushStreamEvent(stream, {
              kind: "run_state",
              runId,
              phase: "completed",
              error: null,
            });
          }
        },
        stepMs * (index + 2),
      );
      stream.timers.add(timer);
    });
  };

  const getStream = (threadId: string): MockThreadStream => {
    const existing = streams.get(threadId);
    if (existing) return existing;
    const row = rows.find(({ id }) => id === threadId);
    if (!row) {
      throw refused(
        "NOT_FOUND",
        "unknown_thread",
        "The companion server holds no such conversation.",
      );
    }
    const pending: PendingApprovalVm | null =
      threadId === "t-dates"
        ? {
            requestId: "req-dates-1",
            kind: "approval",
            label: "command",
            prompt: "git diff --stat 60-sessions/harbor-plan",
            atMs: now - 30_000,
          }
        : null;
    const items: TranscriptItemVm[] =
      threadId === "t-berths"
        ? [
            {
              kind: "message",
              id: "u-berths-1",
              role: "user",
              text: "Review the north pier berth widths and summarize what changed.",
              streaming: false,
              atMs: now - 60_000,
              inherited: false,
              attachments: [],
            },
          ]
        : threadId === "t-dates"
          ? [
              {
                kind: "message",
                id: "u-dates-1",
                role: "user",
                text: "Shift the spring opening dates by one week.",
                streaming: false,
                atMs: now - 120_000,
                inherited: false,
                attachments: [],
              },
              {
                kind: "tool_call",
                tool: {
                  id: "tc-dates-1",
                  name: "file_change",
                  title: "60-sessions/harbor-plan/schedule.md",
                  status: "completed",
                  atMs: now - 90_000,
                },
              },
              {
                kind: "message",
                id: "a-dates-1",
                role: "assistant",
                text: "I updated the draft schedule and want to verify the diff before finishing.",
                streaming: false,
                atMs: now - 60_000,
                inherited: false,
                attachments: [],
              },
            ]
          : [
              {
                kind: "message",
                id: `u-${threadId}-1`,
                role: "user",
                text: `Continue “${row.title}”.`,
                streaming: false,
                atMs: now - 60_000,
                inherited: false,
                attachments: [],
              },
            ];
    const stream: MockThreadStream = {
      title: row.title,
      sequence: 1,
      runId: row.state === "working" ? `run-${threadId}-1` : null,
      runPhase:
        pending !== null
          ? "waiting"
          : row.state === "working"
            ? "running"
            : row.state === "failed"
              ? "failed"
              : "idle",
      lastError: row.error,
      pending,
      items,
      events: [],
      waiters: new Set(),
      timers: new Set(),
      startedStream: false,
    };
    streams.set(threadId, stream);
    return stream;
  };

  const transcriptSnapshot = (
    threadId: string,
    stream: MockThreadStream,
  ): CompanionTranscriptVm => ({
    threadId,
    title: stream.title,
    sequence: stream.sequence,
    runId: stream.runId,
    runPhase: stream.runPhase,
    lastError: stream.lastError,
    pending: stream.pending,
    reset: true,
    live: !down,
    items: stream.items.map((item) => ({ ...item })),
    events: [],
  });

  const transcriptDelta = (
    threadId: string,
    stream: MockThreadStream,
    after: number,
  ): CompanionTranscriptVm => ({
    threadId,
    title: stream.title,
    sequence: stream.sequence,
    runId: stream.runId,
    runPhase: stream.runPhase,
    lastError: stream.lastError,
    pending: stream.pending,
    reset: false,
    live: !down,
    items: [],
    events: stream.events.filter((e) => e.sequence > after),
  });
  // It ran, and stopped a while ago: keeper still has the list.
  const down = scene === "down";
  const stops = reason === "readers_changed" || reason === "zone_not_kept" || reason === "disk";
  if (stops || down || scene === "taken") {
    choices = [
      {
        scope: "all",
        projectId: null,
        projectTitle: null,
        drive: "d-harbor",
        readersSeen: reason === "readers_changed" ? ["ada", "scout"] : ["ada", "bo", "scout"],
        sinceMs: now - 3 * 24 * 60 * MINUTE,
        stopped: stops ? reason : null,
      },
    ];
  }
  const moved = () => {
    revision += 1;
    for (const wake of [...waiting]) wake();
  };
  const status = () => companionStatus(reason);
  const need = () => {
    const { connected, sentence } = status();
    if (!connected && !down) throw refused("UNAVAILABLE", reason ?? "", sentence);
  };
  const page = (shelf: Shelf, cursor = "0", limit = 50, machines = false): ThreadsPageVm => {
    need();
    const all = machines && othersOn ? [...rows, ...linked.rows] : rows;
    const count = (one: Shelf) => all.filter((row) => shelfOf(row) === one).length;
    const on = all
      .filter((row) => shelfOf(row) === shelf)
      .sort(
        (a, b) =>
          rankOf(a) - rankOf(b) ||
          comparePinKey(a, b) ||
          b.updatedAtMs - a.updatedAtMs ||
          a.id.localeCompare(b.id),
      );
    const from = Number(cursor);
    if (shelf === "archived") archiveRead = true;
    return {
      revision,
      environmentId: "env-fixture",
      counts: {
        active: count("active"),
        settled: count("settled"),
        archived: archiveRead ? count("archived") : 0,
      },
      rows: on.slice(from, from + limit),
      machines: machines && othersOn ? linked.machines : [],
      others: !machines ? othersOff(0) : othersOn ? OTHERS_ON : othersOff(linked.machines.length),
      nextCursor: from + limit < on.length ? String(from + limit) : null,
      asOfMs: down ? now - 12 * MINUTE : Date.now(),
      live: !down,
    };
  };
  /** `Companion::only_here`: another machine's conversation is changed by nothing. */
  const onlyHere = (environmentId?: string) => {
    if (environmentId === undefined || environmentId === HERE.environmentId) return;
    throw refused(
      "REFUSED",
      "other_machine",
      "This conversation is on another machine, so keeper changes nothing in it. Open it and do that there.",
    );
  };
  const organize = ({ threadId, environmentId, change, snoozedUntilMs }: OrganizeInput) => {
    need();
    onlyHere(environmentId);
    const row = rows.find(({ id }) => id === threadId);
    if (row === undefined) {
      throw refused("NOT_FOUND", "unknown_thread", "The companion holds no such conversation.");
    }
    if (change === "settle" && row.state === "working") {
      throw refused("REFUSED", "companion_refused", `“${row.title}” is working. Stop it first.`);
    }
    const state = {
      settle: "settled",
      unsettle: "idle",
      archive: "archived",
      unarchive: "idle",
      snooze: "snoozed",
      unsnooze: "idle",
      // T3 takes a pinned one out of the settled, and a settled one's pin and snooze away.
      pin: row.state === "settled" ? "idle" : row.state,
      unpin: row.state,
    } as const satisfies Record<OrganizeInput["change"], ThreadRowVm["state"]>;
    const pinned = change === "pin" || (change !== "unpin" && change !== "settle" && row.pinned);
    const until =
      change === "snooze"
        ? (snoozedUntilMs ?? null)
        : change === "settle" || change === "pin" || change === "unsnooze"
          ? null
          : row.snoozedUntilMs;
    rows = rows.map((one) =>
      one === row
        ? { ...row, state: state[change], needs: null, pinned, snoozedUntilMs: until }
        : one,
    );
    moved();
    return { revision };
  };
  const answer = (operation: string, input: Record<string, unknown>): unknown => {
    switch (operation) {
      case "companion.status":
        return status();
      case "companion.settings":
        return companionSettings(status(), {
          choices,
          otherMachines: othersOn ? OTHERS_ON : othersOff(0),
        });
      case "companion.other_machines":
        need();
        othersOn = input.on === true;
        moved();
        return othersOn ? OTHERS_ON : othersOff(0);
      case "companion.threads":
        return page(
          input.shelf as Shelf,
          input.cursor as string | undefined,
          input.limit as number | undefined,
          input.machines === true,
        );
      case "companion.next": {
        const { shelf, limit, machines } = input as {
          shelf: Shelf;
          limit?: number;
          machines?: boolean;
        };
        need();
        // Another revision, not only a higher one: keeper's service may have started anew.
        if (revision !== Number(input.revision)) return page(shelf, "0", limit, machines);
        return new Promise((resolve, reject) => {
          const wake = () => {
            clearTimeout(timer);
            waiting.delete(wake);
            // Switched off meanwhile, the wait ends with that.
            try {
              resolve(page(shelf, "0", limit, machines));
            } catch (error: unknown) {
              reject(error);
            }
          };
          const timer = setTimeout(wake, 25_000);
          waiting.add(wake);
        });
      }
      case "companion.organize":
        return organize(input as unknown as OrganizeInput);
      case "companion.connect":
        reason = choices.length > 0 ? null : "no_consent";
        moved();
        return status();
      case "companion.disconnect":
        reason = "not_connected";
        othersOn = false;
        return status();
      case "companion.keep": {
        // What was chosen can be taken back whatever the server does, with the switch off too; a yes
        // needs the server it is for (`history/consent.rs`).
        if (input.drive !== null && !status().found) need();
        const {
          scope,
          projectId = null,
          drive,
          readersSeen,
        } = input as {
          scope: "project" | "all";
          projectId?: string;
          drive: string | null;
          readersSeen: string[];
        };
        choices = choices.filter((one) => one.projectId !== projectId);
        if (drive !== null) {
          const stopped = drive === "d-family" ? ("zone_not_kept" as const) : null;
          const sinceMs = Date.now();
          const known = companionSettings(companionStatus(null)).projects;
          const projectTitle = known.find(({ id }) => id === projectId)?.title ?? null;
          const choice = { scope, projectId, projectTitle, drive, readersSeen, sinceMs, stopped };
          choices = [...choices, choice];
        }
        if (status().connected) {
          reason = choices.length === 0 ? "no_consent" : (choices[0].stopped ?? null);
        }
        return status();
      }
      case "companion.neighbours":
        need();
        onlyHere(input.environmentId as string | undefined);
        return { nodes: [], pulls: [], partial: false };
      case "companion.save": {
        need();
        onlyHere(input.environmentId as string | undefined);
        const saved = "keeper://d/harbor/path/60-sessions/active/harbor-plan/conversations/now.md";
        rows = rows.map((row) => (row.id === input.threadId ? { ...row, saved } : row));
        moved();
        return { saved };
      }
      case "companion.transcript": {
        need();
        const { threadId, afterSequence } = input as unknown as TranscriptInput;
        const stream = getStream(threadId);
        // Kick off a live streaming demo reply the first time `t-berths` is opened.
        if (threadId === "t-berths" && !stream.startedStream) {
          stream.startedStream = true;
          scheduleReply(
            stream,
            [
              "Sprawdzam układ nabrzeża północnego — zażółć ",
              "gęślą jaźń 🚢\n\n",
              "1. Stanowiska 1–4 poszerzono do **4,2 m** (berths widened for ferry fenders).\n",
              "2. Przyłącza przeniesiono na ścianę wschodnią.\n\n",
              "See [berth schedule](https://harbor.example/berths) for the full table.",
            ],
            "run-berths-demo",
          );
        }
        if (afterSequence === undefined) {
          return transcriptSnapshot(threadId, stream);
        }
        const immediate = stream.events.filter((e) => e.sequence > afterSequence);
        if (immediate.length > 0) {
          return transcriptDelta(threadId, stream, afterSequence);
        }
        return new Promise((resolve, reject) => {
          const wake = () => {
            clearTimeout(timer);
            stream.waiters.delete(wake);
            try {
              need();
              resolve(transcriptDelta(threadId, stream, afterSequence));
            } catch (error: unknown) {
              reject(error);
            }
          };
          const timer = setTimeout(wake, 20_000);
          stream.waiters.add(wake);
        });
      }
      case "companion.send": {
        need();
        const { threadId, text, commandId, messageId } = input as unknown as SendInput;
        const stream = getStream(threadId);
        const existing = appliedCommands.get(commandId);
        if (existing) {
          return { commandId, messageId: existing.messageId, sequence: existing.sequence };
        }
        const resolvedMessageId = messageId ?? commandId;
        const seq = pushStreamEvent(stream, {
          kind: "message_updated",
          id: resolvedMessageId,
          role: "user",
          text,
          streaming: false,
          atMs: Date.now(),
        });
        appliedCommands.set(commandId, { messageId: resolvedMessageId, sequence: seq });
        scheduleReply(
          stream,
          [
            `Noted: “${text.slice(0, 80)}”.\n\n`,
            "Checking the session files and preparing a short reply…\n",
            "Done — everything looks consistent.",
          ],
          `run-${seq}`,
        );
        return { commandId, messageId: resolvedMessageId, sequence: seq };
      }
      case "companion.stop": {
        need();
        const { threadId } = input as unknown as StopInput;
        const stream = getStream(threadId);
        clearStreamTimers(stream);
        const seq = pushStreamEvent(stream, {
          kind: "run_state",
          runId: stream.runId ?? "",
          phase: "interrupted",
          error: null,
        });
        return { sequence: seq };
      }
      case "companion.speech_status": {
        need();
        return {
          ready: true,
          model: "Whisper Large V3 Turbo",
          languages: ["en", "pl"],
          maxDurationSecs: 60,
          reason: null,
          sentence: null,
        };
      }
      case "companion.transcribe": {
        need();
        const raw = input as { audioPcm16B64?: string; language?: string };
        if (!raw.audioPcm16B64 || raw.audioPcm16B64.trim().length === 0) {
          throw refused(
            "REFUSED",
            "speech_nothing_heard",
            "Nothing was heard — speak a bit louder or check your microphone and try again.",
          );
        }
        const text =
          raw.language === "pl"
            ? "Sprawdź status budowania i ostatnie zmiany."
            : "Check the build status and latest changes.";
        return { text };
      }
      case "companion.workflows": {
        need();
        const after = input.afterRevision as number | undefined;
        if (after === undefined || wfRevision !== Number(after)) {
          return workflowsSnapshot();
        }
        return new Promise((resolve, reject) => {
          const wake = () => {
            clearTimeout(timer);
            wfWaiters.delete(wake);
            try {
              need();
              resolve(workflowsSnapshot());
            } catch (error: unknown) {
              reject(error);
            }
          };
          const timer = setTimeout(wake, 25_000);
          wfWaiters.add(wake);
        });
      }
      case "companion.workflow_answer": {
        need();
        const {
          runId,
          name,
          choice,
          reason: why,
          answerId,
        } = input as unknown as WorkflowAnswerInput;
        if (appliedAnswers.has(answerId)) {
          return { answerId, alreadyAnswered: true };
        }
        const q = localWorkflowQuestions.find((cand) => cand.runId === runId && cand.name === name);
        if (!q) {
          throw refused("NOT_FOUND", "unknown_question", "This question is no longer open.");
        }
        const picked = q.choices.find((c) => c.value === choice);
        if (picked?.requireReason && (!why || why.trim() === "")) {
          throw refused("INVALID_ARGUMENT", "reason_required", "This choice requires a reason.");
        }
        appliedAnswers.add(answerId);
        localWorkflowQuestions = localWorkflowQuestions.filter((cand) => cand !== q);
        localWorkflowRuns = localWorkflowRuns.map((run) =>
          run.runId === runId
            ? {
                ...run,
                status: choice === "Hold" ? "stopped" : "running",
                detail: `Answered “${choice}”${why?.trim() ? `: ${why.trim()}` : ""}`,
                currentStep:
                  choice === "Hold"
                    ? null
                    : {
                        name: `Continuing after ${choice}`,
                        kind: "agent",
                        status: "running",
                        startedAtMs: Date.now(),
                      },
                updatedAtMs: Date.now(),
                endedAtMs: choice === "Hold" ? Date.now() : null,
              }
            : run,
        );
        wfMoved();
        return { answerId, alreadyAnswered: false };
      }
      case "companion.workflow_cancel": {
        need();
        const { runId } = input as unknown as WorkflowCancelInput;
        localWorkflowQuestions = localWorkflowQuestions.filter((q) => q.runId !== runId);
        localWorkflowRuns = localWorkflowRuns.map((run) =>
          run.runId === runId
            ? {
                ...run,
                status: "cancelled",
                detail: "Cancelled by you",
                currentStep: null,
                updatedAtMs: Date.now(),
                endedAtMs: Date.now(),
              }
            : run,
        );
        wfMoved();
        return { runId };
      }
      case "companion.workflow_start": {
        need();
        const { workflow, idempotencyKey, inputJson } = input as unknown as WorkflowStartInput;
        const existing = appliedStarts.get(idempotencyKey);
        if (existing) return existing;
        if (new TextEncoder().encode(inputJson).byteLength > 16 * 1024) {
          throw refused("INVALID_ARGUMENT", "input_too_large", "Input exceeds 16 KiB.");
        }
        let parsed: unknown;
        try {
          parsed = JSON.parse(inputJson);
        } catch {
          throw refused("INVALID_ARGUMENT", "invalid_json", "Input must be a JSON object.");
        }
        if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
          throw refused("INVALID_ARGUMENT", "invalid_json", "Input must be a JSON object.");
        }
        const def = localWorkflowDefs.find((w) => w.name === workflow);
        if (!def) {
          throw refused("NOT_FOUND", "unknown_workflow", `Unknown workflow “${workflow}”.`);
        }
        const runId = `wf-local-${Date.now()}`;
        localWorkflowRuns = [
          {
            runId,
            workflow: def.name,
            version: def.version,
            title: `${def.name} (started here)`,
            status: "running",
            detail: "Starting",
            resultPreview: null,
            pauses: 0,
            retired: false,
            resumesAtMs: null,
            parentRunId: null,
            tags: [],
            doneSteps: 0,
            failedSteps: 0,
            currentStep: {
              name: "Starting",
              kind: "step",
              status: "running",
              startedAtMs: Date.now(),
            },
            startedAtMs: Date.now(),
            updatedAtMs: Date.now(),
            endedAtMs: null,
          },
          ...localWorkflowRuns,
        ];
        const result = { runId, workflow: def.name };
        appliedStarts.set(idempotencyKey, result);
        wfMoved();
        return result;
      }
      default:
        throw refused("NOT_FOUND", "unknown_operation", "no such operation, domain or entity");
    }
  };
  return {
    /** Whether the switch is on. */
    on: () => status().enabled,
    turn(on: boolean) {
      if (on === status().enabled) return;
      reason = on ? "not_connected" : "off";
      for (const wake of [...waiting]) wake();
    },
    /** Answer one operation as the core does; it rejects with a `CoreError`. */
    async call(operation: string, input: unknown): Promise<unknown> {
      return answer(operation, (input ?? {}) as Record<string, unknown>);
    },
  };
}
