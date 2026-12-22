/**
 * Activity on the river map (epic-journey-places, E06-REQ-18): the agents at work, the jobs that run
 * or failed, and what this device and keeper use of it, each figure with its age. A figure that could
 * not be read says so; it is never a zero.
 */
import { useEffect, useMemo } from "react";
import type {
  Live,
  PlaceLink,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import { countLabel } from "@/lib/count-label";
import { formatFileSize } from "@/lib/file-size";
import type { AgentSessionRowVm, JobsVm } from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import { usePlatformStore } from "@/lib/stores/platform";
import { leadTo } from "./leads";
import { publishPlace } from "./published";
import {
  type DeviceRead,
  deviceSignal,
  type Heard,
  jobsSignal,
  useAgentsRead,
  useSignal,
} from "./signals";
import {
  FAILED_SAID_MS,
  failedJobs,
  failureWords,
  jobName,
  type ListedJob,
  runningJobs,
  sessionName,
} from "./work";

function runningWords({ job, current }: ListedJob): string {
  if (!current) return "Was running when its domain was last in reach";
  if (job.cancel !== null) return job.cancel;
  const where = job.ranOn?.name == null ? "" : ` on ${job.ranOn.name}`;
  return `Running${where}${job.attempts > 1 ? `, attempt ${job.attempts} of ${job.maxAttempts}` : ""}`;
}

function endedWords({ job }: ListedJob): string {
  const ended = job.state === "dead" ? "Gave up" : "Failed";
  const why = failureWords(job);
  return why === null ? ended : `${ended}: ${why}`;
}

function jobRow(listed: ListedJob): PlaceRow {
  const { domain, job, atMs, current } = listed;
  const running = job.state === "claimed";
  return {
    id: `job:${job.id}`,
    title: jobName(job.kind),
    detail: running ? runningWords(listed) : endedWords(listed),
    icon: "job",
    tone: running ? (current ? "live" : "quiet") : "warn",
    drive: { domain },
    atMs,
    target: leadTo({ to: "section", section: "jobs" }),
  };
}

// ── This device ──────────────────────────────────────────────────────────────────────────────

const NOT_KNOWN = "not known";
/** For the half second a processor takes to be seen working. */
const READING = "Reading";
const MIB = 1024 ** 2;
const GIB = 1024 ** 3;

/** Memory counted as it is sold: 16 GB is 16 times 1024³. */
function gib(bytes: number): string {
  const value = bytes / GIB;
  return value < 10 ? String(Math.floor(value * 10) / 10) : String(Math.round(value));
}

const memoryWords = (bytes: number): string =>
  bytes < GIB ? `${Math.ceil(bytes / MIB)} MB` : `${gib(bytes)} GB`;

const percent = (value: number): string =>
  value > 0 && value < 1 ? "under 1%" : `${Math.round(value)}%`;

/** The app and its background service together; `null` when neither could be found. */
function keeperWords(processes: DeviceFactsVm["keeper"]): string | null {
  if (processes.length === 0) return null;
  const cpu = processes.reduce((sum, one) => sum + one.cpuPercent, 0);
  const memory = processes.reduce((sum, one) => sum + one.memoryBytes, 0);
  return `${percent(cpu)} of the processor, ${memoryWords(memory)} of memory`;
}

function deviceRows({ facts, failed }: DeviceRead): PlaceRow[] {
  const none = facts === null && !failed ? READING : NOT_KNOWN;
  const {
    cpuPercent = null,
    memoryUsedBytes: used = null,
    memoryTotalBytes: total = null,
  } = facts ?? {};
  const { diskFreeBytes: free = null, diskTotalBytes: disk = null } = facts ?? {};
  return [
    {
      id: "device:cpu",
      title: "Processor",
      detail: cpuPercent === null ? none : `${percent(cpuPercent)} in use`,
      icon: "pulse",
    },
    {
      id: "device:memory",
      title: "Memory",
      detail:
        used === null ? none : `${gib(used)}${total === null ? "" : ` of ${gib(total)}`} GB in use`,
      icon: "memory",
    },
    {
      id: "device:disk",
      title: "Disk",
      detail:
        free === null
          ? none
          : `${formatFileSize(free)} free${disk === null ? "" : ` of ${formatFileSize(disk)}`}`,
      icon: "disk",
    },
    {
      id: "device:keeper",
      title: "keeper",
      detail: keeperWords(facts?.keeper ?? []) ?? none,
      icon: "computer",
    },
  ];
}

/** Figures older than this were not read when their turn came. */
const OLD_MS = 15_000;

function ago(ms: number): string {
  const seconds = Math.floor(ms / 1_000);
  if (seconds < 1) return "just now";
  const of = (count: number, one: string) => `${countLabel(count, { one, many: `${one}s` })} ago`;
  if (seconds < 60) return of(seconds, "second");
  if (seconds < 3_600) return of(Math.floor(seconds / 60), "minute");
  if (seconds < 86_400) return of(Math.floor(seconds / 3_600), "hour");
  return of(Math.floor(seconds / 86_400), "day");
}

/** How old the figures are: `Read 4 seconds ago.`, `Last read 8 minutes ago.` */
export function ageWords({ facts, failed, nowMs }: DeviceRead): string | null {
  if (facts === null) return failed ? "What this device uses could not be read." : null;
  const age = Math.max(0, nowMs - facts.atMs);
  return `${age > OLD_MS ? "Last read" : "Read"} ${ago(age)}.`;
}

// ── The place ────────────────────────────────────────────────────────────────────────────────

export interface ActivityRead {
  agents: Heard<readonly AgentSessionRowVm[]>;
  jobs: Heard<JobsVm>;
  /** `null` where keeper cannot ask: a phone does not say what it uses. */
  device: DeviceRead | null;
}

function reading({ agents, jobs }: ActivityRead, working: number, nowMs: number): PlaceReading {
  const failed = failedJobs(jobs.value, nowMs).filter(({ atMs }) => nowMs - atMs < FAILED_SAID_MS);
  if (failed.length > 0) {
    const text = `${countLabel(failed.length, { one: "job", many: "jobs" })} failed`;
    return { tone: "warn", text, icon: "warning" };
  }
  if (working > 0) {
    const text = `${countLabel(working, { one: "agent", many: "agents" })} working`;
    return { tone: "live", text, icon: "agent" };
  }
  const running = runningJobs(jobs.value).filter(({ current }) => current).length;
  if (running > 0) {
    const text = `${countLabel(running, { one: "job", many: "jobs" })} running`;
    return { tone: "live", text, icon: "job" };
  }
  if (agents.failed !== null || jobs.failed !== null) {
    return { tone: "warn", text: "Not checked", icon: "warning" };
  }
  if (agents.value === null || jobs.value === null) {
    return { tone: "quiet", text: "Checking", icon: "pulse" };
  }
  return { tone: "quiet", text: "Quiet", icon: "pulse" };
}

export function activityVm(read: ActivityRead, nowMs: number): PlaceVm {
  const { agents, jobs, device } = read;
  const working = (agents.value ?? [])
    .filter(({ attention }) => attention === "working")
    .sort((a, b) => b.lastActivityMs - a.lastActivityMs);
  const failed = failedJobs(jobs.value, nowMs);
  const to = (verb: string, id: string, title: string, icon: PlaceLink["icon"]): PlaceLink => {
    return { id, verb, title, icon, target: { to: "place", id } };
  };
  return {
    id: "activity",
    title: "Activity",
    icon: "pulse",
    cloth: "plum",
    folders: [],
    reading: reading(read, working.length, nowMs),
    face: {
      // What could not be read is said; the rest is listed all the same.
      lead: [agents.failed, jobs.failed].filter((why) => why !== null).join(" ") || null,
      acts: [],
      rows: [
        ...working.map(
          (session): PlaceRow => ({
            id: `agent:${session.database}:${session.sessionId}`,
            title: session.agentName,
            detail: `Working on ${sessionName(session)}`,
            icon: "agent",
            tone: "live",
            drive: { domain: session.database },
            atMs: session.lastActivityMs,
            target: leadTo({
              to: "session",
              database: session.database,
              sessionId: session.sessionId,
            }),
          }),
        ),
        ...runningJobs(jobs.value).map(jobRow),
        ...failed.map(jobRow),
        ...(device === null ? [] : deviceRows(device)),
      ],
      empty: "Nothing runs now.",
      links: [
        ...(working.length > 0 ? [to("Answers in", "messages", "Messages", "mail")] : []),
        ...(failed.length > 0 ? [to("Raises", "notifications", "Notifications", "bell")] : []),
      ],
      note: device === null ? null : ageWords(device),
    },
    ties: [],
  };
}

const NO_DEVICE: Live<null> = { get: () => null, subscribe: () => () => {} };

export function ActivityPlace() {
  const desktop = usePlatformStore((state) => state.disclosure === null);
  const agents = useAgentsRead();
  const jobs = useSignal(jobsSignal);
  const device = useSignal<DeviceRead | null>(desktop ? deviceSignal : NO_DEVICE);
  const vm = useMemo(
    () => activityVm({ agents, jobs, device }, Date.now()),
    [agents, jobs, device],
  );
  useEffect(() => publishPlace("activity", vm), [vm]);
  useEffect(() => () => publishPlace("activity", null), []);
  return null;
}
