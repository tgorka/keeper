/**
 * Browser/WebView microphone capture for Linux local dictation (story 2.7,
 * CV/AD-14, C2-REQ-19..C2-REQ-21).
 *
 * Captures mono microphone audio in memory only, resamples to 16 kHz signed
 * 16-bit little-endian PCM, enforces the 60-second bound, and guarantees the
 * microphone tracks and audio context are released on stop, cancel, error,
 * unmount, or window close. Never writes audio to disk, storage, or logs.
 */

import { logFailure } from "@/lib/failure";

export const DICTATION_SAMPLE_RATE = 16_000;
export const DICTATION_MAX_DURATION_SECS = 60;
export const DICTATION_MAX_PCM16_BYTES = DICTATION_MAX_DURATION_SECS * DICTATION_SAMPLE_RATE * 2;

export const MIC_DENIED_SENTENCE =
  "Microphone access was denied — allow microphone access for keeper and try again.";
export const MIC_NOT_FOUND_SENTENCE =
  "No microphone was found on this device — connect one and try again.";
export const MIC_UNAVAILABLE_SENTENCE =
  "The microphone could not be opened — check that a microphone is connected and not busy.";
export const DICTATION_TOO_LONG_SENTENCE =
  "That recording is too long — dictate up to 60 seconds at a time and try again.";
export const DICTATION_NOTHING_HEARD_SENTENCE =
  "Nothing was heard — speak a bit louder or check your microphone and try again.";

export interface ResampleState {
  /** Fractional input-sample position carried into the next chunk. */
  position: number;
  /** Last sample of the previous chunk for cross-boundary interpolation. */
  lastSample: number;
  hasLast: boolean;
}

export function createResampleState(): ResampleState {
  return { position: 0, lastSample: 0, hasLast: false };
}

/**
 * Linearly resample a mono Float32 chunk from `inputRate` Hz to
 * {@link DICTATION_SAMPLE_RATE} Hz, maintaining fractional phase across chunks.
 */
export function resampleTo16k(
  input: Float32Array,
  inputRate: number,
  state: ResampleState,
): Float32Array {
  if (input.length === 0 || !Number.isFinite(inputRate) || inputRate <= 0) {
    return new Float32Array(0);
  }
  if (inputRate === DICTATION_SAMPLE_RATE) {
    return new Float32Array(input);
  }
  const ratio = inputRate / DICTATION_SAMPLE_RATE;
  const maxOut = Math.ceil(input.length / ratio) + 2;
  const out = new Float32Array(maxOut);
  let written = 0;
  let pos = state.position;
  const firstSample = input[0] ?? 0;
  while (pos < input.length) {
    const idx = Math.floor(pos);
    const frac = pos - idx;
    const s0 = idx < 0 ? (state.hasLast ? state.lastSample : firstSample) : (input[idx] ?? 0);
    const s1 = idx + 1 < input.length ? (input[idx + 1] ?? s0) : s0;
    out[written] = s0 + (s1 - s0) * frac;
    written += 1;
    pos += ratio;
  }
  state.position = pos - input.length;
  state.lastSample = input[input.length - 1] ?? 0;
  state.hasLast = true;
  return out.subarray(0, written);
}

/**
 * Encode normalized Float32 samples `[-1, 1]` to signed 16-bit little-endian
 * PCM bytes, matching T3 v0.1.17's `encodeSpeechPcm16`.
 */
export function encodePcm16Le(samples: Float32Array): Uint8Array {
  const out = new Uint8Array(samples.length * 2);
  const view = new DataView(out.buffer);
  for (let i = 0; i < samples.length; i += 1) {
    const clamped = Math.max(-1, Math.min(1, samples[i] ?? 0));
    const value = Math.round(clamped < 0 ? clamped * 32_768 : clamped * 32_767);
    view.setInt16(i * 2, value, true);
  }
  return out;
}

/**
 * Encode raw bytes to standard base64 in chunks so large recordings never hit
 * argument-count stack limits.
 */
export function bytesToBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  const parts: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    const slice = bytes.subarray(offset, offset + CHUNK);
    let binary = "";
    for (let i = 0; i < slice.length; i += 1) {
      binary += String.fromCharCode(slice[i] ?? 0);
    }
    parts.push(binary);
  }
  return btoa(parts.join(""));
}

/** Map a `getUserMedia` / Web Audio failure into a clear human sentence. */
export function mapMicrophoneError(error: unknown): {
  reason: "no_permission" | "no_microphone" | "mic_unavailable";
  message: string;
} {
  const name =
    typeof error === "object" && error !== null && "name" in error
      ? String((error as { name: unknown }).name)
      : "";
  if (name === "NotAllowedError" || name === "PermissionDeniedError" || name === "SecurityError") {
    return { reason: "no_permission", message: MIC_DENIED_SENTENCE };
  }
  if (name === "NotFoundError" || name === "DevicesNotFoundError") {
    return { reason: "no_microphone", message: MIC_NOT_FOUND_SENTENCE };
  }
  return { reason: "mic_unavailable", message: MIC_UNAVAILABLE_SENTENCE };
}

