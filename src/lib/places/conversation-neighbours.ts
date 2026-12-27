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
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type { CompanionNeighboursVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { accountsStore } from "@/lib/stores/accounts";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

export type { CompanionNeighboursVm };
export type NeighbourNodeVm = CompanionNeighboursVm["nodes"][number];
export type NeighbourPullVm = CompanionNeighboursVm["pulls"][number];

/** Coalesce rapid `updatedAtMs` / run-completion churn into one trailing refresh while seen. */
export const NEIGHBOURS_COALESCE_MS = 250;
/** Trailing retry delay after a `neighbours_busy` cooldown refusal while still seen. */
export const NEIGHBOURS_BUSY_RETRY_MS = 5_000;

/** One validated pull request held in memory for the currently visible local conversation. */
export interface PendingPull {
  readonly linkId: string;
  readonly environmentId: string;
  readonly threadId: string;
  readonly repository: string;
  readonly number: number;
  readonly url: string;
}

const SLUG_OWNER = /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/;
const SLUG_REPO = /^[A-Za-z0-9._-]{1,100}$/;
const ONLY_DOTS = /^\.+$/;

/** Stable link id for a GitHub pull request, independent of bank order. */
export const pullLinkId = (repository: string, number: number): string =>
  `pr:${repository.toLowerCase()}#${number}`;

/**
 * Reconstruct and verify the exact canonical GitHub pull request address, or `null` when invalid.
 * Accepts only an ASCII `owner/repo` slug and a positive safe integer, rejecting dot segments,
 * credentials, ports, extra path segments, escapes, queries, fragments, controls and other hosts.
 */
export function canonicalGitHubPullUrl(repository: string, number: number): string | null {
  if (typeof number !== "number" || !Number.isSafeInteger(number) || number < 1) return null;
  if (typeof repository !== "string" || repository.length === 0 || repository.length > 201) {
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
    ONLY_DOTS.test(owner) ||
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

// ── Fetch & coalesced refresh hook ───────────────────────────────────────────────────────────

function logCodeOnly(raw: unknown): void {
  const code =
    typeof raw === "object" && raw !== null && "code" in raw && typeof raw.code === "string"
      ? raw.code
      : "failed";
  const reason = isCoreError(raw) ? `/${raw.reason}` : "";
  logFailure("places.conversation.neighbours")(new Error(`${code}${reason}`));
}

function isBusyRefusal(raw: unknown): boolean {
  return isCoreError(raw) && raw.code === "REFUSED" && raw.reason === "neighbours_busy";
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
  /** Inside view is ready (`vm.place === "inside" && vm.state !== "none"`). */
  ready: boolean;
  access: boolean;
  /** False when the companion server is explicitly disconnected (`status.connected === false`). */
  connected: boolean;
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
 * Read local neighbours for a seen, ready, accessible conversation stone on this device.
 * Never calls `companion.neighbours` for hidden stones, linked machines, or ambiguous rows.
 */
export function useConversationNeighbours({
  row,
  seen,
  ready,
  access,
  connected,
}: UseConversationNeighboursInput): ConversationNeighboursState {
  const env = useSyncExternalStore(subscribeEnvVersion, getEnvVersion);
  const eligible =
    seen &&
    ready &&
    access &&
    connected &&
    row !== null &&
    row.machine.here === true &&
    row.machine.environmentId.trim() !== "";
  const environmentId = eligible ? row.machine.environmentId : null;
  const threadId = eligible ? row.id : null;
  const projectKey = eligible ? row.project.key : null;
  const updatedAtMs = eligible ? row.updatedAtMs : null;
  const working = eligible ? row.working : false;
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
  const prevRowRef = useRef<{ identity: string; updatedAtMs: number; working: boolean } | null>(
    null,
  );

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
    let busyRetried = false;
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

    const scheduleRefresh = () => {
      if (!live) return;
      busyRetried = false;
      if (busyTimer !== null) {
        clearTimeout(busyTimer);
        busyTimer = null;
      }
      if (inFlight) {
        dirty = true;
        return;
      }
      if (coalesceTimer !== null) return;
      coalesceTimer = setTimeout(() => {
        coalesceTimer = null;
        runFetch(false);
      }, NEIGHBOURS_COALESCE_MS);
    };

    const runFetch = (isBusyRetry: boolean) => {
      if (!live) return;
      if (inFlight) {
        dirty = true;
        return;
      }
      inFlight = true;
      dirty = false;
      void fetchConversationNeighbours(environmentId, threadId).then(
        (answer) => {
          inFlight = false;
          if (!live) return;
          busyRetried = false;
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
            setState((prev) => ({
              of: identity,
              env,
              enriched: prev?.of === identity && prev.env === env ? prev.enriched : null,
              partial: true,
            }));
            if (!isBusyRetry && !busyRetried && busyTimer === null) {
              busyRetried = true;
              busyTimer = setTimeout(() => {
                busyTimer = null;
                runFetch(true);
              }, NEIGHBOURS_BUSY_RETRY_MS);
            }
            return;
          }
          logCodeOnly(raw);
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

    runnerRef.current = { identity, scheduleRefresh };
    runFetch(false);

    return () => {
      live = false;
      clearTimers();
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
    prevRowRef.current = { identity, updatedAtMs, working };
    if (prev === null || prev.identity !== identity) return;
    const updatedChanged = prev.updatedAtMs !== updatedAtMs;
    const runCompleted = prev.working === true && working === false;
    if (updatedChanged || runCompleted) {
      runnerRef.current?.scheduleRefresh();
    }
  }, [identity, updatedAtMs, working]);

  if (identity === null || state === null || state.of !== identity || state.env !== env) {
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
