/**
 * Local neighbour reads, shared single-thread local observation across stone and full-screen
 * `CompanionView`, and in-memory pull-request confirmation handoff for a conversation stone
 * (D-122, story 3.3, story 3.4).
 *
 * Lives behind the Companion feed and lazy `CompanionView` so nothing here enters the river's
 * initial chunk. Nothing is read for hidden views, draft routes, linked machines, stale listings,
 * or unready views; nothing is persisted, PR confirmation stays stone-only, and every pull request
 * is validated into its exact canonical `https://github.com/OWNER/REPO/pull/N` address before
 * confirmation.
 */
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { isWindowInFront, onWindowInFront } from "@/hooks/use-in-front";
import { type CoreClient, type CoreWatch, coreClient, isCoreError } from "@/lib/core";
import type { CompanionNeighboursVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { CompanionInsideVm, CompanionTarget } from "@/lib/ipc/companion-inside";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { sessionLinksStore } from "@/lib/people/sessions";
import { accountsStore } from "@/lib/stores/accounts";
import {
  type CompanionState,
  companionLocalEnvironment,
  companionStore,
  useCompanion,
} from "@/lib/stores/companion";
import { useCompanionInside } from "@/lib/stores/companion-inside";
import { COMPANION_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

export type { CompanionNeighboursVm };
export type NeighbourNodeVm = CompanionNeighboursVm["nodes"][number];
export type NeighbourPullVm = CompanionNeighboursVm["pulls"][number];

/** Coalesce rapid `updatedAtMs` / run-completion / graph churn into one trailing refresh while seen. */
export const NEIGHBOURS_COALESCE_MS = 250;
/** First trailing retry delay after a `neighbours_busy` refusal (clears the 5 s global cooldown). */
export const NEIGHBOURS_BUSY_RETRY_MS = 5_000;
/** Second trailing retry delay if still busy (clears the 30 s per-identity cooldown; ~30.5 s total). */
export const NEIGHBOURS_IDENTITY_RETRY_MS = 25_500;
/** Trailing retry delay retained across sustained `neighbours_busy` contention until answered or left. */
export const NEIGHBOURS_SUSTAINED_RETRY_MS = 30_500;
/** Delay before re-enumerating `app.domains` after a `graph.watch` stream ends or fails to start. */
export const NEIGHBOURS_WATCH_REENUM_MS = 2_000;
const NEIGHBOURS_WATCH_REENUM_MAX_MS = 30_000;
/** Minimum absence before a window focus triggers a fresh neighbour read when not partial. */
export const NEIGHBOURS_RETURN_MS = 10_000;
/** Maximum lifetime of an ownerless stone <-> full-screen handoff before automatic cleanup. */
export const NEIGHBOURS_HANDOFF_TTL_MS = 5_000;
/** Browser event fired when local drive folder bindings change (`filesSetFolder`). */
export const DRIVES_CHANGED_EVENT = "keeper:drives-changed";

/** Which neighbour surface triggered pull-request confirmation, for exact focus restoration. */
export type PullConfirmSurface = "list" | "bank";

/** One validated pull request held in memory for the currently visible local conversation. */
export interface PendingPull {
  readonly linkId: string;
  readonly environmentId: string;
  readonly threadId: string;
  readonly repository: string;
  readonly number: number;
  readonly url: string;
}

const INELIGIBLE_REASON_LIST: readonly CompanionReason[] = [
  "off",
  "not_connected",
  "revoked",
  "unavailable",
  "no_cli",
  "not_running",
  "not_yours",
  "wrong_version",
];
const INELIGIBLE_REASONS: ReadonlySet<string> = new Set(INELIGIBLE_REASON_LIST);

/**
 * Find the unambiguous conversation row matching `(threadId, environmentId)` across `active` and
 * `other`. When `environmentId` is `null`, accepts only a proven local row (`machine.here === true`),
 * never a remote row of the same id. Returns `null` when multiple distinct rows match or on draft
 * routes (`threadId === null`).
 */
export function matchConversationRow(
  threadId: string | null,
  environmentId: string | null,
  activeRows: readonly ThreadRowVm[] | undefined,
  otherRows: readonly ThreadRowVm[] | undefined,
): ThreadRowVm | null {
  if (threadId === null || threadId === "") return null;
  if (environmentId !== null && environmentId === "") return null;
  const matches = new Map<string, ThreadRowVm>();
  for (const rows of [activeRows, otherRows]) {
    if (rows === undefined) continue;
    for (const one of rows) {
      if (one.id !== threadId) continue;
      const ok =
        environmentId !== null
          ? one.machine.environmentId === environmentId
          : one.machine.here === true;
      if (!ok) continue;
      const key = `${one.machine.environmentId}\0${one.id}`;
      if (!matches.has(key)) matches.set(key, one);
    }
  }
  return matches.size === 1 ? (matches.values().next().value ?? null) : null;
}

/** Inputs shared by enrichment, pull-request confirmation, and browser dispatch eligibility checks. */
export interface NeighboursEligibilityInput {
  seen: boolean;
  vm: Pick<CompanionInsideVm, "place" | "state"> & { threadId?: string | null };
  opening: CompanionTarget | null;
  on: boolean | null;
  status: (Pick<CompanionStatusVm, "connected" | "reason"> & { enabled?: boolean }) | null;
  /** When supplied (including `null`), additionally requires an unambiguous fresh local row. */
  row?: Pick<ThreadRowVm, "machine"> | null;
  /** When supplied, requires the active listing to be current/live (never stale). */
  listingLive?: boolean;
}

/**
 * Shared strict eligibility check for local neighbour enrichment, full-screen observation,
 * pull-request confirmation, and browser dispatch. Keeps the ordinary stone surface available for
 * failure and recovery while gating enrichment and PR confirmation on a ready, connected, stable
 * view with a fresh local row.
 */
export function isNeighboursEligible({
  seen,
  vm,
  opening,
  on,
  status,
  row,
  listingLive,
}: NeighboursEligibilityInput): boolean {
  if (!seen) return false;
  if (vm.place !== "inside" || vm.state !== "ready") return false;
  if (vm.threadId === null || vm.threadId === "") return false;
  if (opening !== null) return false;
  if (on !== true) return false;
  if (status?.connected !== true) return false;
  if (status.enabled === false) return false;
  if (status.reason !== null && INELIGIBLE_REASONS.has(status.reason)) return false;
  if (listingLive === false) return false;
  if (row !== undefined) {
    if (
      row === null ||
      row.machine.here !== true ||
      row.machine.oldMs !== null ||
      row.machine.environmentId.trim() === ""
    ) {
      return false;
    }
  }
  return true;
}

/** Exact GitHub owner slug: 1..=39 ASCII alnum/hyphen, no leading/trailing `-`, no dots/underscores. */
const SLUG_OWNER = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$/;
const SLUG_REPO = /^[A-Za-z0-9._-]{1,100}$/;
const ONLY_DOTS = /^\.+$/;

/** Stable link id for a GitHub pull request, independent of bank order. */
export const pullLinkId = (repository: string, number: number): string =>
  `pr:${repository.toLowerCase()}#${number}`;

/**
 * Reconstruct and verify the exact canonical GitHub pull request address, or `null` when invalid.
 * Accepts only an ASCII `owner/repo` slug matching Rust's validator and a positive safe integer,
 * rejecting dot segments, credentials, ports, extra path segments, escapes, queries, fragments,
 * controls and other hosts.
 */
export function canonicalGitHubPullUrl(repository: string, number: number): string | null {
  if (typeof number !== "number" || !Number.isSafeInteger(number) || number < 1) return null;
  if (typeof repository !== "string" || repository.length === 0 || repository.length > 140) {
    return null;
  }
  const parts = repository.split("/");
  if (parts.length !== 2) return null;
  const [owner, repo] = parts;
  if (
    owner === undefined ||
    repo === undefined ||
    !SLUG_OWNER.test(owner) ||
    !SLUG_REPO.test(repo) ||
    ONLY_DOTS.test(repo)
  ) {
    return null;
  }
  const candidate = `https://github.com/${owner}/${repo}/pull/${number}`;
  try {
    const parsed = new URL(candidate);
    if (
      parsed.href !== candidate ||
      parsed.protocol !== "https:" ||
      parsed.hostname !== "github.com" ||
      parsed.port !== "" ||
      parsed.username !== "" ||
      parsed.password !== "" ||
      parsed.pathname !== `/${owner}/${repo}/pull/${number}` ||
      parsed.search !== "" ||
      parsed.hash !== ""
    ) {
      return null;
    }
    return candidate;
  } catch {
    return null;
  }
}

// ── Mounted lazy face PR confirmation registry & current in-memory pull map ──────────────────

let pullConfirmHandler: ((linkId: string, surface?: PullConfirmSurface) => void) | null = null;
const pendingPulls = new Map<string, PendingPull>();
let pendingPullsVersion = 0;
const pullListeners = new Set<() => void>();

function notifyPullsChanged(): void {
  pendingPullsVersion += 1;
  for (const listener of pullListeners) listener();
}

const subscribePendingPulls = (listener: () => void): (() => void) => {
  pullListeners.add(listener);
  return () => pullListeners.delete(listener);
};
const getPendingPullsVersion = (): number => pendingPullsVersion;

/** Rises whenever the current in-memory pull map is replaced or cleared. */
export function usePendingPullsVersion(): number {
  return useSyncExternalStore(subscribePendingPulls, getPendingPullsVersion);
}

/**
 * Register the mounted lazy stone face's PR confirmation callback. Returns an unregister callback
 * for cleanup so an absent face never acts on a stale closure.
 */
export function registerPullConfirm(
  handler: (linkId: string, surface?: PullConfirmSurface) => void,
): () => void {
  pullConfirmHandler = handler;
  return () => {
    if (pullConfirmHandler === handler) pullConfirmHandler = null;
  };
}

/** Ask the mounted stone face to confirm opening `linkId`. Does nothing if stale or unmounted. */
export function requestPullConfirm(linkId: string, surface?: PullConfirmSurface): void {
  if (pullConfirmHandler === null || !pendingPulls.has(linkId)) return;
  pullConfirmHandler(linkId, surface);
}

/** Retrieve the validated in-memory pull tuple for `linkId`, or `null` if absent or invalid. */
export function lookupPendingPull(linkId: string): PendingPull | null {
  const found = pendingPulls.get(linkId);
  if (found === undefined) return null;
  const canonical = canonicalGitHubPullUrl(found.repository, found.number);
  if (canonical === null || canonical !== found.url) return null;
  return found;
}

/** Replace the current in-memory validated pull map (or clear it when `identity` is `null`). */
export function setPendingPulls(
  identity: { environmentId: string; threadId: string } | null,
  pulls: readonly NeighbourPullVm[],
): void {
  const hadEntries = pendingPulls.size > 0;
  pendingPulls.clear();
  if (identity !== null && identity.environmentId.trim() !== "" && identity.threadId !== "") {
    for (const pull of pulls) {
      const url = canonicalGitHubPullUrl(pull.repository, pull.number);
      if (url === null) continue;
      const linkId = pullLinkId(pull.repository, pull.number);
      if (pendingPulls.has(linkId)) continue;
      pendingPulls.set(linkId, {
        linkId,
        environmentId: identity.environmentId,
        threadId: identity.threadId,
        repository: pull.repository,
        number: pull.number,
        url,
      });
    }
  }
  if (hadEntries || pendingPulls.size > 0) notifyPullsChanged();
}

/** Forget every in-memory pull target (called on leave, switch, lost access, or invalidation). */
export function clearPendingPulls(): void {
  if (pendingPulls.size === 0) return;
  pendingPulls.clear();
  notifyPullsChanged();
}

// ── Local observation completion signal (for Inspector `NodeConversations`, story 3.4) ──────

let localObservationRevision = 0;
const localObservationListeners = new Set<() => void>();

function notifyLocalObservation(): void {
  localObservationRevision += 1;
  for (const listener of localObservationListeners) listener();
}

/** Subscribe to completed valid local `companion.neighbours` publications in this window. */
export function subscribeLocalObservation(listener: () => void): () => void {
  localObservationListeners.add(listener);
  return () => localObservationListeners.delete(listener);
}

/** Current monotonic revision of completed local observations (does not touch shelf revision). */
export const getLocalObservationRevision = (): number => localObservationRevision;

/**
 * Rises when a local `companion.neighbours` reading of the same generation ends with something learnt: it
 * was published, or was busy, which may have told what the conversation is about.
 */
export function useLocalObservationRevision(): number {
  return useSyncExternalStore(subscribeLocalObservation, getLocalObservationRevision);
}

// ── Companion connection epoch (disconnect / off / reconnect / environment changes) ─────────

let connectionEpoch = 0;
const connectionEpochListeners = new Set<() => void>();
let lastConnectionSig = "";

function connectionSignature(state: CompanionState): string {
  const localEnv = companionLocalEnvironment() ?? "";
  return JSON.stringify([
    state.on,
    state.status?.enabled ?? null,
    state.status?.connected ?? null,
    state.status?.reason ?? null,
    state.told,
    localEnv,
    state.active?.live ?? null,
  ]);
}

function observeCompanionConnection(state: CompanionState, fire: boolean): void {
  const sig = connectionSignature(state);
  if (lastConnectionSig === "") {
    lastConnectionSig = sig;
    return;
  }
  if (sig !== lastConnectionSig) {
    lastConnectionSig = sig;
    connectionEpoch += 1;
    clearHandoff();
    if (state.on !== true || state.status?.connected !== true || state.active?.live === false) {
      clearPendingPulls();
    }
    if (fire) {
      for (const listener of connectionEpochListeners) listener();
    }
  }
}

const subscribeConnectionEpoch = (listener: () => void): (() => void) => {
  connectionEpochListeners.add(listener);
  return () => connectionEpochListeners.delete(listener);
};

/** Current monotonic companion connection generation. */
export const getCompanionConnectionEpoch = (): number => connectionEpoch;

/** Rises whenever companion enablement, connection state, reason, or local environment changes. */
export function useCompanionConnectionEpoch(): number {
  return useSyncExternalStore(subscribeConnectionEpoch, getCompanionConnectionEpoch);
}

// ── Account / shell / drive binding invalidation (matches `companion-saved.ts`) ──────────────

let envVersion = 0;
const envListeners = new Set<() => void>();

function notifyEnvChanged(): void {
  envVersion += 1;
  clearHandoff();
  clearPendingPulls();
  for (const listener of envListeners) listener();
}

/** Advance the shared environment version when local drive bindings or held domains change. */
export function notifyNeighboursBindingChanged(): void {
  notifyEnvChanged();
}

shellRegistryStore.subscribe(notifyEnvChanged);
accountsStore.subscribe((now, before) => {
  if (now.accounts !== before.accounts) notifyEnvChanged();
});
if (typeof window !== "undefined") {
  window.addEventListener(DRIVES_CHANGED_EVENT, notifyEnvChanged);
}

let lastDrivesRevision: number | null = null;
let lastActiveDrivesRevision: number | null = null;
let lastOtherDrivesRevision: number | null = null;

function readFiniteRevision(value: number | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function observeCompanionDrivesRevision(state: CompanionState, fire: boolean): void {
  const activeDrives = readFiniteRevision(state.active?.drivesRevision);
  const otherDrives = readFiniteRevision(state.other?.page?.drivesRevision);
  const activeChanged = activeDrives !== lastActiveDrivesRevision;
  const otherChanged = otherDrives !== lastOtherDrivesRevision;
  lastActiveDrivesRevision = activeDrives;
  lastOtherDrivesRevision = otherDrives;

  let observed: number | null = null;
  if (activeChanged && activeDrives !== null && otherChanged && otherDrives !== null) {
    observed = Math.max(activeDrives, otherDrives);
  } else if (activeChanged && activeDrives !== null) {
    observed = activeDrives;
  } else if (otherChanged && otherDrives !== null) {
    if (activeDrives === null || otherDrives >= activeDrives) {
      observed = otherDrives;
    }
  }

  if (observed === null) return;
  if (lastDrivesRevision === null) {
    lastDrivesRevision = observed;
    return;
  }
  if (observed !== lastDrivesRevision) {
    lastDrivesRevision = observed;
    if (fire) notifyEnvChanged();
  }
}

observeCompanionDrivesRevision(companionStore.getState(), false);
observeCompanionConnection(companionStore.getState(), false);
companionStore.subscribe((state) => {
  observeCompanionDrivesRevision(state, true);
  observeCompanionConnection(state, true);
});

const subscribeEnvVersion = (listener: () => void): (() => void) => {
  envListeners.add(listener);
  return () => envListeners.delete(listener);
};
const getEnvVersion = (): number => envVersion;

/** Rises whenever accounts, shell registry, or local drive bindings change, invalidating saved & neighbour caches. */
export function useNeighboursEnvVersion(): number {
  return useSyncExternalStore(subscribeEnvVersion, getEnvVersion);
}

// ── Fetch, live drive/graph watch & shared single-thread observation coordinator ────────────

const KNOWN_CORE_ERROR_CODES: ReadonlySet<string> = new Set([
  "REFUSED",
  "UNAVAILABLE",
  "NOT_FOUND",
  "INVALID",
  "CONFLICT",
  "TIMEOUT",
  "INTERNAL",
  "CANCELLED",
]);

const KNOWN_COMPANION_REASONS: ReadonlySet<string> = new Set([
  "off",
  "not_connected",
  "not_running",
  "not_yours",
  "revoked",
  "wrong_version",
  "no_cli",
  "unavailable",
  "disk",
  "other_machine",
  "unknown_thread",
  "neighbours_busy",
  "invalid",
]);

function logCodeOnly(source: string, raw: unknown): void {
  const rawCode =
    typeof raw === "object" && raw !== null && "code" in raw && typeof raw.code === "string"
      ? raw.code
      : null;
  const code = rawCode !== null && KNOWN_CORE_ERROR_CODES.has(rawCode) ? rawCode : "failed";
  const reason =
    isCoreError(raw) && KNOWN_COMPANION_REASONS.has(raw.reason) ? `/${raw.reason}` : "";
  logFailure(source)(new Error(`${code}${reason}`));
}

function isBusyRefusal(raw: unknown): boolean {
  return isCoreError(raw) && raw.code === "REFUSED" && raw.reason === "neighbours_busy";
}

function isAuthorityLossError(raw: unknown): boolean {
  if (!isCoreError(raw)) return false;
  if (
    (raw.code === "UNAVAILABLE" || raw.code === "REFUSED") &&
    INELIGIBLE_REASONS.has(raw.reason)
  ) {
    return true;
  }
  if (raw.code === "REFUSED" && raw.reason === "other_machine") return true;
  if (raw.code === "NOT_FOUND" && raw.reason === "unknown_thread") return true;
  return false;
}

function serializeDomains(domains: readonly { server: string; domain: string }[]): string {
  return JSON.stringify(
    [...new Set(domains.map((one) => JSON.stringify([one.server, one.domain])))].sort(),
  );
}

/**
 * Watch every currently held domain's graph while the conversation stone is seen so drive/graph
 * changes invalidate in-memory neighbours even on an otherwise idle stone. Re-enumerates held
 * domains with bounded backoff if a watch ends or fails to start, and advances the shared
 * environment version whenever the held domain set changes. Optional-safe when a test's Core
 * client does not expose `watch` or `app.domains`.
 */
function watchConversationDrives(onInvalidate: () => void): () => void {
  const client = coreClient();
  if (typeof client.call !== "function" || typeof client.watch !== "function") {
    return () => {};
  }
  let live = true;
  let enumerationSeq = 0;
  let reenumAttempts = 0;
  let prevDomainsKey: string | null = null;
  let reenumTimer: ReturnType<typeof setTimeout> | null = null;
  const watches: CoreWatch[] = [];

  const stopWatches = () => {
    for (const watch of watches) watch.stop();
    watches.length = 0;
  };

  const scheduleReenum = () => {
    if (!live || reenumTimer !== null) return;
    const delayMs = Math.min(
      NEIGHBOURS_WATCH_REENUM_MS * 2 ** Math.min(reenumAttempts, 4),
      NEIGHBOURS_WATCH_REENUM_MAX_MS,
    );
    reenumAttempts += 1;
    reenumTimer = setTimeout(() => {
      reenumTimer = null;
      enumerate();
    }, delayMs);
  };

  const enumerate = () => {
    if (!live) return;
    enumerationSeq += 1;
    const seq = enumerationSeq;
    void client.call("app.domains", {}).then(
      (answer) => {
        if (!live || seq !== enumerationSeq || !Array.isArray(answer?.domains)) return;
        const nextKey = serializeDomains(answer.domains);
        if (prevDomainsKey !== null && nextKey !== prevDomainsKey) {
          prevDomainsKey = nextKey;
          stopWatches();
          notifyEnvChanged();
          return;
        }
        prevDomainsKey = nextKey;
        stopWatches();
        for (const target of answer.domains) {
          if (!live || seq !== enumerationSeq) break;
          const watch = client.watch(
            "graph.watch",
            { target },
            {
              onEvent: () => {
                if (!live || seq !== enumerationSeq) return;
                reenumAttempts = 0;
                onInvalidate();
              },
              onEnd: () => {
                if (!live || seq !== enumerationSeq) return;
                onInvalidate();
                scheduleReenum();
              },
            },
          );
          watch.started.catch((raw: unknown) => {
            if (!live || seq !== enumerationSeq) return;
            logCodeOnly("places.conversation.watch", raw);
            scheduleReenum();
          });
          watches.push(watch);
        }
      },
      (raw: unknown) => {
        if (!live || seq !== enumerationSeq) return;
        logCodeOnly("places.conversation.domains", raw);
        scheduleReenum();
      },
    );
  };

  enumerate();

  return () => {
    live = false;
    enumerationSeq += 1;
    if (reenumTimer !== null) {
      clearTimeout(reenumTimer);
      reenumTimer = null;
    }
    stopWatches();
  };
}

/** One-shot read of local conversation neighbours from keeper's companion module. */
export async function fetchConversationNeighbours(
  environmentId: string,
  threadId: string,
  client: Pick<CoreClient, "call"> = coreClient(),
): Promise<CompanionNeighboursVm> {
  return await client.call("companion.neighbours", { environmentId, threadId });
}

export interface UseConversationNeighboursInput {
  row: ThreadRowVm | null;
  seen: boolean;
  vm: Pick<CompanionInsideVm, "place" | "state"> & { threadId?: string | null };
  opening: CompanionTarget | null;
  on: boolean | null;
  status: (Pick<CompanionStatusVm, "connected" | "reason"> & { enabled?: boolean }) | null;
  listingLive?: boolean;
}

export interface ConversationNeighboursState {
  enriched: CompanionNeighboursVm | null;
  partial: boolean;
}

const EMPTY: ConversationNeighboursState = { enriched: null, partial: false };

type ObserverSurface = "stone" | "fullscreen";

interface StoneStateSnapshot {
  of: string;
  env: number;
  enriched: CompanionNeighboursVm | null;
  partial: boolean;
}

interface RefreshOptions {
  invalidateDisplayed?: boolean;
}

interface RowFreshnessStamp {
  updatedAtMs: number;
  working: boolean;
  companionRevision: string;
}

interface OwnerRecord {
  surface: ObserverSurface;
  identity: string;
  environmentId: string;
  threadId: string;
  env: number;
  epoch: number;
  freshness: RowFreshnessStamp;
  /** True only after this mounted stone owner has received a verified matching enrichment. */
  hasDeliveredEnrichment: boolean;
  setStoneState?: (next: StoneStateSnapshot | null) => void;
}

interface CoordinatorRunner {
  readonly id: number;
  readonly identity: string;
  readonly environmentId: string;
  readonly threadId: string;
  readonly env: number;
  readonly epoch: number;
  live: boolean;
  inFlight: boolean;
  dirty: boolean;
  fetchRev: number;
  satisfiedRev: number;
  enrichedRev: number;
  partialNow: boolean;
  lastFetchAtMs: number;
  enriched: CompanionNeighboursVm | null;
  lastFreshness: RowFreshnessStamp;
  coalesceTimer: ReturnType<typeof setTimeout> | null;
  coalesceDeadlineMs: number | null;
  busyTimer: ReturnType<typeof setTimeout> | null;
  busyDeadlineMs: number | null;
  busyNextStep: 1 | 2 | null;
  unsubSessions: (() => void) | null;
  stopDrives: (() => void) | null;
  onFocus: (() => void) | null;
  unlistenFront: (() => void) | null;
  scheduleRefresh(options?: RefreshOptions): void;
  resumePending(freshnessChanged: boolean): void;
}

interface PresentationHandoff {
  readonly fromSurface: ObserverSurface;
  readonly runner: CoordinatorRunner;
  readonly expiresAtMs: number;
  readonly ttlTimer: ReturnType<typeof setTimeout>;
}

let nextRunnerId = 1;
const activeOwners = new Map<ObserverSurface, OwnerRecord>();
let currentRunner: CoordinatorRunner | null = null;
let handoff: PresentationHandoff | null = null;

function clearHandoff(): void {
  if (handoff !== null) {
    clearTimeout(handoff.ttlTimer);
    destroyRunner(handoff.runner);
    handoff = null;
  }
}

function clearRunnerTimers(runner: CoordinatorRunner): void {
  if (runner.coalesceTimer !== null) {
    clearTimeout(runner.coalesceTimer);
    runner.coalesceTimer = null;
  }
  if (runner.busyTimer !== null) {
    clearTimeout(runner.busyTimer);
    runner.busyTimer = null;
  }
}

function clearRunnerDeadlines(runner: CoordinatorRunner): void {
  runner.coalesceDeadlineMs = null;
  runner.busyDeadlineMs = null;
  runner.busyNextStep = null;
}

function stopStoneSideEffects(runner: CoordinatorRunner): void {
  if (runner.unsubSessions !== null) {
    runner.unsubSessions();
    runner.unsubSessions = null;
  }
  if (runner.stopDrives !== null) {
    runner.stopDrives();
    runner.stopDrives = null;
  }
}

function stopFocusListener(runner: CoordinatorRunner): void {
  if (runner.onFocus !== null && typeof window !== "undefined") {
    window.removeEventListener("focus", runner.onFocus);
    runner.onFocus = null;
  }
  if (runner.unlistenFront !== null) {
    runner.unlistenFront();
    runner.unlistenFront = null;
  }
}

function destroyRunner(runner: CoordinatorRunner): void {
  runner.live = false;
  clearRunnerTimers(runner);
  clearRunnerDeadlines(runner);
  stopStoneSideEffects(runner);
  stopFocusListener(runner);
}

function hasOutstandingRefresh(runner: CoordinatorRunner): boolean {
  return (
    runner.dirty ||
    runner.fetchRev > runner.satisfiedRev ||
    runner.coalesceDeadlineMs !== null ||
    runner.busyDeadlineMs !== null
  );
}

function activeStoneOwnerFor(runner: CoordinatorRunner): OwnerRecord | null {
  const stone = activeOwners.get("stone");
  if (
    stone !== undefined &&
    stone.identity === runner.identity &&
    stone.env === runner.env &&
    stone.epoch === runner.epoch
  ) {
    return stone;
  }
  return null;
}

function deliverToStone(runner: CoordinatorRunner, state: StoneStateSnapshot | null): void {
  const stone = activeStoneOwnerFor(runner);
  if (stone === null) return;
  const verifiedEnriched =
    state !== null &&
    state.enriched !== null &&
    runner.enriched === state.enriched &&
    runner.enrichedRev === runner.fetchRev
      ? state.enriched
      : null;
  stone.hasDeliveredEnrichment = verifiedEnriched !== null;
  if (verifiedEnriched === null) {
    clearPendingPulls();
  } else {
    setPendingPulls(
      { environmentId: runner.environmentId, threadId: runner.threadId },
      verifiedEnriched.pulls,
    );
  }
  stone.setStoneState?.(state === null ? null : { ...state, enriched: verifiedEnriched });
}

function ensureStoneSideEffects(runner: CoordinatorRunner): void {
  if (activeStoneOwnerFor(runner) === null) {
    stopStoneSideEffects(runner);
    return;
  }
  if (runner.unsubSessions === null) {
    runner.unsubSessions = sessionLinksStore.subscribe((now, before) => {
      if (!runner.live || currentRunner !== runner || activeStoneOwnerFor(runner) === null) return;
      if (now.gone !== before.gone || now.round !== before.round) {
        runner.scheduleRefresh({ invalidateDisplayed: true });
      }
    });
  }
  if (runner.stopDrives === null) {
    runner.stopDrives = watchConversationDrives(() => {
      if (!runner.live || currentRunner !== runner || activeStoneOwnerFor(runner) === null) return;
      runner.scheduleRefresh({ invalidateDisplayed: true });
    });
  }
}

function ensureFocusListener(runner: CoordinatorRunner): void {
  if (runner.onFocus === null && typeof window !== "undefined") {
    const onFocus = () => {
      if (!runner.live || currentRunner !== runner || !isWindowInFront()) return;
      if (hasOutstandingRefresh(runner)) {
        runner.resumePending(false);
      } else if (runner.partialNow || Date.now() - runner.lastFetchAtMs >= NEIGHBOURS_RETURN_MS) {
        runner.scheduleRefresh({ invalidateDisplayed: false });
      }
    };
    runner.onFocus = onFocus;
    window.addEventListener("focus", onFocus);
  }
  if (runner.unlistenFront === null) {
    let wasInFront = isWindowInFront();
    runner.unlistenFront = onWindowInFront(() => {
      const nowInFront = isWindowInFront();
      if (nowInFront === wasInFront) return;
      wasInFront = nowInFront;
      if (!runner.live || currentRunner !== runner) return;
      if (!nowInFront) {
        // Pause active timers while unfocused without discarding display state, pending PRs, or deadlines.
        clearRunnerTimers(runner);
        return;
      }
      if (hasOutstandingRefresh(runner)) {
        runner.resumePending(false);
      } else if (runner.partialNow || Date.now() - runner.lastFetchAtMs >= NEIGHBOURS_RETURN_MS) {
        runner.scheduleRefresh({ invalidateDisplayed: false });
      }
    });
  }
}

// Keep immediate first-fetch synchronous (matching existing 3.3 behavior and tests!).
function createManagedRunner(owner: OwnerRecord): {
  runner: CoordinatorRunner;
  startNow: () => void;
} {
  const id = nextRunnerId++;
  const runner: CoordinatorRunner = {
    id,
    identity: owner.identity,
    environmentId: owner.environmentId,
    threadId: owner.threadId,
    env: owner.env,
    epoch: owner.epoch,
    live: true,
    inFlight: false,
    dirty: false,
    fetchRev: 1,
    satisfiedRev: 0,
    enrichedRev: 0,
    partialNow: false,
    lastFetchAtMs: 0,
    enriched: null,
    lastFreshness: owner.freshness,
    coalesceTimer: null,
    coalesceDeadlineMs: null,
    busyTimer: null,
    busyDeadlineMs: null,
    busyNextStep: null,
    unsubSessions: null,
    stopDrives: null,
    onFocus: null,
    unlistenFront: null,
    scheduleRefresh: () => {},
    resumePending: () => {},
  };

  const scheduleBusyRetry = (nextStep: 1 | 2, delayMs: number) => {
    if (!runner.live || currentRunner !== runner || runner.busyTimer !== null) return;
    const clamped = Math.max(0, delayMs);
    runner.busyNextStep = nextStep;
    runner.busyDeadlineMs = Date.now() + clamped;
    if (!isWindowInFront()) return;
    runner.busyTimer = setTimeout(() => {
      runner.busyTimer = null;
      runner.busyDeadlineMs = null;
      runner.busyNextStep = null;
      runFetch(nextStep);
    }, clamped);
  };

  const armCoalesce = (delayMs = NEIGHBOURS_COALESCE_MS) => {
    if (
      !runner.live ||
      currentRunner !== runner ||
      runner.inFlight ||
      runner.busyTimer !== null ||
      runner.coalesceTimer !== null
    ) {
      return;
    }
    const clamped = Math.max(0, delayMs);
    runner.coalesceDeadlineMs = Date.now() + clamped;
    if (!isWindowInFront()) return;
    runner.coalesceTimer = setTimeout(() => {
      runner.coalesceTimer = null;
      runner.coalesceDeadlineMs = null;
      runFetch(0);
    }, clamped);
  };

  const scheduleRefresh = ({ invalidateDisplayed = false }: RefreshOptions = {}) => {
    if (!runner.live || currentRunner !== runner) return;
    runner.fetchRev += 1;
    if (invalidateDisplayed) {
      runner.partialNow = false;
      runner.enriched = null;
      runner.enrichedRev = 0;
      deliverToStone(runner, null);
    }
    if (runner.inFlight || runner.busyTimer !== null || !isWindowInFront()) {
      runner.dirty = true;
      return;
    }
    armCoalesce();
  };

  const resumePending = (freshnessChanged: boolean) => {
    if (!runner.live || currentRunner !== runner) return;
    if (freshnessChanged) {
      runner.fetchRev += 1;
      runner.dirty = true;
    }
    if (runner.inFlight || !isWindowInFront()) return;
    if (runner.busyDeadlineMs !== null && runner.busyNextStep !== null) {
      const remaining = Math.max(0, runner.busyDeadlineMs - Date.now());
      scheduleBusyRetry(runner.busyNextStep, remaining);
      return;
    }
    if (runner.coalesceDeadlineMs !== null) {
      const remaining = Math.max(0, runner.coalesceDeadlineMs - Date.now());
      armCoalesce(remaining);
      return;
    }
    if (freshnessChanged || hasOutstandingRefresh(runner) || runner.partialNow) {
      armCoalesce(NEIGHBOURS_COALESCE_MS);
    }
  };

  const runFetch = (retryStep: 0 | 1 | 2) => {
    if (
      !runner.live ||
      currentRunner !== runner ||
      runner.env !== envVersion ||
      runner.epoch !== connectionEpoch
    ) {
      return;
    }
    if (!isWindowInFront()) {
      runner.dirty = true;
      return;
    }
    if (runner.inFlight) {
      runner.dirty = true;
      return;
    }
    clearRunnerDeadlines(runner);
    runner.inFlight = true;
    runner.dirty = false;
    const capturedRev = runner.fetchRev;
    const capturedEnv = runner.env;
    const capturedEpoch = runner.epoch;
    runner.lastFetchAtMs = Date.now();
    void fetchConversationNeighbours(runner.environmentId, runner.threadId).then(
      (answer) => {
        runner.inFlight = false;
        const stillSameGeneration = capturedEnv === envVersion && capturedEpoch === connectionEpoch;
        if (!stillSameGeneration) return;

        // Reject superseded completions BEFORE notifying, caching, or registering PR effects.
        const superseded = capturedRev !== runner.fetchRev || runner.dirty;
        if (!superseded) {
          notifyLocalObservation();
        }

        const isCurrent = runner.live && currentRunner === runner;
        const isHandoff = !runner.live && handoff?.runner === runner;
        if (!isCurrent && !isHandoff) return;

        if (superseded) {
          runner.dirty = true;
          if (isCurrent) {
            armCoalesce();
          } else if (runner.coalesceDeadlineMs === null && runner.busyDeadlineMs === null) {
            runner.coalesceDeadlineMs = Date.now() + NEIGHBOURS_COALESCE_MS;
          }
          return;
        }

        runner.satisfiedRev = capturedRev;
        runner.partialNow = answer.partial;
        runner.enriched = answer;
        runner.enrichedRev = capturedRev;
        clearRunnerDeadlines(runner);

        if (isCurrent) {
          deliverToStone(runner, {
            of: runner.identity,
            env: runner.env,
            enriched: answer,
            partial: answer.partial,
          });
        }
      },
      (raw: unknown) => {
        runner.inFlight = false;
        const stillSameGeneration = capturedEnv === envVersion && capturedEpoch === connectionEpoch;
        if (!stillSameGeneration) return;
        // Where the agent stepped on in the middle, what its messages name may be known all the same.
        if (isBusyRefusal(raw)) notifyLocalObservation();
        const isCurrent = runner.live && currentRunner === runner;
        const isHandoff = !runner.live && handoff?.runner === runner;
        if (!isCurrent && !isHandoff) return;

        if (isAuthorityLossError(raw)) {
          clearRunnerTimers(runner);
          clearRunnerDeadlines(runner);
          runner.dirty = false;
          runner.partialNow = false;
          runner.enriched = null;
          runner.enrichedRev = 0;
          runner.satisfiedRev = runner.fetchRev;
          if (isHandoff) {
            clearHandoff();
          } else {
            deliverToStone(runner, null);
          }
          return;
        }
        if (isBusyRefusal(raw)) {
          runner.partialNow = true;
          const superseded = runner.dirty || capturedRev !== runner.fetchRev;
          const shouldRetry =
            retryStep === 0 ||
            retryStep === 1 ||
            superseded ||
            runner.fetchRev > runner.satisfiedRev;
          const nextStep: 1 | 2 = retryStep === 0 ? 1 : retryStep === 1 ? 2 : superseded ? 1 : 2;
          const nextDelay =
            retryStep === 0
              ? NEIGHBOURS_BUSY_RETRY_MS
              : retryStep === 1
                ? NEIGHBOURS_IDENTITY_RETRY_MS
                : superseded
                  ? NEIGHBOURS_BUSY_RETRY_MS
                  : NEIGHBOURS_SUSTAINED_RETRY_MS;
          if (isCurrent) {
            const stone = activeStoneOwnerFor(runner);
            if (stone !== null) {
              // Preserve previously rendered enrichment only for a steady same-owner stone;
              // a newly adopted owner without a matching verified revision must never receive
              // stale links or typed Ask targets on busy.
              const keepEnriched = stone.hasDeliveredEnrichment ? runner.enriched : null;
              if (keepEnriched === null) {
                clearPendingPulls();
              }
              stone.setStoneState?.({
                of: runner.identity,
                env: runner.env,
                enriched: keepEnriched,
                partial: true,
              });
            }
            if (shouldRetry) {
              if (retryStep === 2 && superseded) runner.dirty = false;
              scheduleBusyRetry(nextStep, nextDelay);
            }
          } else if (shouldRetry) {
            runner.busyNextStep = nextStep;
            runner.busyDeadlineMs = Date.now() + nextDelay;
          }
          return;
        }
        logCodeOnly("places.conversation.neighbours", raw);
        // Never retain older enrichment or pull requests after a refresh failure.
        runner.enriched = null;
        runner.enrichedRev = 0;
        runner.partialNow = true;
        if (capturedRev !== runner.fetchRev || runner.dirty) {
          runner.dirty = true;
          if (isCurrent) {
            deliverToStone(runner, {
              of: runner.identity,
              env: runner.env,
              enriched: null,
              partial: true,
            });
            armCoalesce();
          } else if (runner.coalesceDeadlineMs === null && runner.busyDeadlineMs === null) {
            runner.coalesceDeadlineMs = Date.now() + NEIGHBOURS_COALESCE_MS;
          }
          return;
        }
        if (isCurrent) {
          deliverToStone(runner, {
            of: runner.identity,
            env: runner.env,
            enriched: null,
            partial: true,
          });
        }
      },
    );
  };

  runner.scheduleRefresh = scheduleRefresh;
  runner.resumePending = resumePending;
  return { runner, startNow: () => runFetch(0) };
}

function freshnessMoved(prev: RowFreshnessStamp, next: RowFreshnessStamp): boolean {
  return (
    prev.updatedAtMs !== next.updatedAtMs ||
    (prev.working === true && next.working === false) ||
    prev.companionRevision !== next.companionRevision
  );
}

function primaryOwner(): OwnerRecord | null {
  return activeOwners.get("stone") ?? activeOwners.get("fullscreen") ?? null;
}

function registerSurfaceOwner(owner: OwnerRecord): void {
  activeOwners.set(owner.surface, owner);
  reconcileCoordinator();
}

function unregisterSurfaceOwner(surface: ObserverSurface): void {
  const existing = activeOwners.get(surface);
  if (existing === undefined) return;
  activeOwners.delete(surface);
  if (surface === "stone") {
    clearPendingPulls();
    if (currentRunner !== null) stopStoneSideEffects(currentRunner);
  }
  reconcileCoordinator(surface);
}

function updateSurfaceFreshness(
  surface: ObserverSurface,
  identity: string,
  env: number,
  epoch: number,
  freshness: RowFreshnessStamp,
): void {
  const owner = activeOwners.get(surface);
  if (
    owner === undefined ||
    owner.identity !== identity ||
    owner.env !== env ||
    owner.epoch !== epoch
  ) {
    return;
  }
  owner.freshness = freshness;
  if (
    currentRunner !== null &&
    currentRunner.identity === identity &&
    currentRunner.env === env &&
    currentRunner.epoch === epoch
  ) {
    if (freshnessMoved(currentRunner.lastFreshness, freshness)) {
      currentRunner.lastFreshness = freshness;
      currentRunner.scheduleRefresh({ invalidateDisplayed: false });
    } else {
      currentRunner.lastFreshness = freshness;
    }
  }
}

function reconcileCoordinator(departingSurface?: ObserverSurface): void {
  const owner = primaryOwner();
  if (owner === null) {
    if (currentRunner !== null) {
      const departing = currentRunner;
      currentRunner = null;
      // Clear active JS timers without discarding pending refresh debt or cooldown deadlines.
      clearRunnerTimers(departing);
      stopStoneSideEffects(departing);
      stopFocusListener(departing);
      departing.live = false;
      clearHandoff();
      if (departingSurface !== undefined) {
        const expiresAtMs = Date.now() + NEIGHBOURS_HANDOFF_TTL_MS;
        const ttlTimer = setTimeout(() => {
          if (handoff?.runner === departing) clearHandoff();
        }, NEIGHBOURS_HANDOFF_TTL_MS);
        handoff = {
          fromSurface: departingSurface,
          runner: departing,
          expiresAtMs,
          ttlTimer,
        };
      } else {
        destroyRunner(departing);
      }
    }
    return;
  }

  // Case 1: Current runner already owns this exact `(identity, env, epoch)`.
  if (
    currentRunner !== null &&
    currentRunner.identity === owner.identity &&
    currentRunner.env === owner.env &&
    currentRunner.epoch === owner.epoch
  ) {
    ensureFocusListener(currentRunner);
    ensureStoneSideEffects(currentRunner);
    const changed = freshnessMoved(currentRunner.lastFreshness, owner.freshness);
    currentRunner.lastFreshness = owner.freshness;
    const hasCurrentEnriched =
      currentRunner.enriched !== null && currentRunner.enrichedRev === currentRunner.fetchRev;
    const upToDate = !changed && !hasOutstandingRefresh(currentRunner);
    if (owner.surface === "stone") {
      if (upToDate && (hasCurrentEnriched || currentRunner.partialNow)) {
        deliverToStone(currentRunner, {
          of: currentRunner.identity,
          env: currentRunner.env,
          enriched: hasCurrentEnriched ? currentRunner.enriched : null,
          partial: currentRunner.partialNow,
        });
      } else if (!owner.hasDeliveredEnrichment) {
        clearPendingPulls();
        if (currentRunner.partialNow) {
          owner.setStoneState?.({
            of: currentRunner.identity,
            env: currentRunner.env,
            enriched: null,
            partial: true,
          });
        }
      }
    }
    if (changed) {
      currentRunner.scheduleRefresh({ invalidateDisplayed: false });
    }
    return;
  }

  if (currentRunner !== null) {
    destroyRunner(currentRunner);
    currentRunner = null;
  }

  // Case 2: Cross-surface presentation handoff (`stone <-> fullscreen`) for the exact same conversation.
  if (
    handoff !== null &&
    Date.now() <= handoff.expiresAtMs &&
    handoff.fromSurface !== owner.surface &&
    handoff.runner.identity === owner.identity &&
    handoff.runner.env === owner.env &&
    handoff.runner.epoch === owner.epoch
  ) {
    const adopted = handoff.runner;
    clearTimeout(handoff.ttlTimer);
    handoff = null;
    adopted.live = true;
    currentRunner = adopted;
    ensureFocusListener(adopted);
    ensureStoneSideEffects(adopted);
    const changed = freshnessMoved(adopted.lastFreshness, owner.freshness);
    adopted.lastFreshness = owner.freshness;
    const hasCurrentEnriched =
      adopted.enriched !== null && adopted.enrichedRev === adopted.fetchRev;
    const upToDate = !changed && !hasOutstandingRefresh(adopted);
    if (owner.surface === "stone") {
      if (upToDate && (hasCurrentEnriched || adopted.partialNow)) {
        deliverToStone(adopted, {
          of: adopted.identity,
          env: adopted.env,
          enriched: hasCurrentEnriched ? adopted.enriched : null,
          partial: adopted.partialNow,
        });
      } else {
        // Pending refresh debt or failed/superseded state: never reinstall obsolete PRs before fresh read lands.
        clearPendingPulls();
        if (adopted.partialNow) {
          owner.setStoneState?.({
            of: adopted.identity,
            env: adopted.env,
            enriched: null,
            partial: true,
          });
        }
      }
    }
    adopted.resumePending(changed);
    return;
  }

  // Case 3: Fresh observation.
  clearHandoff();
  if (owner.surface === "stone") {
    clearPendingPulls();
    owner.setStoneState?.(null);
  }
  const { runner, startNow } = createManagedRunner(owner);
  currentRunner = runner;
  ensureFocusListener(runner);
  ensureStoneSideEffects(runner);
  startNow();
}

function useObservedLocalConversation(
  surface: ObserverSurface,
  { row, seen, vm, opening, on, status, listingLive }: UseConversationNeighboursInput,
): ConversationNeighboursState {
  const env = useNeighboursEnvVersion();
  const epoch = useCompanionConnectionEpoch();
  const activeRevision = useCompanion((s) => s.active?.revision ?? null);
  const otherShelf = useCompanion((s) => s.other?.shelf ?? null);
  const otherRevision = useCompanion((s) => s.other?.page?.revision ?? null);
  const companionRevision = `${activeRevision ?? ""}\0${otherShelf ?? ""}\0${otherRevision ?? ""}`;

  const eligible = isNeighboursEligible({ seen, vm, opening, on, status, row, listingLive });
  const environmentId = eligible && row !== null ? row.machine.environmentId : null;
  const threadId = eligible && row !== null ? row.id : null;
  const projectKey = eligible && row !== null ? row.project.key : null;
  const updatedAtMs = eligible && row !== null ? row.updatedAtMs : null;
  const working = eligible && row !== null ? row.working : false;
  const identity =
    environmentId !== null && threadId !== null && projectKey !== null
      ? `${environmentId}\0${projectKey}\0${threadId}`
      : null;

  const [state, setState] = useState<StoneStateSnapshot | null>(null);
  const latestFreshnessRef = useRef<RowFreshnessStamp>({
    updatedAtMs: updatedAtMs ?? 0,
    working,
    companionRevision,
  });
  latestFreshnessRef.current = {
    updatedAtMs: updatedAtMs ?? 0,
    working,
    companionRevision,
  };

  useEffect(() => {
    if (identity === null || environmentId === null || threadId === null) {
      if (surface === "stone") setState(null);
      unregisterSurfaceOwner(surface);
      return;
    }
    registerSurfaceOwner({
      surface,
      identity,
      environmentId,
      threadId,
      env,
      epoch,
      freshness: latestFreshnessRef.current,
      hasDeliveredEnrichment: false,
      ...(surface === "stone" ? { setStoneState: setState } : {}),
    });
    return () => {
      unregisterSurfaceOwner(surface);
    };
  }, [surface, identity, environmentId, threadId, env, epoch]);

  useEffect(() => {
    if (identity === null || updatedAtMs === null) return;
    updateSurfaceFreshness(surface, identity, env, epoch, {
      updatedAtMs,
      working,
      companionRevision,
    });
  }, [surface, identity, env, epoch, updatedAtMs, working, companionRevision]);

  if (
    surface !== "stone" ||
    !eligible ||
    identity === null ||
    state === null ||
    state.of !== identity ||
    state.env !== env
  ) {
    return EMPTY;
  }
  return { enriched: state.enriched, partial: state.partial };
}

/**
 * Read local neighbours for a seen, ready, connected, stable conversation stone on this device.
 * Never calls `companion.neighbours` for hidden stones, draft routes, linked machines, unready
 * views, pending switches, stale listings, or ambiguous rows.
 */
export function useConversationNeighbours(
  input: UseConversationNeighboursInput,
): ConversationNeighboursState {
  return useObservedLocalConversation("stone", input);
}

/**
 * Shared single-thread local observation for full-screen `CompanionView` (story 3.4).
 * Observes a proven current local conversation only (never draft routes, linked machines, stale
 * listings, or pending opens), registers NO pull requests, and shares one coordinator across
 * stone <-> full-screen presentation switches.
 */
export function useFullScreenConversationObserver(): void {
  const vm = useCompanionInside((s) => s.vm);
  const opening = useCompanionInside((s) => s.opening);
  const on = useCompanion((s) => s.on);
  const status = useCompanion((s) => s.status);
  const active = useCompanion((s) => s.active);
  const other = useCompanion((s) => s.other?.page ?? null);
  const primaryView = usePrimaryView();

  const seen = primaryView === COMPANION_VIEW;
  const activeLive = active?.live === true;
  const otherLive = other?.live === true;
  const row = useMemo(
    () =>
      activeLive
        ? matchConversationRow(
            vm.threadId,
            vm.environmentId,
            active?.rows,
            otherLive ? other?.rows : undefined,
          )
        : null,
    [activeLive, otherLive, vm.threadId, vm.environmentId, active, other],
  );
  const listingLive = activeLive && (row === null || active?.rows.includes(row) || otherLive);

  useObservedLocalConversation("fullscreen", {
    row,
    seen,
    vm,
    opening,
    on,
    status,
    listingLive,
  });
}

/** Test-only: reset module-level PR confirmation registry, coordinator, and revision trackers. */
export function resetConversationNeighboursForTest(): void {
  if (currentRunner !== null) {
    destroyRunner(currentRunner);
    currentRunner = null;
  }
  clearHandoff();
  activeOwners.clear();
  pullConfirmHandler = null;
  pendingPulls.clear();
  lastDrivesRevision = null;
  lastActiveDrivesRevision = null;
  lastOtherDrivesRevision = null;
  lastConnectionSig = connectionSignature(companionStore.getState());
  notifyPullsChanged();
}
