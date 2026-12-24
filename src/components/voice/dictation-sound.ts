/**
 * What a dictation is made of (story 2.7, CV/AD-14, C2-REQ-19..C2-REQ-21): 16 kHz mono signed
 * 16-bit little-endian PCM, in memory only, that goes on to `companion.transcribe`.
 *
 * Who hears the microphone is given from outside: keeper's app hears it natively
 * (`dictation-capture.ts`); the river in a browser has none, and there is no button there.
 */
import { isIpcError } from "@/lib/panel-kinds";

export const DICTATION_MAX_DURATION_SECS = 60;
export const DICTATION_MAX_PCM16_BYTES = DICTATION_MAX_DURATION_SECS * 16_000 * 2;

export const MIC_UNAVAILABLE_SENTENCE =
  "The microphone could not be opened — check that a microphone is connected and not busy.";
export const DICTATION_LIMIT_SENTENCE =
  "Dictation stops after 60 seconds. What you said until then is in the draft.";
export const DICTATION_NOTHING_HEARD_SENTENCE =
  "Nothing was heard — speak a bit louder or check your microphone and try again.";

/** Encode raw bytes to standard base64 in chunks, so that a minute hits no argument limit. */
export function bytesToBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  const parts: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    parts.push(String.fromCharCode(...bytes.subarray(offset, offset + CHUNK)));
  }
  return btoa(parts.join(""));
}

/** What to tell the person when the microphone did not open or give its sound. */
export function microphoneSentence(error: unknown): string {
  return isIpcError(error) && error.message.trim() !== ""
    ? error.message
    : MIC_UNAVAILABLE_SENTENCE;
}

export interface DictationCaptureSession {
  /** Let the microphone go, then give what it heard as 16 kHz mono PCM16. */
  stop(): Promise<Uint8Array>;
  /** Let the microphone go and forget what it heard. */
  cancel(): void;
}

export interface DictationCaptureOptions {
  onElapsedSeconds?: (seconds: number) => void;
  /** The longest dictation is reached: whoever listens stops, and keeps what was said. */
  onLimit?: () => void;
}

export type StartDictationCapture = (
  options?: DictationCaptureOptions,
) => Promise<DictationCaptureSession>;

let provided: StartDictationCapture | null = null;

/** Give keeper's dictation its microphone; `null` takes it away. */
export function provideDictationCapture(start: StartDictationCapture | null): void {
  provided = start;
}

/** What opens the microphone here; `null` where nothing does. */
export function dictationCapture(): StartDictationCapture | null {
  return provided;
}
