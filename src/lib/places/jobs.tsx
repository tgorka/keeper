/**
 * Jobs on the river map (graph-modules E05 S1): what the server and the devices do for the person's drives,
 * the ones that failed, run or wait, on the drives' nodes of the module `jobs`. Everything else about a
 * job is in its section of Settings, a press away.
 *
 * `graph.level` tells an agent the same of one drive (`keeper-jobs/src/live.rs`, D-78): failures of a day,
 * what runs, and what waits, the ones asked for here and not listed yet among them. A drive out of reach is
 * told as it was last heard of, with since when, and never as one where nothing runs.
 */
import { useEffect, useMemo, useState } from "react";
import type { PlaceReading, PlaceRow, PlaceVm } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import type { JobsVm } from "@/lib/ipc/client";
import { ago } from "./ago";
import { JOBS_SIGN } from "./later";
import { leadTo } from "./leads";
import { type NodeAt, stonesOf } from "./module-nodes";
import { publishPlace } from "./published";
import { type Heard, jobsSignal, useSignal } from "./signals";
import { useSeen } from "./views-here";
import { jobsIn } from "./within";
import {
  askedHere,
  FAILED_SAID_MS,
  failedJobs,
  failureWords,
  jobName,
  type ListedJob,
  runningJobs,
  waitingJobs,
} from "./work";

const ID = "jobs";
/** How many that wait are told one by one. */
const WAITING_LISTED = 20;
/** What an age says moves with the minute. */
const MINUTE_MS = 60_000;

const TO_SETTINGS = leadTo({ to: "section", section: "jobs" });
const openSettings = () => {
  if (TO_SETTINGS.to === "elsewhere") TO_SETTINGS.run();
  return null;
};

const jobs = (count: number) => countLabel(count, { one: "job", many: "jobs" });

function runningWords({ job, current }: ListedJob): string {
  if (!current) return "Was running when its domain was last in reach";
  if (job.cancel !== null) return job.cancel;
  const where = job.ranOn?.name == null ? "" : ` on ${job.ranOn.name}`;
  return `Running${where}${job.attempts > 1 ? `, attempt ${job.attempts} of ${job.maxAttempts}` : ""}`;
}

function waitingWords({ job, current }: ListedJob): string {
  if (!current) return "Waited when its domain was last in reach";
  return job.waiting ?? "Waiting";
}

function endedWords({ job }: ListedJob): string {
  const ended = job.state === "dead" ? "Gave up" : "Failed";
  const why = failureWords(job);
  return why === null ? ended : `${ended}: ${why}`;
}

const row = ({ domain, job, atMs }: ListedJob, said: Pick<PlaceRow, "detail" | "tone">) => ({
  id: `job:${job.id}`,
  title: jobName(job.kind),
  icon: "job" as const,
  drive: { domain },
  atMs,
  target: TO_SETTINGS,
  ...said,
});

/** The drives out of reach: what this device knows of their jobs is as old as it says. */
const lost = (value: JobsVm | null) =>
  (value?.domains ?? []).filter(({ freshness }) => freshness === "offline");

function noteOf(value: JobsVm | null, nowMs: number): string | null {
  const said = lost(value).map(({ domain, asOfMs }) =>
    asOfMs === null
      ? `${domain} is out of reach, and what its jobs do is not known.`
      : `${domain} is out of reach: its jobs are as they were ${ago(nowMs - asOfMs)}.`,
  );
  return said.join(" ") || null;
}

