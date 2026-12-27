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

export interface AboutCompanionSnapshot {
  enabled: boolean;
  connected: boolean;
  localEnvironmentId: string | null;
  activeLive: boolean;
  linkedAccessOn: boolean;
  activeRows: readonly ThreadRowVm[] | undefined;
  otherLive: boolean;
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
  return {
    enabled,
    connected,
    localEnvironmentId: connected ? localEnvironmentId : null,
    activeLive,
    linkedAccessOn,
    activeRows: activeLive ? state.active?.rows : undefined,
    otherLive,
    otherRows: otherLive ? state.other?.page?.rows : undefined,
  };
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

/**
 * Validate, merge by `(environmentId, threadId)`, enrich matching saved triples from fresh current
 * listed rows (local or already-visible fresh linked rows with linked access enabled), and sort.
 *
 * Offline (`!connected`): drops live-only rows and never copies stale live labels onto saved rows.
 * Never infers local from a null environment and never initiates any remote read.
 */
export function prepareAboutRows(
  rawRows: readonly AboutRowVm[],
  initialPartial: boolean,
  snap: AboutCompanionSnapshot,
): PreparedAboutList {
  let partial = initialPartial;
  const groups = new Map<string, GroupedEntry>();

  for (const raw of rawRows) {
    if (!validId(raw.environmentId) || !validId(raw.projectId) || !validId(raw.threadId)) {
      partial = true;
      continue;
    }
    const savedNodeId =
      raw.savedNodeId !== null && validId(raw.savedNodeId) ? raw.savedNodeId : null;
    const live = snap.connected ? raw.live : null;
    if (live === null && savedNodeId === null) {
      // Offline live-only row (expected when disconnected) or row without any valid destination.
      if (snap.connected) partial = true;
      continue;
    }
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
        savedTitle: savedNodeId !== null ? raw.title : null,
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
        existing.savedTitle = raw.title;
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
  const freshListed = new Map<string, ThreadRowVm>();
  if (snap.connected) {
    if (snap.activeLive && snap.activeRows !== undefined) {
      for (const row of snap.activeRows) {
        if (row.machine.oldMs !== null || !validId(row.machine.environmentId)) continue;
        if (!row.machine.here && !snap.linkedAccessOn) continue;
        const key = aboutRowKey(row.machine.environmentId, row.id);
        if (!freshListed.has(key)) freshListed.set(key, row);
      }
    }
    if (snap.otherLive && snap.otherRows !== undefined) {
      for (const row of snap.otherRows) {
        if (
          !row.machine.here ||
          row.machine.oldMs !== null ||
          !validId(row.machine.environmentId)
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
      if (group.independentLive !== null && snap.connected) {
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
          machineLabel:
            snap.localEnvironmentId === null || group.environmentId === snap.localEnvironmentId
              ? "This device"
              : "Another machine",
          machineUntrusted: false,
        });
      }
      continue;
    }

    const listed = snap.connected ? (freshListed.get(key) ?? null) : null;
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

    if (snap.connected && group.live !== null) {
      const machineLabel =
        snap.localEnvironmentId === null || group.environmentId === snap.localEnvironmentId
          ? "This device"
          : "Another machine";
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
        machineLabel,
        machineUntrusted: false,
      });
      continue;
    }

    if (group.savedNodeId === null) {
      partial = true;
      continue;
    }

    const machineLabel =
      snap.localEnvironmentId === null
        ? null
        : group.environmentId === snap.localEnvironmentId
          ? "This device"
          : "Another machine";
    prepared.push({
      key,
      environmentId: group.environmentId,
      projectId: group.projectId,
      threadId: group.threadId,
      title: cleanTitle(group.savedTitle ?? ""),
      relation: group.relation,
      savedNodeId: group.savedNodeId,
      live: null,
      listedRow: null,
      isLinked: false,
      machineLabel,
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

  return { rows: prepared, partial };
}

/**
 * Immediate pre-open check for a verified live row: confirms companion access, linked-machine
 * opt-in, and exact fresh membership before invoking `openAboutRow`.
 */
export function canOpenVerifiedLiveRow(
  row: Pick<PreparedAboutRow, "environmentId" | "projectId" | "threadId" | "isLinked">,
  state: Pick<CompanionState, "on" | "status" | "active" | "other">,
  localEnvironmentId: string | null,
): boolean {
  const snap = readAboutCompanionSnapshot(state, localEnvironmentId);
  if (!snap.connected) return false;
  if (row.isLinked) {
    if (!snap.activeLive || !snap.linkedAccessOn || snap.activeRows === undefined) return false;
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
  if (snap.localEnvironmentId !== null && row.environmentId !== snap.localEnvironmentId) {
    return false;
  }
  // If the thread is present in any live listing, verify its project matches and it is fresh.
  for (const rows of [snap.activeRows, snap.otherRows]) {
    if (rows === undefined) continue;
    const hit = rows.find(
      (one) => one.machine.environmentId === row.environmentId && one.id === row.threadId,
    );
    if (hit !== undefined) {
      if (!hit.machine.here || hit.machine.oldMs !== null) return false;
      if (hit.project.id !== row.projectId) return false;
    }
  }
  return true;
}
