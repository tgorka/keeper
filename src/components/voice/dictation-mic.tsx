/**
 * Linux local dictation control (story 2.7, CV/AD-14, C2-REQ-19..C2-REQ-21).
 *
 * Shown ONLY on Linux (`platformStore.desktop?.chord === "linux"`), where
 * keeper has no built-in OS speech recogniser: keeper hears the microphone natively,
 * in memory, as 16 kHz mono PCM16, and sends it strictly through `companion.transcribe`
 * (which calls only this device's loopback T3 Code `/api/voice/transcribe`
 * route, never a cloud route). On macOS, iOS and Android this renders `null`
 * so keeper's own voice stack stays untouched.
 *
 * Lifecycle guarantees:
 * - Recording state is plain to see (`Recording 0:04`, pulsing indicator, Stop
 *   and Cancel controls, `aria-pressed` and `role="status"`).
 * - Stop releases the microphone immediately before awaiting transcription.
 * - Cancel releases the microphone immediately and discards any in-flight
 *   transcription so nothing lands in the draft.
 * - A second start while active never opens a second microphone stream.
 * - Unmount, `pagehide`, `beforeunload`, and every error release the microphone.
 * - Dictated text is handed to `onDictated` and never sent automatically.
 */
import { Loader2, Mic, Square, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { useUnkeptFile } from "@/lib/close-edits";
import { coreClient, isCoreError } from "@/lib/core";
import { usePlatformStore } from "@/lib/stores/platform";
import { cn } from "@/lib/utils";
import {
  bytesToBase64,
  DICTATION_LIMIT_SENTENCE,
  DICTATION_NOTHING_HEARD_SENTENCE,
  type DictationCaptureSession,
  dictationCapture,
  microphoneSentence,
  type StartDictationCapture,
} from "./dictation-sound";

export { insertDictatedText, type SelectionRange } from "./dictation-insert";

const LANGUAGE_STORAGE_KEY = "keeper:dictation-language";

export const DICTATION_LANGUAGES = [
  { code: "auto", label: "Auto", short: "Auto" },
  { code: "en", label: "English", short: "EN" },
  { code: "pl", label: "Polish", short: "PL" },
] as const;

export type DictationPhase = "idle" | "starting" | "recording" | "transcribing";

export interface DictationMicProps {
  /** Called with non-empty transcribed text to insert into the draft at the cursor. Never auto-sends. */
  onDictated: (text: string) => void;
  /** Optional explicit language override (e.g. `"pl"`, `"en"`, `"auto"`). */
  language?: string;
  /** Disable starting dictation (e.g. while a message send is in flight). */
  disabled?: boolean;
  /** Compact styling for tight toolbars like the river bar. */
  compact?: boolean;
  /**
   * Starts listening when it becomes a new number, on mount too: a person pressed a microphone that
   * stands elsewhere. `0` and `undefined` start nothing.
   */
  start?: number;
  /** Optional capture implementation override for tests (never uses host mic). */
  capture?: StartDictationCapture;
  className?: string;
}

function readStoredLanguage(): string {
  try {
    const saved = window.localStorage.getItem(LANGUAGE_STORAGE_KEY);
    if (saved && DICTATION_LANGUAGES.some((item) => item.code === saved)) {
      return saved;
    }
  } catch {
    // Storage unavailable: fall back to auto.
  }
  return "auto";
}

function writeStoredLanguage(code: string): void {
  try {
    window.localStorage.setItem(LANGUAGE_STORAGE_KEY, code);
  } catch {
    // Best-effort preference only.
  }
}

function formatElapsed(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds));
  const mins = Math.floor(safe / 60);
  const secs = safe % 60;
  return `${mins}:${secs.toString().padStart(2, "0")}`;
}

function transcriptionErrorMessage(error: unknown): string {
  if (isCoreError(error) && error.message.trim().length > 0) {
    return error.message;
  }
  if (error instanceof Error && error.message.trim().length > 0) {
    return error.message;
  }
  return "Dictation failed — check that T3 Code is running on this device and try again.";
}

