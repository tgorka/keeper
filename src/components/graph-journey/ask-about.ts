/**
 * Shared single-flight runner and fixed-copy error handling for "Ask about this…" (story 3.4).
 *
 * Uses the shared single-flight token from `ask-gate.ts` so every entry point — including lazy
 * imports — enforces one attempt at a time. Logs allowlisted error codes/reasons only and surfaces
 * fixed refusal copy only (never prompts, native URLs, or arbitrary error text).
 */
import { logFailure } from "@/lib/failure";
import {
  ABOUT_SECTION_TITLE,
  ASK_ABOUT,
  ASK_ABOUT_FILE,
  ASK_HANDOFF_NAME,
  ASKS_WITHIN_MS,
  askAboutHint,
  canAskAbout,
  claimAskToken,
  isAskingAbout,
  nextAskActionId,
  ownsAskToken,
  releaseAskToken,
  resetAskAboutForTest,
  useCanAskAbout,
} from "./ask-gate";
import type { JourneyConversationShell, TalkSubject } from "./shell-port";

export {
  ABOUT_SECTION_TITLE,
  ASK_ABOUT,
  ASK_ABOUT_FILE,
  ASK_HANDOFF_NAME,
  ASKS_WITHIN_MS,
  askAboutHint,
  canAskAbout,
  isAskingAbout,
  resetAskAboutForTest,
  useCanAskAbout,
};

export const ASK_NOT_OPENED = "The conversation did not open.";
export const ASK_UNAVAILABLE = "Companion is not available right now.";
export const ASK_TIMED_OUT =
  "The conversation has not opened yet. Look at Companion before you ask again.";

const ALLOWED_CODES = new Set([
  "UNAVAILABLE",
  "REFUSED",
  "INVALID_ARGUMENT",
  "NOT_FOUND",
  "PERMISSION_DENIED",
  "TIMEOUT",
  "CONFLICT",
  "INTERNAL",
  "unsupported",
]);

const ALLOWED_REASONS = new Set([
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
  "asleep",
  "busy",
  "timeout",
]);

const REASON_COPY: Readonly<Record<string, string>> = {
  off: "Companion is switched off on this device.",
  unavailable: ASK_UNAVAILABLE,
  no_cli: ASK_UNAVAILABLE,
  not_running: "Companion is not running on this device.",
  not_yours: ASK_UNAVAILABLE,
  wrong_version: ASK_UNAVAILABLE,
  not_connected: "Keeper is not connected to Companion.",
  revoked: "Companion access was revoked. Connect again in Settings.",
};

const logAskFailure = logFailure("journey.askAbout");

function logAskCode(raw: unknown): void {
  const record = typeof raw === "object" && raw !== null ? (raw as Record<string, unknown>) : null;
  const code =
    record !== null && typeof record.code === "string" && ALLOWED_CODES.has(record.code)
      ? record.code
      : "failed";
  const reason =
    record !== null && typeof record.reason === "string" && ALLOWED_REASONS.has(record.reason)
      ? `/${record.reason}`
      : "";
  const err = new Error(`${code}${reason}`);
  err.stack = undefined;
  logAskFailure(err);
}

function fixedAskRefusal(raw: unknown): string {
  const reason =
    typeof raw === "object" && raw !== null && "reason" in raw
      ? (raw as { reason?: unknown }).reason
      : undefined;
  return typeof reason === "string" && reason in REASON_COPY ? REASON_COPY[reason] : ASK_NOT_OPENED;
}

export type AskSettledOutcome = "opened" | "failed" | "timed_out" | "cancelled";

export interface AskAboutOptions {
  /** Pre-claimed single-flight token (e.g. held across lazy chunk load). */
  token?: symbol;
  /** Monotonic action id scoped to this single Ask attempt. */
  actionId?: number;
  /** Aborted immediately when the caller cancels this Ask attempt. */
  signal?: AbortSignal;
  /**
   * Returns `false` if this Ask was superseded, blurred, lost focus/ownership, changed visit,
   * changed authority generation, lost target validity, or had an intervening file edit.
   */
  isCurrent?(): boolean;
  /**
   * Optional async pre-flight check (e.g. open-file leave guard + post-guard validation) run under
   * the shared single-flight token before native IPC. Returning `false` aborts without refusal.
   */
  beforeAsk?(): Promise<boolean>;
  /** Called synchronously once the adapter passes pre-IPC checks and dispatches native open. */
  onDispatched?(): void;
  /** Called once when the attempt settles so caller-scoped transition state can clean up. */
  onSettled?(outcome: AskSettledOutcome): void;
}

/**
 * Start a new draft conversation about `subject` through `conversation.ask`, guarded by one
 * shared single-flight token and a 60 s watchdog. Covers synchronous throws, `false`, rejections,
 * watchdog expiry, external cancellation, and late results after expiry.
 */
