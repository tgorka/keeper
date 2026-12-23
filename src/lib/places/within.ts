/**
 * What was read, of some drives alone (graph-modules E05-REQ-07): on the stone of a drive's node no other
 * drive is named or counted. What a place says there is made of this as it is made of the whole, so one
 * rule words both. Pure.
 */
import type { PlaceFace } from "@/components/graph-journey/places/contract";
import type { JobsVm } from "@/lib/ipc/client";
import type { Heard } from "./signals";
import type { SyncRead } from "./sync-state";

type Domains = readonly string[];

/** The rows of `domains`, by where each says it is. */
const only = <T>(rows: readonly T[], of: (row: T) => string, domains: Domains): T[] =>
  rows.filter((row) => domains.includes(of(row)));

/** An answer that is a list, of `domains` alone; one that did not come stays what it is. */
export const heardIn = <T>(
  heard: Heard<readonly T[]>,
  of: (row: T) => string,
  domains: Domains,
): Heard<T[]> => ({
  ...heard,
  value: heard.value === null ? null : only(heard.value, of, domains),
});

export const syncIn = (read: SyncRead, domains: Domains): SyncRead =>
  read.vm === null
    ? read
    : {
        ...read,
        vm: { ...read.vm, domains: only(read.vm.domains, ({ domain }) => domain, domains) },
      };

export const jobsIn = (jobs: Heard<JobsVm>, domains: Domains): Heard<JobsVm> =>
  jobs.value === null
    ? jobs
    : { ...jobs, value: { domains: only(jobs.value.domains, ({ domain }) => domain, domains) } };

/** Opened settings, without those of another drive: one of the device itself stands everywhere. */
export const settingsIn = (face: PlaceFace, domains: Domains): PlaceFace => ({
  ...face,
  settings: face.settings?.filter(({ drive }) => drive == null || domains.includes(drive.domain)),
  links: face.links.filter(({ drive }) => drive == null || domains.includes(drive.domain)),
});
