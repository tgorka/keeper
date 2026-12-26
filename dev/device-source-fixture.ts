/**
 * A recording device a program serves (`docs/device-source.md`), for the browser rig: a press copies for a
 * few seconds and brings one recording, and the next finds nothing new. Add `?recorder=away` for one that
 * does not answer, `?recorder=lost` for one whose sound did not all arrive,
 * `?recorder=look` for one that is set up to be looked at only. A viewing aid; the rules are Rust's (`keeper_daemon::device_source`).
 */
import type { DeviceSourceAnswerVm } from "@/lib/ipc/gen/DeviceSourceAnswerVm";
import type { DeviceSourceVm } from "@/lib/ipc/gen/DeviceSourceVm";

const RUN_MS = 6_000;
const EVERY_MINUTES = 120;
const every = EVERY_MINUTES * 60_000;

const asked = (what: string) =>
  new URLSearchParams(window.location.search).get("recorder") === what;
const away = () => asked("away");
const look = () => asked("look");
const HELD_MINUTES = 120;

let began: number | null = null;
let fresh = 1;
let automatic = false;
let last: DeviceSourceVm["last"] = null;
let fetched: DeviceSourceVm["fetched"] = null;
let battery: number | null = null;
let seen = false;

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
  battery = endedMs;
  if (look()) {
    const sentence = `Looked only: about ${HELD_MINUTES} minutes wait on Recorder. Nothing was taken off it, for it is set up here to be looked at only.`;
    last = { endedMs, end: "looked", recordings: 0, sentence };
    return;
  }
  const sentence = fresh === 0 ? "Nothing new." : "1 new recording.";
  last = { endedMs, end: "done", recordings: fresh, sentence };
  fetched = last;
  fresh = 0;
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
            ? { words: "Connecting to Recorder", percent: null, connected: false }
            : {
                words: look()
                  ? "Connected to Recorder"
                  : `${Math.floor(HELD_MINUTES * done)} of ${HELD_MINUTES} minutes copied, less than a minute left`,
                percent: look() ? null : Math.min(99, Math.round(done * 100)),
                connected: true,
              },
      take: !look(),
      last,
      fetched,
      said:
        battery === null
          ? null
          : {
              atMs: battery,
              waitingSeconds: look() ? HELD_MINUTES * 60 : 0,
              model: "Recorder One",
              firmware: "2.4.1",
              hardware: "5.0",
              charging: false,
              signalDbm: -62,
            },
      nextMs: automatic ? (last === null ? now : last.endedMs + every) : null,
      batteryPct: battery === null ? null : 81,
      batteryMs: battery,
      room:
        asked("lost") || battery !== null
          ? { freeSeconds: 14 * 3_600, capacitySeconds: 31 * 3_600 }
          : null,
      warnings:
        asked("lost") && !seen
          ? [
              {
                kind: "filling",
                atMs: now - 60 * 60_000,
                sentence:
                  "About 14 hours of room are left. Sync Recorder, or it writes over its oldest sound.",
              },
              {
                kind: "outstanding",
                atMs: now - 5 * 60_000,
                sentence:
                  "About 25 minutes are still to come. The next run that reaches Recorder asks for them.",
              },
              {
                kind: "missing",
                atMs: now - 40 * 60_000,
                sentence:
                  "About 40 minutes did not arrive. They are lost, or another app took them.",
              },
            ]
          : [],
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
  device_source_seen: () => {
    seen = true;
    return null;
  },
};
