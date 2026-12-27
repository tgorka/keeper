/**
 * Typed client and pure enrichment/sorting logic for `companion.about_node` (story 3.4, A3-REQ-06).
 */
import { titleOf } from "@/lib/companion-rows";
import { type CoreClient, coreClient } from "@/lib/core";
import type { AboutLiveVm } from "@/lib/ipc/gen/AboutLiveVm";
import type { AboutNodeInput } from "@/lib/ipc/gen/AboutNodeInput";
import type { AboutNodeVm } from "@/lib/ipc/gen/AboutNodeVm";
import type { AboutRelation } from "@/lib/ipc/gen/AboutRelation";
import type { AboutRowVm } from "@/lib/ipc/gen/AboutRowVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { plain } from "@/lib/people/people";
import { environmentOfProject } from "@/lib/places/conversation-ref";
import type { CompanionState } from "@/lib/stores/companion";

export type { AboutLiveVm, AboutNodeInput, AboutNodeVm, AboutRelation, AboutRowVm };

/** Query saved and checked local conversations for one graph node (main desktop window only). */
export async function fetchAboutNode(
  input: AboutNodeInput,
  client: Pick<CoreClient, "call"> = coreClient(),
): Promise<AboutNodeVm> {
  return await client.call("companion.about_node", input);
}

/** Stable printable identity key for one conversation row within a node's list (merged by env + thread). */
export const aboutRowKey = (environmentId: string, threadId: string): string =>
  `${encodeURIComponent(environmentId)}/${encodeURIComponent(threadId)}`;

const CONTROL_CHAR =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: rejects ASCII/C1 controls in IDs.
  /[\u0000-\u001f\u007f-\u009f]/;

function validId(value: string): boolean {
  const trimmed = value.trim();
  return (
    trimmed.length > 0 &&
    trimmed === value &&
    trimmed !== "." &&
    trimmed !== ".." &&
    !CONTROL_CHAR.test(trimmed)
  );
}