export function DictationMic({
  onDictated,
  language: controlledLanguage,
  disabled = false,
  compact = false,
  start = 0,
  capture = dictationCapture() ?? undefined,
  className,
}: DictationMicProps) {
  const isLinux = usePlatformStore((s) => s.desktop?.chord === "linux");
  const [phase, setPhase] = useState<DictationPhase>("idle");
  // What was said is in this page alone until it is text.
  useUnkeptFile(phase !== "idle", undefined, "dictation");
  const [elapsedSecs, setElapsedSecs] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [storedLanguage, setStoredLanguage] = useState<string>(() => readStoredLanguage());

  const phaseRef = useRef<DictationPhase>("idle");
  const sessionRef = useRef<DictationCaptureSession | null>(null);
  const runIdRef = useRef(0);
  const stopRef = useRef<(atLimit?: boolean) => Promise<void>>(async () => {});
  const onDictatedRef = useRef(onDictated);
  onDictatedRef.current = onDictated;

  const activeLanguage = controlledLanguage ?? storedLanguage;

  const setPhaseSynced = useCallback((next: DictationPhase) => {
    phaseRef.current = next;
    setPhase(next);
  }, []);

  const releaseAll = useCallback(() => {
    runIdRef.current += 1;
    const session = sessionRef.current;
    sessionRef.current = null;
    if (session !== null) {
      session.cancel();
    }
  }, []);

  // Always release the microphone on unmount or window close.
  useEffect(() => {
    const onWindowClose = () => {
      releaseAll();
    };
    window.addEventListener("pagehide", onWindowClose);
    window.addEventListener("beforeunload", onWindowClose);
    return () => {
      window.removeEventListener("pagehide", onWindowClose);
      window.removeEventListener("beforeunload", onWindowClose);
      releaseAll();
    };
  }, [releaseAll]);

  const handleCancel = useCallback(() => {
    releaseAll();
    setElapsedSecs(0);
    setError(null);
    setPhaseSynced("idle");
  }, [releaseAll, setPhaseSynced]);

  const handleStart = useCallback(async () => {
    // Re-entrant second start while already starting, recording, or transcribing
    // never opens a second microphone stream.
    if (disabled || capture === undefined || phaseRef.current !== "idle") {
      return;
    }
    const runId = runIdRef.current + 1;
    runIdRef.current = runId;
    setError(null);
    setElapsedSecs(0);
    setPhaseSynced("starting");

    try {
      const session = await capture({
        onElapsedSeconds: (secs) => {
          if (runIdRef.current === runId) {
            setElapsedSecs(secs);
          }
        },
        onLimit: () => {
          if (runIdRef.current === runId) void stopRef.current(true);
        },
      });
      if (runIdRef.current !== runId) {
        session.cancel();
        return;
      }
      sessionRef.current = session;
      setPhaseSynced("recording");
    } catch (rawError: unknown) {
      if (runIdRef.current !== runId) return;
      sessionRef.current = null;
      setElapsedSecs(0);
      setPhaseSynced("idle");
      setError(microphoneSentence(rawError));
    }
  }, [capture, disabled, setPhaseSynced]);

  const startedRef = useRef(0);
  useEffect(() => {
    if (start === 0 || start === startedRef.current) return;
    startedRef.current = start;
    void handleStart();
  }, [start, handleStart]);

  const handleStop = useCallback(
    async (atLimit = false) => {
      if (phaseRef.current !== "recording") return;
      const runId = runIdRef.current;
      const session = sessionRef.current;
      sessionRef.current = null;
      if (session === null) {
        setPhaseSynced("idle");
        return;
      }

      setPhaseSynced("transcribing");
      let pcm16: Uint8Array;
      try {
        // `stop()` releases the microphone immediately before any network call.
        pcm16 = await session.stop();
      } catch (rawError: unknown) {
        if (runIdRef.current !== runId) return;
        setElapsedSecs(0);
        setPhaseSynced("idle");
        setError(microphoneSentence(rawError));
        return;
      }

      if (runIdRef.current !== runId) return;

      if (pcm16.byteLength === 0) {
        setElapsedSecs(0);
        setPhaseSynced("idle");
        setError(DICTATION_NOTHING_HEARD_SENTENCE);
        return;
      }

      try {
        const language = activeLanguage.trim();
        const result = await coreClient().call("companion.transcribe", {
          audioPcm16B64: bytesToBase64(pcm16),
          ...(language.length > 0 && language !== "auto" ? { language } : {}),
        });
        if (runIdRef.current !== runId) return;
        const text = result.text.trim();
        setElapsedSecs(0);
        setPhaseSynced("idle");
        if (text.length === 0) {
          setError(DICTATION_NOTHING_HEARD_SENTENCE);
          return;
        }
        onDictatedRef.current(text);
        if (atLimit) setError(DICTATION_LIMIT_SENTENCE);
      } catch (rawError: unknown) {
        if (runIdRef.current !== runId) return;
        setElapsedSecs(0);
        setPhaseSynced("idle");
        setError(transcriptionErrorMessage(rawError));
      }
    },
    [activeLanguage, setPhaseSynced],
  );
  stopRef.current = handleStop;

  if (!isLinux || capture === undefined) {
    return null;
  }

  const busy = phase !== "idle";

  return (
    <div
      className={cn("flex flex-col gap-1", className)}
      data-testid="dictation-control"
      data-state={phase}
    >
      <div className="flex flex-wrap items-center gap-1.5">
        {phase === "idle" && (
          <>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className={cn("gap-1 text-xs", compact ? "h-7 px-2" : "h-8 px-2.5")}
              disabled={disabled}
              aria-label="Dictate"
              aria-pressed={false}
              data-state="idle"
              data-testid="dictation-mic"
              onClick={() => void handleStart()}
            >
              <Mic className="size-3.5" aria-hidden="true" />
              {!compact && <span>Dictate</span>}
            </Button>
            {controlledLanguage === undefined && (
              <select
                aria-label="Dictation language"
                data-testid="dictation-language"
                disabled={disabled}
                value={storedLanguage}
                onChange={(event) => {
                  const next = event.target.value;
                  setStoredLanguage(next);
                  writeStoredLanguage(next);
                }}
                className={cn(
                  "rounded-md border border-input bg-background px-1.5 text-muted-foreground text-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring",
                  compact ? "h-7" : "h-8",
                )}
              >
                {DICTATION_LANGUAGES.map((item) => (
                  <option key={item.code} value={item.code}>
                    {item.label}
                  </option>
                ))}
              </select>
            )}
          </>
        )}

        {phase === "starting" && (
          <>
            <span
              role="status"
              aria-live="polite"
              data-testid="dictation-status"
              data-state="starting"
              className="inline-flex items-center gap-1.5 text-muted-foreground text-xs"
            >
              <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
              <span>Opening microphone…</span>
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className={cn("gap-1 text-xs", compact ? "h-7 px-2" : "h-8 px-2")}
              aria-label="Cancel dictation"
              data-testid="dictation-cancel"
              onClick={handleCancel}
            >
              <X className="size-3.5" aria-hidden="true" />
              <span>Cancel</span>
            </Button>
          </>
        )}

        {phase === "recording" && (
          <>
            <span
              role="status"
              aria-live="polite"
              data-testid="dictation-status"
              data-state="recording"
              className="inline-flex items-center gap-1.5 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1 font-medium text-destructive text-xs"
            >
              <span
                className="size-2 animate-pulse rounded-full bg-destructive motion-reduce:animate-none"
                aria-hidden="true"
              />
              <span>Recording {formatElapsed(elapsedSecs)}</span>
            </span>
            <Button
              type="button"
              variant="default"
              size="sm"
              className={cn("gap-1 text-xs", compact ? "h-7 px-2" : "h-8 px-2.5")}
              aria-label="Stop dictation"
              aria-pressed={true}
              data-state="recording"
              data-testid="dictation-mic"
              onClick={() => void handleStop()}
            >
              <Square className="size-3 fill-current" aria-hidden="true" />
              <span>Stop</span>
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className={cn("gap-1 text-xs", compact ? "h-7 px-2" : "h-8 px-2")}
              aria-label="Cancel dictation"
              data-testid="dictation-cancel"
              onClick={handleCancel}
            >
              <X className="size-3.5" aria-hidden="true" />
              <span>Cancel</span>
            </Button>
          </>
        )}

        {phase === "transcribing" && (
          <>
            <span
              role="status"
              aria-live="polite"
              data-testid="dictation-status"
              data-state="transcribing"
              className="inline-flex items-center gap-1.5 text-muted-foreground text-xs"
            >
              <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
              <span>Transcribing…</span>
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className={cn("gap-1 text-xs", compact ? "h-7 px-2" : "h-8 px-2")}
              aria-label="Cancel dictation"
              data-testid="dictation-cancel"
              onClick={handleCancel}
            >
              <X className="size-3.5" aria-hidden="true" />
              <span>Cancel</span>
            </Button>
          </>
        )}
      </div>

      {error !== null && !busy && (
        <div
          role="alert"
          data-testid="dictation-error"
          className="flex items-start justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-destructive text-xs"
        >
          <span className="min-w-0 flex-1 break-words">{error}</span>
          <button
            type="button"
            aria-label="Dismiss dictation error"
            onClick={() => setError(null)}
            className="shrink-0 text-destructive hover:underline"
          >
            <X className="size-3.5" aria-hidden="true" />
          </button>
        </div>
      )}
    </div>
  );
}
