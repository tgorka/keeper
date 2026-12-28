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
import type {
  PlaceAct,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import type { JobsVm, JobVm } from "@/lib/ipc/client";
import { cancelJob } from "@/lib/jobs-cancel";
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
  failedJobs,
  failuresToSay,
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

function stepText({ note }: JobVm): string | null {
  const text = note?.trim() ?? "";
  return text === "" ? null : text;
}

function runningWords({ job, current }: ListedJob): string {
  const step = stepText(job);
  if (!current) {
    return step === null
      ? "Was running when its domain was last in reach"
      : `${step} · was running when its domain was last in reach`;
  }
  if (job.cancel !== null) return job.cancel;
  const where = job.ranOn?.name == null ? "" : ` on ${job.ranOn.name}`;
  const attempt = job.attempts > 1 ? `attempt ${job.attempts} of ${job.maxAttempts}` : null;
  if (step !== null) {
    const extra = [job.ranOn?.name == null ? null : `on ${job.ranOn.name}`, attempt]
      .filter((part): part is string => part !== null)
      .join(", ");
    return extra === "" ? step : `${step} · ${extra}`;
  }
  return `Running${where}${attempt === null ? "" : `, ${attempt}`}`;
}

function waitingWords({ job, current }: ListedJob): string {
  const step = stepText(job);
  if (!current) {
    return step === null
      ? "Waited when its domain was last in reach"
      : `${step} · waited when its domain was last in reach`;
  }
  const wait = job.waiting ?? "Waiting";
  return step === null ? wait : `${step} · ${wait}`;
}

function endedWords({ job }: ListedJob): string {
  const ended = job.state === "dead" ? "Gave up" : "Failed";
  const why = failureWords(job);
  const words = why === null ? ended : `${ended}: ${why}`;
  return job.madeGood === true ? `${words.replace(/\.$/, "")}. A later run succeeded.` : words;
}

function cancelActs(job: JobVm): PlaceAct[] | undefined {
  if (!job.canCancel) return undefined;
  return [
    {
      id: "cancel",
      label: "Cancel",
      icon: "stop",
      run: () => cancelJob(job.id),
    },
  ];
}

const row = (
  { domain, job, atMs }: ListedJob,
  said: Pick<PlaceRow, "detail" | "tone">,
): PlaceRow => {
  const acts = cancelActs(job);
  return {
    id: `job:${job.id}`,
    title: jobName(job.kind),
    icon: "job" as const,
    drive: { domain },
    atMs,
    target: TO_SETTINGS,
    ...(acts === undefined ? {} : { acts }),
    ...said,
  };
};

/** A drive whose jobs are not known as they are now, and since when; `null`: they never were. */
interface Lost {
  domain: string;
  asOfMs: number | null;
}

/**
 * The drives out of reach, and those of `of` the answer does not have: keeper leaves out a drive whose jobs it
 * did not open or could not read, and that is not one without jobs.
 */
function lostOf(value: JobsVm | null, of: readonly string[]): Lost[] {
  if (value === null) return [];
  const unread = of.filter((one) => !value.domains.some(({ domain }) => domain === one));
  return [
    ...value.domains.filter(({ freshness }) => freshness === "offline"),
    ...unread.map((domain) => ({ domain, asOfMs: null })),
  ];
}

const lostWords = (lost: readonly Lost[], nowMs: number): string[] =>
  lost.map(({ domain, asOfMs }) =>
    asOfMs === null
      ? `What the jobs of ${domain} do is not known on this device now.`
      : `${domain} is out of reach: its jobs are as they were ${ago(nowMs - asOfMs)}.`,
  );

function reading(
  { value, failed }: Heard<JobsVm>,
  lost: readonly Lost[],
  nowMs: number,
): PlaceReading {
  const recent = failuresToSay(value, nowMs);
  if (recent.length > 0) {
    return { tone: "warn", text: `${jobs(recent.length)} failed`, icon: "warning" };
  }
  const now = (listed: ListedJob[]) => listed.filter(({ current }) => current).length;
  const running = now(runningJobs(value));
  if (running > 0) return { tone: "live", text: `${jobs(running)} running`, icon: "job" };
  const waiting = now(waitingJobs(value)) + askedHere(value).length;
  if (waiting > 0) return { tone: "quiet", text: `${jobs(waiting)} waiting`, icon: "job" };
  if (failed !== null) return { tone: "warn", text: "Not checked", icon: "warning" };
  if (value === null) return { tone: "quiet", text: "Checking", icon: "job", unknown: "yet" };
  if (lost.length === 0) return { tone: "quiet", text: "None running", icon: "job" };
  const said = (text: string): PlaceReading => {
    return { tone: "quiet", text, icon: "job", unknown: "now" };
  };
  if (value.domains.some(({ freshness }) => freshness !== "offline")) {
    return said("None running in reach");
  }
  // The one that was heard of the longest ago speaks for all of them.
  const heard = lost.flatMap(({ asOfMs }) => asOfMs ?? []);
  return said(
    heard.length < lost.length ? "Not known" : `Last heard ${ago(nowMs - Math.min(...heard))}`,
  );
}

export interface JobsState {
  jobs: Heard<JobsVm>;
  nowMs: number;
  at?: readonly NodeAt[];
  /** The drives it is said of, also one the answer does not have; those with a node when all are meant. */
  of?: readonly string[];
}

/** What Jobs is on the map now; `null` where this device holds no drive that could have one. */
export function jobsVm({ jobs: heard, nowMs, at = [], of }: JobsState): PlaceVm | null {
  const { value, failed } = heard;
  const lost = lostOf(value, of ?? at.map(({ domain }) => domain));
  if (of === undefined && value?.domains.length === 0 && at.length === 0) return null;
  const ended = failedJobs(value, nowMs);
  const waits = waitingJobs(value);
  const more = waits.length - WAITING_LISTED;
  return {
    ...JOBS_SIGN,
    folders: stonesOf(at, []),
    reading: reading(heard, lost, nowMs),
    face: {
      // Said beside the reading, on a drive's node too: what failed there may have been long over.
      lead: failed ?? (lostWords(lost, nowMs).join(" ") || null),
      acts: [{ id: "all", label: "Open Jobs", icon: "arrow", run: openSettings }],
      rows: [
        ...runningJobs(value).map((job) =>
          row(job, { detail: runningWords(job), tone: job.current ? "live" : "quiet" }),
        ),
        ...ended.map((job) =>
          row(job, { detail: endedWords(job), tone: job.job.madeGood === true ? "quiet" : "warn" }),
        ),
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
            : lost.length > 0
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
    },
    ties: [],
    within: (domains) => jobsVm({ jobs: jobsIn(heard, domains), nowMs, at, of: domains }),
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
  // Activity says of a failure what stands here, for as long.
  const here = useSeen(ID);
  const summed = useSeen("activity");
  const minute = useMinutes(here || summed);
  // An answer may be newer than the last minute that was told.
  const vm = useMemo(
    () => jobsVm({ jobs: heard, nowMs: Math.max(minute, Date.now()), at }),
    [heard, minute, at],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
