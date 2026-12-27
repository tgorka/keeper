/**
 * Lazy desktop Inspector subsection: "Conversations about this" (story 3.4, A3-REQ-06).
 *
 * Loaded only on desktop main windows when the Inspector is expanded in read mode via
 * `JourneyConversationShell.aboutSection`. Makes zero T3 requests on open; queries the bounded
 * `companion.about_node` operation, enriches matching saved triples from already-visible fresh
 * companion listings, synchronously masks previous rows on any invalidation, and revalidates the
 * exact tuple, relation, and destination on every press before opening.
 */
import "./node-conversations.css";
import { FileText } from "lucide-react";
import {
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { AboutSectionProps } from "@/components/graph-journey/shell-port";
import { isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import {
  useCompanionConnectionEpoch,
  useLocalObservationRevision,
  useNeighboursEnvVersion,
} from "@/lib/places/conversation-neighbours";
import {
  type AboutNodeVm,
  canOpenVerifiedLiveRow,
  fetchAboutNode,
  type PreparedAboutRow,
  prepareAboutRows,
  readAboutCompanionSnapshot,
} from "@/lib/places/node-about";
import { companionLocalEnvironment, companionStore, useCompanion } from "@/lib/stores/companion";
import {
  afterKeysReleased as defaultAfterKeysReleased,
  openCompanion,
} from "@/lib/stores/companion-inside";
import { liveStateWords, StateSign, stateWords } from "./state-sign";

/** Minimum cooldown window between `companion.about_node` starts (250 ms). */
export const ABOUT_COOLDOWN_MS = 250;
/** Single automatic trailing retry delay on `REFUSED / neighbours_busy` while visible (300 ms). */
export const ABOUT_BUSY_RETRY_MS = 300;
/** Coalesce rapid same-target invalidations into one trailing read. */
export const ABOUT_COALESCE_MS = 250;

export const ABOUT_EMPTY_TITLE = "No linked conversations found.";
export const ABOUT_EMPTY_LIMITS =
  "Includes saved links and conversations checked on this device. Older copies may have no recorded link.";
export const ABOUT_DISCONNECTED_NOTE = "Showing saved links only.";
export const ABOUT_PARTIAL_NOTE = "Some conversations could not be checked.";
export const ABOUT_OFF_NOTE = "Companion is switched off on this device.";
export const ABOUT_STALE_REFUSAL = "This conversation changed or is no longer linked here.";
export const ABOUT_VERIFY_REFUSAL = "This conversation could not be verified just now.";
export const ABOUT_OPEN_REFUSAL = "The conversation did not open.";

const ALLOWED_CODES: ReadonlySet<string> = new Set([
  "INVALID_ARGUMENT",
  "NOT_FOUND",
  "UNAVAILABLE",
  "REFUSED",
  "TIMEOUT",
  "CONFLICT",
  "INTERNAL",
  "CANCELLED",
  "PERMISSION_DENIED",
]);

const ALLOWED_REASONS: ReadonlySet<string> = new Set([
  "server",
  "domain",
  "nodeId",
  "about_node_unavailable",
  "about_timeout",
  "neighbours_busy",
  "unavailable",
  "off",
  "no_cli",
  "not_running",
  "not_yours",
  "wrong_version",
  "not_connected",
  "revoked",
  "no_consent",
  "readers_changed",
  "zone_not_kept",
  "disk",
  "stopped",
  "signed_out",
  "wrong_protocol",
  "unreachable",
]);

function logAboutCode(source: string, raw: unknown): void {
  const code =
    typeof raw === "object" &&
    raw !== null &&
    "code" in raw &&
    typeof raw.code === "string" &&
    ALLOWED_CODES.has(raw.code)
      ? raw.code
      : "failed";
  const reason =
    isCoreError(raw) && ALLOWED_REASONS.has(raw.reason)
      ? `/${raw.reason}`
      : typeof raw === "object" &&
          raw !== null &&
          "reason" in raw &&
          typeof raw.reason === "string" &&
          ALLOWED_REASONS.has(raw.reason)
        ? `/${raw.reason}`
        : "";
  logFailure(source)(new Error(`${code}${reason}`));
}

const isBusyError = (raw: unknown): boolean =>
  isCoreError(raw) && raw.code === "REFUSED" && raw.reason === "neighbours_busy";

const isOffError = (raw: unknown): boolean =>
  isCoreError(raw) && raw.code === "UNAVAILABLE" && raw.reason === "off";

function relationWord(relation: PreparedAboutRow["relation"]): string {
  return relation === "about" ? "About this" : "Links here";
}

function findByDataset(
  root: HTMLElement,
  selector: string,
  attr: "aboutRow" | "aboutSaved",
  expected: string,
): HTMLElement | null {
  for (const el of root.querySelectorAll<HTMLElement>(selector)) {
    if (el.dataset[attr] === expected) return el;
  }
  return null;
}

interface LoadedState {
  readonly key: string;
  readonly kind: "ready" | "partial_error" | "off";
  readonly vm: AboutNodeVm | null;
  readonly rows: readonly PreparedAboutRow[];
  readonly partial: boolean;
  readonly disconnected: boolean;
}

export function NodeConversations({
  target,
  graphTick,
  drivesRevision,
  onOpenSavedNode,
  onRefuse,
  onBeforeOpen,
  openAboutRow,
  afterKeysReleased,
  focusHeadingToken,
}: AboutSectionProps) {
  const headingId = useId();
  const sectionRef = useRef<HTMLElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const mountedRef = useRef(true);
  const generationRef = useRef(0);
  const lastQueryStartedAtMsRef = useRef(0);
  const prevTargetKeyRef = useRef<string | null>(null);
  const prevRetryTickRef = useRef(0);
  const activatingRef = useRef<string | null>(null);
  const activationCancelRef = useRef<(() => void) | null>(null);

  // Focus preservation tracking across reorders & disappearances (survives synchronous mask while reloading).
  const focusedRef = useRef<{ key: string; kind: "row" | "saved" } | null>(null);
  const pendingRestoreRef = useRef<{ key: string; kind: "row" | "saved" } | null>(null);

  const on = useCompanion((s) => s.on);
  const status = useCompanion((s) => s.status);
  const active = useCompanion((s) => s.active);
  const otherShelf = useCompanion((s) => s.other?.shelf ?? null);
  const otherPage = useCompanion((s) => s.other?.page ?? null);
  const connectionEpoch = useCompanionConnectionEpoch();
  const envVersion = useNeighboursEnvVersion();
  const localObservationRev = useLocalObservationRevision();

  const [visibilityTick, setVisibilityTick] = useState(0);
  const [retryTick, setRetryTick] = useState(0);
  const [loaded, setLoaded] = useState<LoadedState | null>(null);
  const [activatingKey, setActivatingKey] = useState<string | null>(null);
  const [inlineRefusal, setInlineRefusal] = useState<{ key: string; text: string } | null>(null);

  const isOff = on === false || status?.enabled === false || status?.reason === "off";
  const isDisconnected = !isOff && status !== null && !status.connected;
  const activeRevision = active?.revision ?? null;
  const otherRevision = otherPage?.revision ?? null;
  const activeDrivesRevision = active?.drivesRevision ?? null;
  const otherDrivesRevision = otherPage?.drivesRevision ?? null;
  const targetKey = `${target.server}\0${target.domain}\0${target.nodeId}`;

  const requestKey = useMemo(
    () =>
      JSON.stringify([
        target.server,
        target.domain,
        target.nodeId,
        connectionEpoch,
        envVersion,
        graphTick ?? 0,
        activeRevision,
        otherShelf,
        otherRevision,
        activeDrivesRevision,
        otherDrivesRevision,
        drivesRevision ?? null,
        localObservationRev,
        visibilityTick,
        retryTick,
      ]),
    [
      target.server,
      target.domain,
      target.nodeId,
      connectionEpoch,
      envVersion,
      graphTick,
      activeRevision,
      otherShelf,
      otherRevision,
      activeDrivesRevision,
      otherDrivesRevision,
      drivesRevision,
      localObservationRev,
      visibilityTick,
      retryTick,
    ],
  );

  // Track mount lifetime.
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      generationRef.current += 1;
      activationCancelRef.current?.();
      activationCancelRef.current = null;
      activatingRef.current = null;
    };
  }, []);

  // Revalidate on visibility return while mounted.
  useEffect(() => {
    if (typeof document === "undefined" || typeof window === "undefined") return;
    let wasHidden = document.visibilityState === "hidden";
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        wasHidden = true;
      } else if (wasHidden) {
        wasHidden = false;
        setVisibilityTick((n) => n + 1);
      }
    };
    const onFocus = () => {
      if (document.visibilityState !== "hidden") {
        setVisibilityTick((n) => n + 1);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("focus", onFocus);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onFocus);
    };
  }, []);

  // Focus heading when activated directly from the collapsed Inspector fact.
  const prevFocusTokenRef = useRef(0);
  useEffect(() => {
    if (
      focusHeadingToken !== undefined &&
      focusHeadingToken > 0 &&
      focusHeadingToken !== prevFocusTokenRef.current
    ) {
      prevFocusTokenRef.current = focusHeadingToken;
      headingRef.current?.focus({ preventScroll: true });
    }
  }, [focusHeadingToken]);

  // Bounded query effect: cancels timers and drops late responses on every key change.
  useEffect(() => {
    generationRef.current += 1;
    const gen = generationRef.current;
    activationCancelRef.current?.();
    activationCancelRef.current = null;
    activatingRef.current = null;
    setActivatingKey(null);
    setInlineRefusal(null);

    const isNewTarget = prevTargetKeyRef.current !== targetKey;
    const isManualRetry = prevRetryTickRef.current !== retryTick;
    prevTargetKeyRef.current = targetKey;
    prevRetryTickRef.current = retryTick;

    if (isOff) {
      setLoaded({
        key: requestKey,
        kind: "off",
        vm: null,
        rows: [],
        partial: false,
        disconnected: false,
      });
      return;
    }

    let coalesceTimer: ReturnType<typeof setTimeout> | null = null;
    let busyTimer: ReturnType<typeof setTimeout> | null = null;
    let cancelled = false;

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

    const runQuery = (retriedBusy: boolean) => {
      if (cancelled || !mountedRef.current || gen !== generationRef.current) return;
      lastQueryStartedAtMsRef.current = Date.now();
      void fetchAboutNode({
        server: target.server,
        domain: target.domain,
        nodeId: target.nodeId,
      }).then(
        (vm) => {
          if (cancelled || !mountedRef.current || gen !== generationRef.current) return;
          const storeNow = companionStore.getState();
          const snap = readAboutCompanionSnapshot(storeNow, companionLocalEnvironment());
          if (!snap.enabled) {
            setLoaded({
              key: requestKey,
              kind: "off",
              vm: null,
              rows: [],
              partial: false,
              disconnected: false,
            });
            return;
          }
          const prepared = prepareAboutRows(vm.rows, vm.partial, snap);
          setLoaded({
            key: requestKey,
            kind: "ready",
            vm,
            rows: prepared.rows,
            partial: prepared.partial,
            disconnected: !snap.connected,
          });
        },
        (raw: unknown) => {
          if (cancelled || !mountedRef.current || gen !== generationRef.current) return;
          if (isOffError(raw)) {
            setLoaded({
              key: requestKey,
              kind: "off",
              vm: null,
              rows: [],
              partial: false,
              disconnected: false,
            });
            return;
          }
          if (isBusyError(raw) && !retriedBusy) {
            busyTimer = setTimeout(() => {
              busyTimer = null;
              runQuery(true);
            }, ABOUT_BUSY_RETRY_MS);
            return;
          }
          logAboutCode("journey.aboutNode", raw);
          const storeNow = companionStore.getState();
          const snap = readAboutCompanionSnapshot(storeNow, companionLocalEnvironment());
          setLoaded({
            key: requestKey,
            kind: "partial_error",
            vm: null,
            rows: [],
            partial: true,
            disconnected: snap.enabled && !snap.connected,
          });
        },
      );
    };

    if (isNewTarget || isManualRetry) {
      runQuery(false);
    } else {
      coalesceTimer = setTimeout(() => {
        coalesceTimer = null;
        runQuery(false);
      }, ABOUT_COALESCE_MS);
    }

    return () => {
      cancelled = true;
      clearTimers();
    };
  }, [requestKey, targetKey, target.server, target.domain, target.nodeId, isOff, retryTick]);

  // Synchronous masking: previous rows and actions disappear on the exact render an invalidation occurs.
  const current = !isOff && loaded !== null && loaded.key === requestKey ? loaded : null;
  const rows = current !== null && current.kind === "ready" ? current.rows : [];
  const showDisconnected = !isOff && (current !== null ? current.disconnected : isDisconnected);
  const refusal =
    inlineRefusal !== null && inlineRefusal.key === requestKey ? inlineRefusal.text : null;

  // Preserve focused row identity across reorders (including across synchronous mask while loading);
  // if the focused row is absent once settled, keep focus on the section heading.
  // Never move focus on background updates when focus was outside the list.
  const rowKeysSignature = rows.map((r) => `${r.key}:${r.savedNodeId !== null ? 1 : 0}`).join("\n");
  // biome-ignore lint/correctness/useExhaustiveDependencies: tracks row order/presence and loading transitions.
  useLayoutEffect(() => {
    const section = sectionRef.current;
    if (section === null) return;
    const activeEl = document.activeElement;
    const stillInside = activeEl !== null && section.contains(activeEl);
    const detachedToBody = activeEl === null || activeEl === document.body;

    // While masked/loading, hold focus on the heading and remember which row to restore on settle.
    if (!isOff && current === null) {
      const tracked = focusedRef.current;
      if (tracked !== null && (stillInside || detachedToBody)) {
        pendingRestoreRef.current = tracked;
        focusedRef.current = null;
        headingRef.current?.focus({ preventScroll: true });
      }
      return;
    }

    const candidate = focusedRef.current ?? pendingRestoreRef.current;
    if (candidate === null) return;
    if (!stillInside && !detachedToBody) {
      focusedRef.current = null;
      pendingRestoreRef.current = null;
      return;
    }
    if (candidate.kind === "saved") {
      const savedBtn = findByDataset(section, "[data-about-saved]", "aboutSaved", candidate.key);
      if (savedBtn !== null) {
        pendingRestoreRef.current = null;
        focusedRef.current = candidate;
        if (document.activeElement !== savedBtn) savedBtn.focus({ preventScroll: true });
        return;
      }
    }
    const primaryBtn = findByDataset(section, "[data-about-row]", "aboutRow", candidate.key);
    if (primaryBtn !== null) {
      pendingRestoreRef.current = null;
      focusedRef.current = { key: candidate.key, kind: "row" };
      if (document.activeElement !== primaryBtn) primaryBtn.focus({ preventScroll: true });
      return;
    }
    // Focused row genuinely disappeared: leave focus on the section heading.
    focusedRef.current = null;
    pendingRestoreRef.current = null;
    if (document.activeElement !== headingRef.current) {
      headingRef.current?.focus({ preventScroll: true });
    }
  }, [rowKeysSignature, requestKey, current, isOff]);

  const reportRefusal = useCallback(
    (sentence: string, forKey: string) => {
      setInlineRefusal({ key: forKey, text: sentence });
      onRefuse(sentence);
    },
    [onRefuse],
  );

  const waitCooldown = useCallback((gen: number): Promise<boolean> => {
    const remaining = ABOUT_COOLDOWN_MS - (Date.now() - lastQueryStartedAtMsRef.current);
    if (remaining <= 0) return Promise.resolve(true);
    return new Promise<boolean>((resolve) => {
      let settled = false;
      const done = (ok: boolean) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (activationCancelRef.current === cancel) activationCancelRef.current = null;
        resolve(ok);
      };
      const cancel = () => done(false);
      activationCancelRef.current = cancel;
      const timer = setTimeout(() => {
        done(mountedRef.current && gen === generationRef.current);
      }, remaining);
    });
  }, []);

  const waitKeysReleased = useCallback(
    (gen: number): Promise<boolean> => {
      const waiter = afterKeysReleased ?? defaultAfterKeysReleased;
      return new Promise<boolean>((resolve) => {
        let settled = false;
        let cancelWait = () => {};
        const done = (ok: boolean) => {
          if (settled) return;
          settled = true;
          if (typeof window !== "undefined") window.removeEventListener("blur", onBlur);
          cancelWait();
          if (activationCancelRef.current === cancel) activationCancelRef.current = null;
          resolve(ok && mountedRef.current && gen === generationRef.current);
        };
        const onBlur = () => done(false);
        const cancel = () => done(false);
        activationCancelRef.current = cancel;
        if (typeof window !== "undefined") window.addEventListener("blur", onBlur);
        cancelWait = waiter(() => done(true));
      });
    },
    [afterKeysReleased],
  );

  const activate = useCallback(
    async (row: PreparedAboutRow, destination: "live" | "saved", keyboard: boolean) => {
      if (activatingRef.current !== null) return;
      const gen = generationRef.current;
      const capturedKey = requestKey;
      const capturedTarget = target;
      const actId = `${row.key}:${destination}`;
      activatingRef.current = actId;
      setActivatingKey(actId);
      setInlineRefusal(null);

      const stillCurrent = () => mountedRef.current && gen === generationRef.current;
      const finish = () => {
        if (activatingRef.current === actId) {
          activatingRef.current = null;
          if (mountedRef.current) setActivatingKey(null);
        }
      };

      try {
        const cooled = await waitCooldown(gen);
        if (!cooled || !stillCurrent()) return;

        lastQueryStartedAtMsRef.current = Date.now();
        let freshVm: AboutNodeVm;
        try {
          freshVm = await fetchAboutNode({
            server: capturedTarget.server,
            domain: capturedTarget.domain,
            nodeId: capturedTarget.nodeId,
          });
        } catch (raw: unknown) {
          if (!stillCurrent()) return;
          logAboutCode("journey.aboutNode.activate", raw);
          reportRefusal(ABOUT_VERIFY_REFUSAL, capturedKey);
          return;
        }
        if (!stillCurrent()) return;

        const storeNow = companionStore.getState();
        const snap = readAboutCompanionSnapshot(storeNow, companionLocalEnvironment());
        if (!snap.enabled) {
          setLoaded({
            key: capturedKey,
            kind: "off",
            vm: null,
            rows: [],
            partial: false,
            disconnected: false,
          });
          reportRefusal(ABOUT_OFF_NOTE, capturedKey);
          return;
        }
        const prepared = prepareAboutRows(freshVm.rows, freshVm.partial, snap);
        const matched = prepared.rows.find(
          (one) =>
            one.environmentId === row.environmentId &&
            one.projectId === row.projectId &&
            one.threadId === row.threadId &&
            one.relation === row.relation,
        );

        const destinationMatches =
          matched !== undefined &&
          (destination === "live"
            ? matched.live !== null && matched.isLinked === row.isLinked
            : row.savedNodeId !== null && matched.savedNodeId === row.savedNodeId);

        if (!destinationMatches || matched === undefined) {
          setLoaded({
            key: capturedKey,
            kind: "ready",
            vm: freshVm,
            rows: prepared.rows,
            partial: prepared.partial,
            disconnected: !snap.connected,
          });
          reportRefusal(ABOUT_STALE_REFUSAL, capturedKey);
          return;
        }

        if (destination === "live") {
          if (
            !canOpenVerifiedLiveRow(matched, companionStore.getState(), companionLocalEnvironment())
          ) {
            setLoaded({
              key: capturedKey,
              kind: "ready",
              vm: freshVm,
              rows: prepared.rows,
              partial: prepared.partial,
              disconnected: !snap.connected,
            });
            reportRefusal(ABOUT_STALE_REFUSAL, capturedKey);
            return;
          }

          if (onBeforeOpen !== undefined) {
            const allowed = await onBeforeOpen({ keyboard });
            if (!allowed || !stillCurrent()) return;
          } else if (keyboard) {
            const released = await waitKeysReleased(gen);
            if (!released || !stillCurrent()) return;
          }

          // Final immediate membership & linked-access check right before opening T3.
          if (
            !canOpenVerifiedLiveRow(matched, companionStore.getState(), companionLocalEnvironment())
          ) {
            reportRefusal(ABOUT_STALE_REFUSAL, capturedKey);
            return;
          }

          const opener =
            openAboutRow ??
            (({ environmentId, threadId }: { environmentId: string; threadId: string }) =>
              openCompanion({ threadId, environmentId }, { enters: false }));
          try {
            const opened = await opener({
              environmentId: matched.environmentId,
              threadId: matched.threadId,
            });
            if (!stillCurrent()) return;
            if (!opened) reportRefusal(ABOUT_OPEN_REFUSAL, capturedKey);
          } catch (raw: unknown) {
            if (!stillCurrent()) return;
            logAboutCode("journey.aboutNode.open", raw);
            reportRefusal(ABOUT_OPEN_REFUSAL, capturedKey);
          }
          return;
        }

        // Verified saved-only row or "Open saved copy".
        if (keyboard) {
          const released = await waitKeysReleased(gen);
          if (!released || !stillCurrent()) return;
        }
        if (matched.savedNodeId === null) {
          reportRefusal(ABOUT_STALE_REFUSAL, capturedKey);
          return;
        }
        try {
          await onOpenSavedNode({
            server: capturedTarget.server,
            domain: capturedTarget.domain,
            nodeId: matched.savedNodeId,
          });
        } catch (raw: unknown) {
          if (!stillCurrent()) return;
          logAboutCode("journey.aboutNode.openSaved", raw);
          reportRefusal(ABOUT_VERIFY_REFUSAL, capturedKey);
        }
      } finally {
        finish();
      }
    },
    [
      requestKey,
      target,
      waitCooldown,
      waitKeysReleased,
      onBeforeOpen,
      openAboutRow,
      onOpenSavedNode,
      reportRefusal,
    ],
  );

  const onListKeyDown = useCallback((event: KeyboardEvent<HTMLUListElement>) => {
    const { key, ctrlKey, metaKey, altKey } = event;
    if (ctrlKey || metaKey || altKey || event.nativeEvent.isComposing) return;
    if (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End") return;
    const list = event.currentTarget;
    const primaries = [...list.querySelectorAll<HTMLButtonElement>("button[data-about-row]")];
    if (primaries.length === 0) return;
    const activeEl = document.activeElement as HTMLElement | null;
    const owningItem = activeEl?.closest("li");
    const ownPrimary =
      owningItem?.querySelector<HTMLButtonElement>("button[data-about-row]") ?? null;
    const index = ownPrimary === null ? -1 : primaries.indexOf(ownPrimary);
    let nextIndex: number;
    if (key === "Home") nextIndex = 0;
    else if (key === "End") nextIndex = primaries.length - 1;
    else if (key === "ArrowDown")
      nextIndex = index < 0 ? 0 : Math.min(primaries.length - 1, index + 1);
    else nextIndex = index < 0 ? primaries.length - 1 : Math.max(0, index - 1);
    event.preventDefault();
    event.stopPropagation();
    primaries[nextIndex]?.focus();
  }, []);

  const now = Date.now();
  const isLoading = !isOff && current === null;
  const isPartial = current?.partial === true;
  const isEmptyConfirmed = current?.kind === "ready" && rows.length === 0 && !isPartial;
  const isOffView = isOff || current?.kind === "off";

  return (
    <section
      ref={sectionRef}
      className="journey-water-subsec node-conv"
      aria-labelledby={headingId}
      data-testid="node-conversations"
      onBlur={(event) => {
        const next = event.relatedTarget as Node | null;
        if (next !== null && sectionRef.current?.contains(next)) return;
        if (next !== null) {
          focusedRef.current = null;
          pendingRestoreRef.current = null;
        }
      }}
    >
      <div className="journey-water-subsec-head node-conv-head">
        <h4
          id={headingId}
          ref={headingRef}
          tabIndex={-1}
          className="node-conv-heading"
          data-testid="node-conversations-heading"
        >
          Conversations about this
          {rows.length > 0 && <span className="journey-count node-conv-count">{rows.length}</span>}
        </h4>
      </div>

      {isOffView && (
        <p className="node-conv-note" role="status" aria-live="polite">
          {ABOUT_OFF_NOTE}
        </p>
      )}

      {!isOffView && showDisconnected && (
        <p className="node-conv-note" role="status" aria-live="polite">
          {ABOUT_DISCONNECTED_NOTE}
        </p>
      )}

      {isLoading && (
        <p className="node-conv-note" role="status" aria-live="polite">
          Checking linked conversations…
        </p>
      )}

      {rows.length > 0 && (
        <ul
          className="node-conv-list"
          aria-label="Conversations about this"
          onKeyDown={onListKeyDown}
        >
          {rows.map((row) => {
            const isLive = row.live !== null;
            const liveWords =
              row.live === null
                ? null
                : row.listedRow !== null
                  ? stateWords(row.listedRow, now)
                  : liveStateWords(row.live);
            const relLabel = relationWord(row.relation);
            const hasSaved = row.savedNodeId !== null;
            const busy = activatingKey !== null;
            return (
              <li key={row.key} className="node-conv-item">
                <button
                  type="button"
                  className="node-conv-row"
                  data-about-row={row.key}
                  disabled={busy}
                  aria-busy={
                    activatingKey === `${row.key}:${isLive ? "live" : "saved"}` || undefined
                  }
                  onFocus={() => {
                    focusedRef.current = { key: row.key, kind: "row" };
                  }}
                  onClick={(event) => {
                    void activate(row, isLive ? "live" : "saved", event.detail === 0);
                  }}
                >
                  {row.live !== null ? (
                    <StateSign row={row.live} />
                  ) : (
                    <FileText
                      aria-hidden="true"
                      className="size-3.5 shrink-0 text-muted-foreground"
                    />
                  )}
                  <span className="node-conv-body">
                    <bdi className="node-conv-title node-conv-isolate" dir="auto">
                      {row.title}
                    </bdi>
                    <span className="node-conv-meta">
                      <span className="node-conv-tag">{relLabel}</span>
                      {liveWords !== null && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span className="node-conv-tag">{liveWords}</span>
                        </>
                      )}
                      {hasSaved && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span className="node-conv-tag">Saved</span>
                        </>
                      )}
                      {row.machineLabel !== null && (
                        <>
                          <span aria-hidden="true">·</span>
                          {row.machineUntrusted ? (
                            <bdi className="node-conv-machine node-conv-isolate" dir="auto">
                              {row.machineLabel}
                            </bdi>
                          ) : (
                            <span className="node-conv-tag">{row.machineLabel}</span>
                          )}
                        </>
                      )}
                    </span>
                  </span>
                </button>
                {isLive && hasSaved && (
                  <button
                    type="button"
                    className="node-conv-saved-btn"
                    data-about-saved={row.key}
                    disabled={busy}
                    aria-label={`Open saved copy of ${row.title}`}
                    aria-busy={activatingKey === `${row.key}:saved` || undefined}
                    onFocus={() => {
                      focusedRef.current = { key: row.key, kind: "saved" };
                    }}
                    onClick={(event) => {
                      void activate(row, "saved", event.detail === 0);
                    }}
                  >
                    <FileText aria-hidden="true" className="size-3.5 shrink-0" />
                    Open saved copy
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}

      {isEmptyConfirmed && (
        <div className="node-conv-empty" role="status" aria-live="polite">
          <p className="node-conv-empty-title">{ABOUT_EMPTY_TITLE}</p>
          <p className="node-conv-note">{ABOUT_EMPTY_LIMITS}</p>
        </div>
      )}

      {!isOffView && isPartial && (
        <div className="node-conv-status-bar">
          <p className="node-conv-note" role="status" aria-live="polite">
            {ABOUT_PARTIAL_NOTE}
          </p>
          <button
            type="button"
            className="node-conv-retry"
            onClick={() => setRetryTick((n) => n + 1)}
          >
            Retry
          </button>
        </div>
      )}

      {refusal !== null && (
        <p
          className="node-conv-refusal"
          role="status"
          aria-live="polite"
          data-testid="node-conversations-refusal"
        >
          {refusal}
        </p>
      )}
    </section>
  );
}
