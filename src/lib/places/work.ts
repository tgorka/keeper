/**
 * The work keeper does for the person, worded (epic-journey-places, story 7): the jobs of their
 * domains and the agents' conversations, as Jobs and Activity list them and the notices tell them. Pure.
 */
import type { AgentSessionRowVm, JobCommandVm, JobsVm, JobVm } from "@/lib/ipc/client";

const DAY_MS = 24 * 60 * 60_000;
/** The server keeps every job, so a failure of long ago is history, not something to look at. */
const FAILED_LISTED_MS = 7 * DAY_MS;
/** The flag of Jobs and the notices speak of what failed in the last day; its stone lists the rest of the week. */
const FAILED_SAID_MS = DAY_MS;

/** What the server's kinds do, as a person would say it. */
const JOB_NAME: Readonly<Record<string, string>> = {
  "files.extract": "Reading files",
  "okf.describe": "Describing documents",
  "connection.sync": "Following a source",
};

/** A kind this keeper has no name for is said in its own words: `files.import` → `Files import`. */
export function jobName(kind: string): string {
  const words = kind.replace(/[._-]+/g, " ").trim();
  return JOB_NAME[kind] ?? (words === "" ? "Job" : words[0].toUpperCase() + words.slice(1));
}

export interface ListedJob {
  domain: string;
  job: JobVm;
  /** When it ended, or last moved. */
  atMs: number;
  /** The domain is in reach: else this is what the device last heard of the job. */
  current: boolean;
}

const newestFirst = (a: ListedJob, b: ListedJob) => b.atMs - a.atMs;

function jobsIn(jobs: JobsVm | null, wanted: (job: JobVm) => boolean): ListedJob[] {
  return (jobs?.domains ?? [])
    .flatMap(({ domain, freshness, jobs: all }) =>
      all.filter(wanted).map((job) => {
        const atMs = job.endedAtMs ?? job.updatedAtMs;
        return { domain, job, atMs, current: freshness === "current" };
      }),
    )
    .sort(newestFirst);
}

export const runningJobs = (jobs: JobsVm | null): ListedJob[] =>
  jobsIn(jobs, ({ state }) => state === "claimed");

/** The jobs nobody took yet, the newest first. */
export const waitingJobs = (jobs: JobsVm | null): ListedJob[] =>
  jobsIn(jobs, ({ state }) => state === "queued");

/** A job asked for on this device that its domain does not list yet. */
export interface AskedJob {
  domain: string;
  asked: JobCommandVm;
}

/** Only a submit names a kind, and one that was refused waits for nothing. */
export const askedHere = (jobs: JobsVm | null): AskedJob[] =>
  (jobs?.domains ?? []).flatMap(({ domain, jobs: listed, pending }) =>
    pending
      .filter(({ kind, state }) => kind !== null && state !== "refused")
      .filter(({ jobId }) => !listed.some(({ id }) => id === jobId))
      .map((asked) => ({ domain, asked })),
  );

/** The jobs that failed or were given up in the last week, the newest first. */
export function failedJobs(jobs: JobsVm | null, nowMs: number): ListedJob[] {
  return jobsIn(jobs, ({ state }) => state === "failed" || state === "dead").filter(
    ({ atMs }) => nowMs - atMs < FAILED_LISTED_MS,
  );
}

/** Those that still ask for a look: a day at most, and none that the same job has made good since. */
export const failuresToSay = (jobs: JobsVm | null, nowMs: number): ListedJob[] =>
  failedJobs(jobs, nowMs).filter(
    ({ job, atMs }) => job.madeGood !== true && nowMs - atMs < FAILED_SAID_MS,
  );

/** When the first of those is told no longer though nobody says a word; `null` where none is told. */
export function quietAtMs(jobs: JobsVm | null, nowMs: number): number | null {
  const ends = failuresToSay(jobs, nowMs).map(({ atMs }) => atMs + FAILED_SAID_MS);
  return ends.length === 0 ? null : Math.min(...ends);
}

/** Why it failed: the worker's sentence, else its code. */
export const failureWords = ({ failure }: JobVm): string | null =>
  failure === null ? null : (failure.sentence ?? failure.code);

/** What a conversation is about; one without a title goes by its handle, as in the Agents list. */
export const sessionName = ({ title, handle }: AgentSessionRowVm): string => title.trim() || handle;
