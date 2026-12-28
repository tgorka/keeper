/**
 * What a recording started now records: the source, the sound, the microphone and the camera, as the
 * module-level stores hold them. They outlive the Recording view, so a start from anywhere in keeper
 * records what was last chosen there. Read once, at the press: what a person meets on the way to where
 * they see it run changes nothing of it (all-in-river Epic 3, Story 3.3, E03-REQ-07).
 */
import type { RecordingTargetVm } from "@/lib/ipc/client";
import { captureSourcesForStart } from "@/lib/stores/recording-capture-sources";
import { micDeviceId } from "@/lib/stores/recording-mic";
import { selectedRecordingTarget } from "@/lib/stores/recording-source";
import { cameraDeviceId } from "@/lib/stores/recording-webcam";

export interface RecordingChoices {
  readonly target: RecordingTargetVm;
  /** Which sources are on; `undefined` where nobody answered yet, and Rust reads what this device last chose. */
  readonly on: ReturnType<typeof captureSourcesForStart>;
  readonly microphone: string | null;
  readonly camera: string | null;
}

export const recordingChoices = (): RecordingChoices => ({
  target: selectedRecordingTarget(),
  on: captureSourcesForStart(),
  microphone: micDeviceId(),
  camera: cameraDeviceId(),
});