function compareUnits(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function statusTier(live: AboutLiveVm | null): number {
  if (live === null) return 3;
  if (live.state === "needs_you") return 0;
  if (live.state === "working") return 1;
  return 2;
}

function readFiniteRevision(value: number | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function maxFiniteRevision(...values: readonly (number | null | undefined)[]): number | null {
  let best: number | null = null;
  for (const value of values) {
    if (typeof value === "number" && Number.isFinite(value)) {
      best = best === null ? value : Math.max(best, value);
    }
  }
  return best;
}

export interface AboutCompanionSnapshot {
  enabled: boolean;
  connected: boolean;
  localEnvironmentId: string | null;
  activeLive: boolean;
  linkedAccessOn: boolean;
  activeRevision: number | null;
  activeDrivesRevision: number | null;
  activeRows: readonly ThreadRowVm[] | undefined;
  otherLive: boolean;
  otherRevision: number | null;
  otherDrivesRevision: number | null;
  otherRows: readonly ThreadRowVm[] | undefined;
}

/** Read a point-in-time snapshot of companion state for enriching or revalidating about-node rows. */
export function readAboutCompanionSnapshot(
  state: Pick<CompanionState, "on" | "status" | "active" | "other">,
  localEnvironmentId: string | null,
): AboutCompanionSnapshot {
  const enabled =
    state.on !== false && state.status?.enabled !== false && state.status?.reason !== "off";
  const connected = enabled && state.on === true && state.status?.connected === true;
  const activeLive = connected && state.active?.live === true;
  const linkedAccessOn = activeLive && state.active?.others.access === "on";
  const otherLive = connected && state.other?.page?.live === true;
  const resolvedLocalEnv =
    connected && localEnvironmentId !== null && validId(localEnvironmentId)
      ? localEnvironmentId
      : null;
  return {
    enabled,
    connected,
    localEnvironmentId: resolvedLocalEnv,
    activeLive,
    linkedAccessOn,
    activeRevision: readFiniteRevision(state.active?.revision),
    activeDrivesRevision: readFiniteRevision(state.active?.drivesRevision),
    activeRows: activeLive ? state.active?.rows : undefined,
    otherLive,
    otherRevision: readFiniteRevision(state.other?.page?.revision),
    otherDrivesRevision: readFiniteRevision(state.other?.page?.drivesRevision),
    otherRows: otherLive ? state.other?.page?.rows : undefined,
  };
}

function rowMembershipEntries(rows: readonly ThreadRowVm[] | undefined) {
  if (rows === undefined || rows.length === 0) return null;
  return rows.map((one) => [
    one.machine.environmentId,
    one.machine.here,
    one.machine.oldMs !== null,
    one.machine.label,
    one.project.id,
    one.project.key,
    one.id,
    one.title,
    one.state,
    one.needs,
    one.updatedAtMs,
  ]);
}

/**
 * Reactive authority & live-membership signature covering every companion flag and fresh listing
 * entry that can change without bumping `active.revision` or `other.page.revision`.
 */
export function aboutAuthoritySignature(
  state: Pick<CompanionState, "on" | "status" | "active" | "other">,
  localEnvironmentId: string | null,
): string {
  const snap = readAboutCompanionSnapshot(state, localEnvironmentId);
  return JSON.stringify([
    state.on,
    state.status?.enabled ?? null,
    state.status?.connected ?? null,
    state.status?.reason ?? null,
    snap.localEnvironmentId,
    state.active?.live ?? null,
    state.active?.others.access ?? null,
    state.other?.shelf ?? null,
    state.other?.page?.live ?? null,
    rowMembershipEntries(snap.activeRows),
    rowMembershipEntries(snap.otherRows),
  ]);
}

/**
 * Reconcile a returned `AboutNodeVm`'s shelf and drives revisions against currently observed
 * companion/drive revisions so an older in-flight reply is never accepted after newer state lands.
 */
export function isAboutVmReconciled(
  vm: Pick<AboutNodeVm, "revision" | "drivesRevision">,
  snap: Pick<
    AboutCompanionSnapshot,
    | "connected"
    | "activeLive"
    | "otherLive"
    | "activeRevision"
    | "otherRevision"
    | "activeDrivesRevision"
    | "otherDrivesRevision"
  >,
  propDrivesRevision?: number,
): boolean {
  if (!Number.isFinite(vm.revision) || !Number.isFinite(vm.drivesRevision)) return false;
  const observedDrives = maxFiniteRevision(
    propDrivesRevision,
    snap.activeDrivesRevision,
    snap.otherDrivesRevision,
  );
  if (observedDrives !== null && vm.drivesRevision < observedDrives) {
    return false;
  }
  if (snap.connected && snap.activeLive) {
    const observedShelf = maxFiniteRevision(
      snap.activeRevision,
      snap.otherLive ? snap.otherRevision : null,
    );
    if (observedShelf !== null && vm.revision < observedShelf) {
      return false;
    }
  }
  return true;
}

export interface PreparedAboutRow {
  readonly key: string;
  readonly environmentId: string;
  readonly projectId: string;
  readonly threadId: string;
  readonly title: string;
  readonly relation: AboutRelation;
  readonly savedNodeId: string | null;
  readonly live: AboutLiveVm | null;
  readonly listedRow: ThreadRowVm | null;
  readonly isLinked: boolean;
  readonly machineLabel: string | null;
  readonly machineUntrusted: boolean;
}

export interface PreparedAboutList {
  readonly rows: readonly PreparedAboutRow[];
  readonly partial: boolean;
  /** True when live/mixed rows arrived while the UI lacked live companion authority. */
  readonly droppedMixed: boolean;
}

interface GroupedEntry {
  environmentId: string;
  projectId: string;
  threadId: string;
  relation: AboutRelation;
  savedNodeId: string | null;
  live: AboutLiveVm | null;
  liveTitle: string | null;
  savedTitle: string | null;
  conflict: boolean;
  independentLive: {
    projectId: string;
    title: string;
    relation: AboutRelation;
    live: AboutLiveVm;
  } | null;
}

const cleanTitle = (raw: string): string => plain(raw).trim() || "Untitled conversation";

function provenMachineLabel(
  environmentId: string,
  localEnvironmentId: string | null,
): string | null {
  if (localEnvironmentId === null) return null;
  return environmentId === localEnvironmentId ? "This device" : "Another machine";
}

/**
 * Validate, merge by `(environmentId, threadId)`, enrich matching saved triples from fresh current
 * listed rows (local or already-visible fresh linked rows with linked access enabled and
 * affirmative local environment proof), and sort.
 *
 * Offline / unknown status / stale shelf (`!connected || !activeLive`): drops live and mixed rows
 * (`raw.live !== null`) completely so a daemon's live-preferred title is never copied into a saved
 * label; callers obtain an independently authorized saved-only read. Never infers `"This device"`
 * from a null local environment and never initiates any remote read.
 */
export function prepareAboutRows(
  rawRows: readonly AboutRowVm[],
  initialPartial: boolean,
  snap: AboutCompanionSnapshot,
): PreparedAboutList {
  let partial = initialPartial;
  let droppedMixed = false;
  const liveAuthorized = snap.connected && snap.activeLive;
  const groups = new Map<string, GroupedEntry>();

  for (const raw of rawRows) {
    if (!validId(raw.environmentId) || !validId(raw.projectId) || !validId(raw.threadId)) {
      partial = true;
      continue;
    }
    const savedNodeId =
      raw.savedNodeId !== null && validId(raw.savedNodeId) ? raw.savedNodeId : null;
    if (!liveAuthorized && raw.live !== null) {
      // Never copy a daemon's live-preferred title into an offline/stale saved label.
      droppedMixed = true;
      partial = true;
      continue;
    }
    const live = liveAuthorized ? raw.live : null;
    if (live === null && savedNodeId === null) {
      partial = true;
      continue;
    }
    const savedOnlyTitle = live === null && savedNodeId !== null ? raw.title : null;
    const key = aboutRowKey(raw.environmentId, raw.threadId);
    const existing = groups.get(key);
    if (existing === undefined) {
      groups.set(key, {
        environmentId: raw.environmentId,
        projectId: raw.projectId,
        threadId: raw.threadId,
        relation: raw.relation,
        savedNodeId,
        live,
        liveTitle: live !== null ? raw.title : null,
        savedTitle: savedOnlyTitle,
        conflict: false,
        independentLive:
          live !== null && savedNodeId === null
            ? { projectId: raw.projectId, title: raw.title, relation: raw.relation, live }
            : null,
      });
      continue;
    }
    if (existing.projectId !== raw.projectId) {
      existing.conflict = true;
      partial = true;
      if (live !== null && savedNodeId === null) {
        existing.independentLive =
          existing.independentLive === null
            ? { projectId: raw.projectId, title: raw.title, relation: raw.relation, live }
            : null;
      }
      continue;
    }
    if (raw.relation === "about") existing.relation = "about";
    if (savedNodeId !== null) {
      if (existing.savedNodeId === null) {
        existing.savedNodeId = savedNodeId;
        if (savedOnlyTitle !== null) existing.savedTitle = savedOnlyTitle;
      } else if (existing.savedNodeId !== savedNodeId) {
        existing.savedNodeId = null;
        partial = true;
      }
    }
    if (live !== null) {
      if (existing.live === null || live.updatedAtMs > existing.live.updatedAtMs) {
        existing.live = live;
        existing.liveTitle = raw.title;
      }
      if (savedNodeId === null && existing.independentLive === null) {
        existing.independentLive = {
          projectId: raw.projectId,
          title: raw.title,
          relation: raw.relation,
          live,
        };
      }
    }
  }

  // Index fresh listed rows from already-visible companion shelves (zero remote reads).
  // Requires affirmative local environment proof and live shelf authority.
  const freshListed = new Map<string, ThreadRowVm>();
  if (liveAuthorized && snap.localEnvironmentId !== null) {
    if (snap.activeRows !== undefined) {
      for (const row of snap.activeRows) {
        if (row.machine.oldMs !== null || !validId(row.machine.environmentId)) continue;
        if (row.machine.here) {
          if (row.machine.environmentId !== snap.localEnvironmentId) continue;
        } else {
          if (!snap.linkedAccessOn || row.machine.environmentId === snap.localEnvironmentId) {
            continue;
          }
        }
        const key = aboutRowKey(row.machine.environmentId, row.id);
        if (!freshListed.has(key)) freshListed.set(key, row);
      }
    }
    if (snap.otherLive && snap.otherRows !== undefined) {
      for (const row of snap.otherRows) {
        if (
          !row.machine.here ||
          row.machine.oldMs !== null ||
          !validId(row.machine.environmentId) ||
          row.machine.environmentId !== snap.localEnvironmentId
        ) {
          continue;
        }
        const key = aboutRowKey(row.machine.environmentId, row.id);
        if (!freshListed.has(key)) freshListed.set(key, row);
      }
    }
  }

  const prepared: PreparedAboutRow[] = [];
  for (const [key, group] of groups) {
    if (group.conflict) {
      if (group.independentLive !== null && liveAuthorized) {
        const ind = group.independentLive;
        prepared.push({
          key,
          environmentId: group.environmentId,
          projectId: ind.projectId,
          threadId: group.threadId,
          title: cleanTitle(ind.title),
          relation: ind.relation,
          savedNodeId: null,
          live: ind.live,
          listedRow: null,
          isLinked: false,
          machineLabel: provenMachineLabel(group.environmentId, snap.localEnvironmentId),
          machineUntrusted: false,
        });
      }
      continue;
    }

    const listed = liveAuthorized ? (freshListed.get(key) ?? null) : null;
    const listedProjectEnv = listed === null ? null : environmentOfProject(listed.project);
    const listedMatchesProject =
      listed !== null &&
      listed.project.id === group.projectId &&
      (listedProjectEnv === null || listedProjectEnv === group.environmentId);

    if (listed !== null && !listedMatchesProject) {
      // Listed row for this (env, thread) has a different projectId: never attach it to saved copy.
      partial = true;
    }

    if (listed !== null && listedMatchesProject) {
      const live: AboutLiveVm = {
        state: listed.state,
        needs: listed.needs,
        updatedAtMs: listed.updatedAtMs,
      };
      const rawLabel = listed.machine.label.trim();
      const isLinked = !listed.machine.here;
      prepared.push({
        key,
        environmentId: group.environmentId,
        projectId: group.projectId,
        threadId: group.threadId,
        title: cleanTitle(titleOf(listed)),
        relation: group.relation,
        savedNodeId: group.savedNodeId,
        live,
        listedRow: listed,
        isLinked,
        machineLabel: isLinked
          ? rawLabel === ""
            ? "Another machine"
            : plain(rawLabel)
          : "This device",
        machineUntrusted: isLinked && rawLabel !== "",
      });
      continue;
    }

    if (liveAuthorized && group.live !== null) {
      prepared.push({
        key,
        environmentId: group.environmentId,
        projectId: group.projectId,
        threadId: group.threadId,
        title: cleanTitle(group.liveTitle ?? group.savedTitle ?? ""),
        relation: group.relation,
        savedNodeId: group.savedNodeId,
        live: group.live,
        listedRow: null,
        isLinked: false,
        machineLabel: provenMachineLabel(group.environmentId, snap.localEnvironmentId),
        machineUntrusted: false,
      });
      continue;
    }

    if (group.savedNodeId === null || group.savedTitle === null) {
      partial = true;
      continue;
    }

    prepared.push({
      key,
      environmentId: group.environmentId,
      projectId: group.projectId,
      threadId: group.threadId,
      title: cleanTitle(group.savedTitle),
      relation: group.relation,
      savedNodeId: group.savedNodeId,
      live: null,
      listedRow: null,
      isLinked: false,
      machineLabel: provenMachineLabel(group.environmentId, snap.localEnvironmentId),
      machineUntrusted: false,
    });
  }

  prepared.sort((a, b) => {
    const rel = (a.relation === "about" ? 0 : 1) - (b.relation === "about" ? 0 : 1);
    if (rel !== 0) return rel;
    const tier = statusTier(a.live) - statusTier(b.live);
    if (tier !== 0) return tier;
    if (a.live !== null && b.live !== null && a.live.updatedAtMs !== b.live.updatedAtMs) {
      return b.live.updatedAtMs - a.live.updatedAtMs;
    }
    return (
      compareUnits(a.environmentId, b.environmentId) ||
      compareUnits(a.projectId, b.projectId) ||
      compareUnits(a.threadId, b.threadId) ||
      compareUnits(a.savedNodeId ?? "", b.savedNodeId ?? "")
    );
  });

  return { rows: prepared, partial, droppedMixed };
}

/**
 * Immediate pre-open check for a verified live row: confirms live companion access, affirmative
 * local environment proof, linked-machine opt-in, and exact fresh membership in the current live
 * listing before invoking `openAboutRow`.
 */
export function canOpenVerifiedLiveRow(
  row: Pick<PreparedAboutRow, "environmentId" | "projectId" | "threadId" | "isLinked">,
  state: Pick<CompanionState, "on" | "status" | "active" | "other">,
  localEnvironmentId: string | null,
): boolean {
  const snap = readAboutCompanionSnapshot(state, localEnvironmentId);
  if (!snap.connected || !snap.activeLive || snap.localEnvironmentId === null) return false;
  if (row.isLinked) {
    if (!snap.linkedAccessOn || snap.activeRows === undefined) return false;
    if (row.environmentId === snap.localEnvironmentId) return false;
    return snap.activeRows.some(
      (one) =>
        !one.machine.here &&
        one.machine.oldMs === null &&
        one.machine.environmentId === row.environmentId &&
        one.project.id === row.projectId &&
        one.id === row.threadId &&
        (environmentOfProject(one.project) === null ||
          environmentOfProject(one.project) === row.environmentId),
    );
  }
  if (row.environmentId !== snap.localEnvironmentId) {
    return false;
  }
  let matchedFresh = false;
  for (const rows of [snap.activeRows, snap.otherRows]) {
    if (rows === undefined) continue;
    for (const one of rows) {
      if (one.machine.environmentId !== row.environmentId || one.id !== row.threadId) continue;
      if (
        !one.machine.here ||
        one.machine.oldMs !== null ||
        one.project.id !== row.projectId ||
        (environmentOfProject(one.project) !== null &&
          environmentOfProject(one.project) !== row.environmentId)
      ) {
        return false;
      }
      matchedFresh = true;
    }
  }
  return matchedFresh;
}
