/**
 * Shared single-flight runner and fixed-copy error handling for "Ask about this…" (story 3.4, A3-REQ-05).
 *
 * Uses the shared single-flight token from `ask-gate.ts` so every entry point — including lazy
 * imports — enforces one attempt at a time. Logs allowlisted error codes/reasons only and surfaces
 * fixed refusal copy only (never prompts, native URLs, or arbitrary error text).
 */
import { logFailure } from "@/lib/failure";
import {
  ASK_ABOUT,
  ASK_ABOUT_FILE,
  ASKS_WITHIN_MS,
  askAboutHint,
  canAskAbout,
  claimAskToken,
  isAskingAbout,
  ownsAskToken,
  releaseAskToken,
  resetAskAboutForTest,
  useCanAskAbout,
} from "./ask-gate";
import type { JourneyConversationShell, TalkSubject } from "./shell-port";

export {
  ASK_ABOUT,
  ASK_ABOUT_FILE,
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
  logAskFailure(new Error(`${code}${reason}`));
}

function fixedAskRefusal(raw: unknown): string {
  const reason =
    typeof raw === "object" && raw !== null && "reason" in raw
      ? (raw as { reason?: unknown }).reason
      : undefined;
  return typeof reason === "string" && reason in REASON_COPY ? REASON_COPY[reason] : ASK_NOT_OPENED;
}

export interface AskAboutOptions {
  /** Pre-claimed single-flight token (e.g. held across lazy chunk load). */
  token?: symbol;
  /**
   * Optional async pre-flight check (e.g. open-file leave guard + post-guard validation) run under
   * the shared single-flight token before native IPC. Returning `false` aborts without refusal.
   */
  beforeAsk?(): Promise<boolean>;
}

/**
 * Start a new draft conversation about `subject` through `conversation.ask`, guarded by one
 * shared single-flight token and a 60 s watchdog. Covers synchronous throws, `false`, rejections,
 * watchdog expiry, and late results after expiry.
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
  if (!canAskAbout(conversation)) {
    releaseAskToken(mine);
    if (conversation?.ask !== undefined) refuse(ASK_UNAVAILABLE);
    return false;
  }
  const askFn = conversation?.ask;
  if (askFn === undefined) {
    releaseAskToken(mine);
    return false;
  }

  let expired = false;
  let finished = false;
  let late: ReturnType<typeof setTimeout> | null = null;
  const finish = () => {
    if (finished) return;
    finished = true;
    if (late !== null) {
      clearTimeout(late);
      late = null;
    }
    releaseAskToken(mine);
  };
  const fail = (raw: unknown) => {
    const active = !expired && ownsAskToken(mine);
    finish();
    if (!active) return;
    conversation?.discardPendingDraft?.();
    logAskCode(raw);
    refuse(fixedAskRefusal(raw));
  };

  const invokeAsk = () => {
    if (expired || !ownsAskToken(mine)) {
      finish();
      return;
    }
    if (!canAskAbout(conversation)) {
      finish();
      refuse(ASK_UNAVAILABLE);
      return;
    }
    late = setTimeout(() => {
      if (finished || !ownsAskToken(mine)) return;
      expired = true;
      finish();
      conversation?.discardPendingDraft?.();
      refuse(ASK_TIMED_OUT);
    }, ASKS_WITHIN_MS);
    let promise: Promise<boolean>;
    try {
      promise = Promise.resolve(askFn(subject));
    } catch (raw: unknown) {
      fail(raw);
      return;
    }
    promise.then((opened) => {
      const active = !expired && ownsAskToken(mine);
      finish();
      if (!active || opened) return;
      conversation?.discardPendingDraft?.();
      refuse(ASK_NOT_OPENED);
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
    if (expired || !ownsAskToken(mine) || !allowed) {
      finish();
      return;
    }
    invokeAsk();
  }, fail);
  return true;
}
