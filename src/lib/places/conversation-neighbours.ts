/**
 * Local neighbour reads and in-memory pull-request confirmation handoff for a conversation stone
 * (D-122). Lives behind the Companion feed so nothing here enters the river's initial chunk, and
 * keeps its runtime imports to modules already in keeper's main entry.
 *
 * Nothing is read for hidden stones, linked machines, or unready views; nothing is persisted, and
 * every pull request is validated into its exact canonical `https://github.com/OWNER/REPO/pull/N`
 * address before confirmation.
 */
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { type CoreClient, type CoreWatch, coreClient, isCoreError } from "@/lib/core";
import type { CompanionNeighboursVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { CompanionInsideVm, CompanionTarget } from "@/lib/ipc/companion-inside";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { sessionLinksStore } from "@/lib/people/sessions";
import { accountsStore } from "@/lib/stores/accounts";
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
/** Minimum absence before a window focus triggers a fresh neighbour read when not partial. */
export const NEIGHBOURS_RETURN_MS = 10_000;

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

/** Inputs shared by enrichment, pull-request confirmation, and browser dispatch eligibility checks. */
export interface NeighboursEligibilityInput {
  seen: boolean;
  vm: Pick<CompanionInsideVm, "place" | "state">;
  opening: CompanionTarget | null;
  on: boolean | null;
  status: Pick<CompanionStatusVm, "connected" | "reason"> | null;
  /** When supplied (including `null`), additionally requires an unambiguous local row. */
  row?: Pick<ThreadRowVm, "machine"> | null;
}

/**
 * Shared strict eligibility check for local neighbour enrichment, pull-request confirmation, and
 * browser dispatch (Astra S5 / Neon S4). Keeps the ordinary stone surface available for failure
 * and recovery while gating enrichment and PR confirmation on a ready, connected, stable view.
 */
export function isNeighboursEligible({
  seen,
  vm,
  opening,
  on,
  status,
  row,
}: NeighboursEligibilityInput): boolean {
  if (!seen) return false;
  if (vm.place !== "inside" || vm.state !== "ready") return false;
  if (opening !== null) return false;
  if (on !== true) return false;
  if (status?.connected !== true) return false;
  if (status.reason !== null && INELIGIBLE_REASONS.has(status.reason)) return false;
  if (row !== undefined) {
    if (row === null || row.machine.here !== true || row.machine.environmentId.trim() === "") {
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

let pullConfirmHandler: ((linkId: string) => void) | null = null;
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
export function registerPullConfirm(handler: (linkId: string) => void): () => void {
  pullConfirmHandler = handler;
  return () => {
    if (pullConfirmHandler === handler) pullConfirmHandler = null;
  };
}

/** Ask the mounted stone face to confirm opening `linkId`. Does nothing if stale or unmounted. */
export function requestPullConfirm(linkId: string): void {
  if (pullConfirmHandler === null || !pendingPulls.has(linkId)) return;
  pullConfirmHandler(linkId);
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

// ── Account / shell invalidation (matches `companion-saved.ts`) ──────────────────────────────

let envVersion = 0;
const envListeners = new Set<() => void>();

function notifyEnvChanged(): void {
  envVersion += 1;
  clearPendingPulls();
  for (const listener of envListeners) listener();
}

shellRegistryStore.subscribe(notifyEnvChanged);
accountsStore.subscribe((now, before) => {
  if (now.accounts !== before.accounts) notifyEnvChanged();
});

const subscribeEnvVersion = (listener: () => void): (() => void) => {
  envListeners.add(listener);
  return () => envListeners.delete(listener);
};
const getEnvVersion = (): number => envVersion;

/** Rises whenever accounts or shell registry state changes, invalidating saved & neighbour caches. */
export function useNeighboursEnvVersion(): number {
  return useSyncExternalStore(subscribeEnvVersion, getEnvVersion);
}

// ── Fetch, live drive/graph watch & coalesced refresh hook ───────────────────────────────────

function logCodeOnly(source: string, raw: unknown): void {
  const code =
    typeof raw === "object" && raw !== null && "code" in raw && typeof raw.code === "string"
      ? raw.code
      : "failed";
  const reason = isCoreError(raw) ? `/${raw.reason}` : "";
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

/**
 * Watch every currently held domain's graph while the conversation stone is seen so drive/graph
 * changes invalidate in-memory neighbours even on an otherwise idle stone (B2). Optional-safe when
 * a test's Core client does not expose `watch` or `app.domains`.
 */
function watchConversationDrives(changed: () => void): () => void {
  const client = coreClient();
  if (typeof client.call !== "function" || typeof client.watch !== "function") {
    return () => {};
  }
  let live = true;
  const watches: CoreWatch[] = [];
  void client.call("app.domains", {}).then(
    (answer) => {
      if (!live || !Array.isArray(answer?.domains)) return;
      for (const target of answer.domains) {
        if (!live) break;
        const watch = client.watch("graph.watch", { target }, { onEvent: changed });
        watch.started.catch((raw: unknown) => {
          if (live) logCodeOnly("places.conversation.watch", raw);
        });
        watches.push(watch);
      }
    },
    (raw: unknown) => {
      if (live) logCodeOnly("places.conversation.domains", raw);
    },
  );
  return () => {
    live = false;
    for (const watch of watches) watch.stop();
    watches.length = 0;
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
  vm: Pick<CompanionInsideVm, "place" | "state">;
  opening: CompanionTarget | null;
  on: boolean | null;
  status: Pick<CompanionStatusVm, "connected" | "reason"> | null;
}

export interface ConversationNeighboursState {
  enriched: CompanionNeighboursVm | null;
  partial: boolean;
}

const EMPTY: ConversationNeighboursState = { enriched: null, partial: false };

interface ActiveRunner {
  identity: string;
  scheduleRefresh(): void;
}

/**
 * Read local neighbours for a seen, ready, connected, stable conversation stone on this device.
 * Never calls `companion.neighbours` for hidden stones, linked machines, unready views, pending
 * switches, or ambiguous rows.
 */
export function useConversationNeighbours({
  row,
  seen,
  vm,
  opening,
  on,
  status,
}: UseConversationNeighboursInput): ConversationNeighboursState {
  const env = useNeighboursEnvVersion();
  const eligible = isNeighboursEligible({ seen, vm, opening, on, status, row });
  const environmentId = eligible && row !== null ? row.machine.environmentId : null;
  const threadId = eligible && row !== null ? row.id : null;
  const projectKey = eligible && row !== null ? row.project.key : null;
  const updatedAtMs = eligible && row !== null ? row.updatedAtMs : null;
  const working = eligible && row !== null ? row.working : false;
  const identity =
    environmentId !== null && threadId !== null && projectKey !== null
      ? `${environmentId}\0${projectKey}\0${threadId}`
      : null;

  const [state, setState] = useState<{
    of: string;
    env: number;
    enriched: CompanionNeighboursVm | null;
    partial: boolean;
  } | null>(null);
  const runnerRef = useRef<ActiveRunner | null>(null);
  const prevRowRef = useRef<{
    identity: string;
    env: number;
    updatedAtMs: number;
    working: boolean;
  } | null>(null);

  useEffect(() => {
    if (identity === null || environmentId === null || threadId === null) {
      runnerRef.current = null;
      setState(null);
      clearPendingPulls();
      return;
    }

    clearPendingPulls();
    let live = true;
    let inFlight = false;
    let dirty = false;
    let partialNow = false;
    let lastFetchAtMs = 0;
    let coalesceTimer: ReturnType<typeof setTimeout> | null = null;
    let busyTimer: ReturnType<typeof setTimeout> | null = null;

    const clearTimers = () => {
      if (coalesceTimer !== null) {
        clearTimeout(coalesceTimer);
        coalesceTimer = null;
      }
      if (busyTimer !== null) {
        clearTimeout(busyTimer);
        busyTimer = null;
      }
    };

    const scheduleBusyRetry = (nextStep: 1 | 2, delayMs: number) => {
      if (!live || busyTimer !== null) return;
      busyTimer = setTimeout(() => {
        busyTimer = null;
        runFetch(nextStep);
      }, delayMs);
    };

    const scheduleRefresh = () => {
      if (!live) return;
      if (inFlight) {
        dirty = true;
        return;
      }
      // Keep any armed cooldown timer in place so churn during cooldown never hammers the backend.
      if (busyTimer !== null || coalesceTimer !== null) return;
      coalesceTimer = setTimeout(() => {
        coalesceTimer = null;
        runFetch(0);
      }, NEIGHBOURS_COALESCE_MS);
    };

    const runFetch = (retryStep: 0 | 1 | 2) => {
      if (!live) return;
      if (inFlight) {
        dirty = true;
        return;
      }
      inFlight = true;
      dirty = false;
      lastFetchAtMs = Date.now();
      void fetchConversationNeighbours(environmentId, threadId).then(
        (answer) => {
          inFlight = false;
          if (!live) return;
          partialNow = answer.partial;
          setPendingPulls({ environmentId, threadId }, answer.pulls);
          setState({ of: identity, env, enriched: answer, partial: answer.partial });
          if (dirty) {
            dirty = false;
            scheduleRefresh();
          }
        },
        (raw: unknown) => {
          inFlight = false;
          if (!live) return;
          if (isBusyRefusal(raw)) {
            partialNow = true;
            setState((prev) => ({
              of: identity,
              env,
              enriched: prev?.of === identity && prev.env === env ? prev.enriched : null,
              partial: true,
            }));
            if (retryStep === 0) {
              scheduleBusyRetry(1, NEIGHBOURS_BUSY_RETRY_MS);
            } else if (retryStep === 1) {
              scheduleBusyRetry(2, NEIGHBOURS_IDENTITY_RETRY_MS);
            } else if (dirty) {
              // Preserve dirty updates that arrived during the 30 s cooldown retry without tight-looping.
              dirty = false;
              scheduleBusyRetry(1, NEIGHBOURS_BUSY_RETRY_MS);
            }
            return;
          }
          logCodeOnly("places.conversation.neighbours", raw);
          if (isAuthorityLossError(raw)) {
            clearTimers();
            dirty = false;
            partialNow = false;
            clearPendingPulls();
            setState(null);
            return;
          }
          partialNow = true;
          setState((prev) => ({
            of: identity,
            env,
            enriched: prev?.of === identity && prev.env === env ? prev.enriched : null,
            partial: true,
          }));
          if (dirty) {
            dirty = false;
            scheduleRefresh();
          }
        },
      );
    };

    const unsubSessions = sessionLinksStore.subscribe((now, before) => {
      if (!live) return;
      if (now.gone !== before.gone) {
        clearPendingPulls();
        setState(null);
        scheduleRefresh();
        return;
      }
      if (now.round !== before.round) {
        scheduleRefresh();
      }
    });

    const onFocus = () => {
      if (!live || document.visibilityState === "hidden") return;
      if (partialNow || Date.now() - lastFetchAtMs >= NEIGHBOURS_RETURN_MS) {
        scheduleRefresh();
      }
    };
    window.addEventListener("focus", onFocus);

    const stopDrives = watchConversationDrives(scheduleRefresh);

    runnerRef.current = { identity, scheduleRefresh };
    runFetch(0);

    return () => {
      live = false;
      clearTimers();
      unsubSessions();
      window.removeEventListener("focus", onFocus);
      stopDrives();
      if (runnerRef.current?.identity === identity) runnerRef.current = null;
      clearPendingPulls();
    };
  }, [identity, environmentId, threadId, env]);

  useEffect(() => {
    if (identity === null || updatedAtMs === null) {
      prevRowRef.current = null;
      return;
    }
    const prev = prevRowRef.current;
    prevRowRef.current = { identity, env, updatedAtMs, working };
    if (prev === null || prev.identity !== identity || prev.env !== env) return;
    const updatedChanged = prev.updatedAtMs !== updatedAtMs;
    const runCompleted = prev.working === true && working === false;
    if (updatedChanged || runCompleted) {
      runnerRef.current?.scheduleRefresh();
    }
  }, [identity, env, updatedAtMs, working]);

  if (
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

/** Test-only: reset module-level PR confirmation registry and in-memory pull map. */
export function resetConversationNeighboursForTest(): void {
  pullConfirmHandler = null;
  pendingPulls.clear();
  notifyPullsChanged();
}
