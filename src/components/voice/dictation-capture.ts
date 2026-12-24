/**
 * The microphone of one Linux dictation (story 2.7), heard natively (`dictation_linux.rs`):
 * keeper's web view on Linux opens no media devices. Reaches keeper's own commands, so the app
 * alone loads it (`journey-shell.tsx`), never the river in a browser.
 */
import { logFailure } from "@/lib/failure";
import { dictationCancel, dictationStart, dictationStop } from "@/lib/ipc/client";
import { DICTATION_MAX_DURATION_SECS, type StartDictationCapture } from "./dictation-sound";

const logDictation = logFailure("voice.dictation");

/** Open the microphone; settles once sound comes. */
export const startDictationCapture: StartDictationCapture = async (options) => {
  const id = await dictationStart();
  const began = performance.now();
  const clock = setInterval(() => {
    const seconds = Math.floor((performance.now() - began) / 1000);
    options?.onElapsedSeconds?.(Math.min(seconds, DICTATION_MAX_DURATION_SECS));
    if (seconds >= DICTATION_MAX_DURATION_SECS) {
      clearInterval(clock);
      options?.onLimit?.();
    }
  }, 250);
  return {
    async stop() {
      clearInterval(clock);
      return new Uint8Array(await dictationStop(id));
    },
    cancel() {
      clearInterval(clock);
      void dictationCancel(id).catch(logDictation);
    },
  };
};
