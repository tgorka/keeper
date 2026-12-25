/**
 * A recording device a program serves (`docs/device-source.md`), for the browser rig: a press copies for a
 * few seconds and brings one recording, and the next finds nothing new. Add `?recorder=away` for one that
 * does not answer. A viewing aid; the rules are Rust's (`keeper_daemon::device_source`).
 */
import type { DeviceSourceAnswerVm } from "@/lib/ipc/gen/DeviceSourceAnswerVm";
import type { DeviceSourceVm } from "@/lib/ipc/gen/DeviceSourceVm";

const RUN_MS = 6_000;
const EVERY_MINUTES = 120;
const every = EVERY_MINUTES * 60_000;

const away = () => new URLSearchParams(window.location.search).get("recorder") === "away";

let began: number | null = null;
let fresh = 1;
let automatic = false;
let last: DeviceSourceVm["last"] = null;
let battery: number | null = null;

function settle(now: number): void {
  if (began === null || now - began < RUN_MS) return;
  const endedMs = began + RUN_MS;
  began = null;
  if (away()) {
    const sentence =
      "Recorder did not answer. It is out of reach, or another app is connected to it.";
    last = { endedMs, end: "failed", recordings: 0, sentence };
    return;
  }
  const sentence = fresh === 0 ? "Nothing new." : "1 new recording.";
  last = { endedMs, end: "done", recordings: fresh, sentence };
  fresh = 0;
  battery = endedMs;
}

function answer(): DeviceSourceAnswerVm {
  const now = Date.now();
  settle(now);
  const done = began === null ? 0 : (now - began) / RUN_MS;
  return {
    device: {
      name: "Recorder",
      page: "activity/devices/recorder.md",
      automatic,
      everyMinutes: EVERY_MINUTES,
      running:
        began === null
          ? null
          : done < 0.3
            ? { words: "Connecting to Recorder", percent: null }
            : { words: "Copying from Recorder", percent: Math.min(99, Math.round(done * 100)) },
      last,
      nextMs: automatic ? (last === null ? now : last.endedMs + every) : null,
      batteryPct: battery === null ? null : 81,
      batteryMs: battery,
    },
    problem: null,
  };
}

export const deviceSourceCommands: Record<string, (payload: Record<string, unknown>) => unknown> = {
  device_source: answer,
  device_source_sync: () => {
    settle(Date.now());
    if (began !== null) return "It is syncing already.";
    began = Date.now();
    return null;
  },
  device_source_automatic: (payload) => {
    automatic = payload.on === true;
    return null;
  },
};