export function askAbout(
  subject: TalkSubject,
  conversation: JourneyConversationShell | undefined,
  refuse: (sentence: string) => void,
  options?: AskAboutOptions,
): boolean {
  const borrowed = options?.token;
  const mine =
    borrowed !== undefined ? (ownsAskToken(borrowed) ? borrowed : null) : claimAskToken();
  if (mine === null) return false;
  const actionId = options?.actionId ?? nextAskActionId();
  if (options?.signal?.aborted || options?.isCurrent?.() === false) {
    releaseAskToken(mine);
    options?.onSettled?.("cancelled");
    return false;
  }
  if (!canAskAbout(conversation)) {
    releaseAskToken(mine);
    options?.onSettled?.("failed");
    if (conversation?.ask !== undefined) refuse(ASK_UNAVAILABLE);
    return false;
  }
  const askFn = conversation?.ask;
  if (askFn === undefined) {
    releaseAskToken(mine);
    options?.onSettled?.("cancelled");
    return false;
  }

  const controller = new AbortController();
  let expired = false;
  let finished = false;
  let abandoned = false;
  let dispatched = false;
  let late: ReturnType<typeof setTimeout> | null = null;
  const abortDownstream = () => {
    if (!controller.signal.aborted) controller.abort();
  };
  const onExternalAbort = () => {
    if (dispatched) return;
    abandoned = true;
    abortDownstream();
    if (!finished && ownsAskToken(mine)) {
      finish("cancelled");
      conversation?.discardPendingDraft?.(actionId);
    }
  };
  options?.signal?.addEventListener("abort", onExternalAbort, { once: true });

  const finish = (outcome: AskSettledOutcome) => {
    if (finished) return;
    finished = true;
    options?.signal?.removeEventListener("abort", onExternalAbort);
    if (outcome !== "opened") abortDownstream();
    if (late !== null) {
      clearTimeout(late);
      late = null;
    }
    releaseAskToken(mine);
    options?.onSettled?.(outcome);
  };
  const markAbandoned = () => {
    abandoned = true;
    abortDownstream();
  };
  const checkCurrent = () => {
    const ok =
      !expired &&
      !finished &&
      !abandoned &&
      !controller.signal.aborted &&
      options?.signal?.aborted !== true &&
      ownsAskToken(mine) &&
      options?.isCurrent?.() !== false;
    if (!ok) markAbandoned();
    return ok;
  };
  const fail = (raw: unknown) => {
    const active = !expired && !finished && ownsAskToken(mine);
    const stillCurrent = active && !abandoned && !controller.signal.aborted && checkCurrent();
    finish(stillCurrent ? "failed" : "cancelled");
    if (!active) return;
    conversation?.discardPendingDraft?.(actionId);
    logAskCode(raw);
    if (stillCurrent) refuse(fixedAskRefusal(raw));
  };

  const invokeAsk = () => {
    if (!checkCurrent()) {
      finish("cancelled");
      return;
    }
    if (!canAskAbout(conversation)) {
      finish("failed");
      refuse(ASK_UNAVAILABLE);
      return;
    }
    late = setTimeout(() => {
      if (finished || !ownsAskToken(mine)) return;
      expired = true;
      abortDownstream();
      finish("timed_out");
      conversation?.discardPendingDraft?.(actionId);
      refuse(ASK_TIMED_OUT);
    }, ASKS_WITHIN_MS);
    let promise: Promise<boolean>;
    try {
      promise = Promise.resolve(
        askFn(subject, {
          actionId,
          isCurrent: checkCurrent,
          signal: controller.signal,
          onAbandoned: markAbandoned,
          onDispatched: () => {
            dispatched = true;
            options?.onDispatched?.();
          },
        }),
      );
    } catch (raw: unknown) {
      fail(raw);
      return;
    }
    promise.then((opened) => {
      const active = !expired && !finished && ownsAskToken(mine);
      if (!active) {
        finish("cancelled");
        return;
      }
      if (opened) {
        finish("opened");
        return;
      }
      const stillCurrent = !abandoned && !controller.signal.aborted && checkCurrent();
      finish(stillCurrent ? "failed" : "cancelled");
      conversation?.discardPendingDraft?.(actionId);
      if (stillCurrent) refuse(ASK_NOT_OPENED);
    }, fail);
  };

  if (options?.beforeAsk === undefined) {
    invokeAsk();
    return true;
  }
  let guard: Promise<boolean>;
  try {
    guard = Promise.resolve(options.beforeAsk());
  } catch (raw: unknown) {
    fail(raw);
    return true;
  }
  guard.then((allowed) => {
    if (!checkCurrent() || !allowed) {
      finish("cancelled");
      return;
    }
    invokeAsk();
  }, fail);
  return true;
}