export interface DictationCaptureSession {
  /** Stop capturing, release the microphone immediately, and return 16 kHz mono PCM16 bytes. */
  stop(): Promise<Uint8Array>;
  /** Discard captured audio and release the microphone immediately. */
  cancel(): void;
}

export interface DictationCaptureOptions {
  onElapsedSeconds?: (seconds: number) => void;
  onTooLong?: () => void;
}

export type StartDictationCapture = (
  options?: DictationCaptureOptions,
) => Promise<DictationCaptureSession>;

/** Concatenate captured PCM16 byte chunks into one contiguous buffer. */
function concatChunks(chunks: readonly Uint8Array[], totalBytes: number): Uint8Array {
  const out = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

/**
 * Default browser/WebView capture using `getUserMedia` + `AudioContext`.
 * Keeps audio solely in RAM and always releases every `MediaStreamTrack` and
 * `AudioContext` on stop, cancel, or overflow.
 */
export const startBrowserDictationCapture: StartDictationCapture = async (options) => {
  const getUserMedia =
    typeof navigator !== "undefined" ? navigator.mediaDevices?.getUserMedia : undefined;
  if (typeof getUserMedia !== "function") {
    const err = new Error("No mediaDevices.getUserMedia");
    err.name = "NotFoundError";
    throw err;
  }

  const stream = await getUserMedia.call(navigator.mediaDevices, {
    audio: {
      channelCount: 1,
      echoCancellation: true,
      noiseSuppression: true,
    },
  });

  let released = false;
  let audioContext: AudioContext | null = null;
  let sourceNode: MediaStreamAudioSourceNode | null = null;
  let processorNode: ScriptProcessorNode | null = null;
  let muteNode: GainNode | null = null;
  const chunks: Uint8Array[] = [];
  let totalBytes = 0;
  let lastReportedSec = -1;
  const resampleState = createResampleState();

  const release = () => {
    if (released) return;
    released = true;
    try {
      if (processorNode) {
        processorNode.onaudioprocess = null;
        processorNode.disconnect();
      }
    } catch {
      // Ignore disconnect errors on teardown.
    }
    try {
      sourceNode?.disconnect();
    } catch {
      // Ignore disconnect errors on teardown.
    }
    try {
      muteNode?.disconnect();
    } catch {
      // Ignore disconnect errors on teardown.
    }
    for (const track of stream.getTracks()) {
      try {
        track.stop();
      } catch {
        // Ignore already-stopped track errors.
      }
    }
    const ctx = audioContext;
    audioContext = null;
    sourceNode = null;
    processorNode = null;
    muteNode = null;
    if (ctx && ctx.state !== "closed") {
      void ctx.close().catch(logFailure("voice.dictation.audioContextClose"));
    }
  };

  try {
    const AudioCtx =
      typeof AudioContext !== "undefined"
        ? AudioContext
        : (globalThis as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (typeof AudioCtx !== "function") {
      throw new Error("AudioContext unavailable");
    }
    audioContext = new AudioCtx();
    if (audioContext.state === "suspended") {
      await audioContext.resume();
    }
    const sampleRate = audioContext.sampleRate;
    sourceNode = audioContext.createMediaStreamSource(stream);
    processorNode = audioContext.createScriptProcessor(4096, 1, 1);
    muteNode = audioContext.createGain();
    muteNode.gain.value = 0;

    processorNode.onaudioprocess = (event: AudioProcessingEvent) => {
      if (released) return;
      const input = event.inputBuffer.getChannelData(0);
      const resampled = resampleTo16k(input, sampleRate, resampleState);
      if (resampled.length === 0) return;
      const pcm = encodePcm16Le(resampled);
      if (totalBytes + pcm.byteLength > DICTATION_MAX_PCM16_BYTES) {
        chunks.length = 0;
        totalBytes = 0;
        release();
        options?.onTooLong?.();
        return;
      }
      chunks.push(pcm);
      totalBytes += pcm.byteLength;
      const secs = Math.floor(totalBytes / (DICTATION_SAMPLE_RATE * 2));
      if (secs !== lastReportedSec) {
        lastReportedSec = secs;
        options?.onElapsedSeconds?.(secs);
      }
    };

    sourceNode.connect(processorNode);
    processorNode.connect(muteNode);
    muteNode.connect(audioContext.destination);
  } catch (error) {
    chunks.length = 0;
    totalBytes = 0;
    release();
    throw error;
  }

  return {
    async stop() {
      const result = concatChunks(chunks, totalBytes);
      chunks.length = 0;
      totalBytes = 0;
      release();
      return result;
    },
    cancel() {
      chunks.length = 0;
      totalBytes = 0;
      release();
    },
  };
};