function reading({ value, failed }: Heard<JobsVm>, nowMs: number): PlaceReading {
  const recent = failedJobs(value, nowMs).filter(({ atMs }) => nowMs - atMs < FAILED_SAID_MS);
  if (recent.length > 0) {
    return { tone: "warn", text: `${jobs(recent.length)} failed`, icon: "warning" };
  }
  const now = (listed: ListedJob[]) => listed.filter(({ current }) => current).length;
  const running = now(runningJobs(value));
  if (running > 0) return { tone: "live", text: `${jobs(running)} running`, icon: "job" };
  const waiting = now(waitingJobs(value)) + askedHere(value).length;
  if (waiting > 0) return { tone: "quiet", text: `${jobs(waiting)} waiting`, icon: "job" };
  if (failed !== null) return { tone: "warn", text: "Not checked", icon: "warning" };
  if (value === null) return { tone: "quiet", text: "Checking", icon: "job" };
  const away = lost(value);
  if (away.length === 0) return { tone: "quiet", text: "None running", icon: "job" };
  if (away.length < value.domains.length) {
    return { tone: "quiet", text: "None running in reach", icon: "job" };
  }
  // The one that was heard of the longest ago speaks for all of them.
  const heard = away.map(({ asOfMs }) => asOfMs).filter((atMs) => atMs !== null);
  const text =
    heard.length < away.length ? "Not known" : `Last heard ${ago(nowMs - Math.min(...heard))}`;
  return { tone: "quiet", text, icon: "job" };
}

export interface JobsState {
  jobs: Heard<JobsVm>;
  nowMs: number;
  at?: readonly NodeAt[];
}

/** What Jobs is on the map now; `null` where this device holds no drive that could have one. */
export function jobsVm({ jobs: heard, nowMs, at = [] }: JobsState): PlaceVm | null {
  const { value, failed } = heard;
  if (value !== null && value.domains.length === 0 && at.length === 0) return null;
  const ended = failedJobs(value, nowMs);
  const waits = waitingJobs(value);
  const more = waits.length - WAITING_LISTED;
  return {
    ...JOBS_SIGN,
    folders: stonesOf(at, []),
    reading: reading(heard, nowMs),
    face: {
      lead: failed,
      acts: [{ id: "all", label: "Open Jobs", icon: "arrow", run: openSettings }],
      rows: [
        ...runningJobs(value).map((job) =>
          row(job, { detail: runningWords(job), tone: job.current ? "live" : "quiet" }),
        ),
        ...ended.map((job) => row(job, { detail: endedWords(job), tone: "warn" })),
        ...askedHere(value).map(
          ({ domain, asked }): PlaceRow => ({
            id: `asked:${asked.requestId}`,
            title: jobName(asked.kind ?? ""),
            detail: asked.sentence,
            icon: "job",
            tone: "quiet",
            drive: { domain },
            atMs: asked.queuedAtMs,
            target: TO_SETTINGS,
          }),
        ),
        ...waits
          .slice(0, WAITING_LISTED)
          .map((job) => row(job, { detail: waitingWords(job), tone: "quiet" })),
        ...(more > 0
          ? [
              {
                id: "waiting",
                title: `${more} more wait`,
                icon: "job" as const,
                target: TO_SETTINGS,
              },
            ]
          : []),
      ],
      empty:
        failed !== null
          ? "What runs is not known."
          : value === null
            ? "Reading your jobs."
            : lost(value).length > 0
              ? "No job is known to run or wait."
              : "No job runs or waits.",
      links:
        ended.length === 0
          ? []
          : [
              {
                id: "notifications",
                verb: "Raises",
                title: "Notifications",
                icon: "bell",
                target: { to: "place", id: "notifications" },
              },
            ],
      note: noteOf(value, nowMs),
    },
    ties: [],
    within(domains) {
      const its = jobsIn(heard, domains);
      return its.value?.domains.length === 0 ? null : jobsVm({ jobs: its, nowMs, at });
    },
  };
}

/** Now, and each minute after it while `seen`: an age on the stone grows with nothing new to say. */
function useMinutes(seen: boolean): number {
  const [minute, setMinute] = useState(() => Date.now());
  useEffect(() => {
    if (!seen) return;
    setMinute(Date.now());
    const timer = setInterval(() => setMinute(Date.now()), MINUTE_MS);
    return () => clearInterval(timer);
  }, [seen]);
  return minute;
}

export function JobsPlace({ at }: Pick<NodeSlotProps, "at">) {
  const heard = useSignal(jobsSignal);
  const minute = useMinutes(useSeen(ID));
  // An answer may be newer than the last minute that was told.
  const vm = useMemo(
    () => jobsVm({ jobs: heard, nowMs: Math.max(minute, Date.now()), at }),
    [heard, minute, at],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
