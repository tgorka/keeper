/**
 * The settings of recordings on the Recordings stone (graph-modules E03 S4): how long and how large a
 * part is, the sound kept with a recording of the screen, whether a recording is transcribed, each
 * drive's folder, and how long each keeps old versions (D-97). The module's fill of `node/settings/v1`,
 * a chunk of its own that a press loads: it renders nothing and says what it has as data.
 *
 * {@link recordingSettings} is the whole of what it says, over plain values; {@link RecordingsSettings}
 * reads them. What is changed here goes through the stores keeper's own settings write with, so both
 * show one value, and no graph hears of it.
 */
import { useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";
import type { PlaceSetting } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import type { RecordingSettingsVm } from "@/lib/ipc/client";
import { useAccountStore } from "@/lib/stores/account";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import {
  CONFIG_LAYERS_UNREADABLE,
  type ConfigLayersState,
  configLayersStore,
  refreshConfigLayers,
} from "@/lib/stores/config-layers";
import {
  setSystemAudioEnabled,
  systemAudioEnabled,
  useSystemAudioEnabled,
} from "@/lib/stores/recording-audio";
import {
  captureSourcesForStart,
  ensureCaptureSourcesHydrated,
  persistCaptureSources,
} from "@/lib/stores/recording-capture-sources";
import {
  applyRecordingSettings,
  ensureRecordingSettingsHydrated,
  RECORDING_DURATION_CAP_MINUTES_DEFAULT,
  RECORDING_DURATION_CAP_MINUTES_MAX,
  RECORDING_DURATION_CAP_MINUTES_MIN,
  RECORDING_SEGMENT_MB_DEFAULT,
  RECORDING_SEGMENT_MB_MAX,
  RECORDING_SEGMENT_MB_MIN,
  recordingSettingsStore,
  refreshRecordingSettings,
} from "@/lib/stores/recording-settings";
import { syncErrorMessage } from "@/lib/stores/sync";
import {
  refreshTranscription,
  saveTranscriptionSettings,
  transcriptionStore,
} from "@/lib/stores/transcription";
import { driveName } from "./drive-name";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import type { DriveVersions } from "./old-versions-read";
import { useVersionsOf, VERSIONS_LINK, versionSettings } from "./old-versions-settings";
import { sentence } from "./recordings";
import { type RecordingsHere, recordingsHere } from "./recordings-here";
import { ownLayer, settingLayer, unknownLayer } from "./setting-layer";

const ID = "recordings";
const UNREAD = "The recording settings could not be read. Close them and open them again.";
const UNREAD_SOUND = "Which sound is kept could not be read.";
const UNREAD_TRANSCRIPTION = "Whether recordings are transcribed could not be read.";
const FOLDER_OFF = "It is chosen in Files.";

export interface RecordingSettingsState
  extends Pick<RecordingsHere, "setup" | "folders" | "drives"> {
  /** `null`: they could not be read. */
  settings: Pick<RecordingSettingsVm, "durationCapMinutes" | "segmentMb"> | null;
  /** The computer's sound is kept with a recording of the screen; `null` when that was not read. */
  sound: boolean | null;
  /** A recording is transcribed after it; `null` when that was not read. */
  transcribes: boolean | null;
  /** What this device has: a setting that nothing here follows is not shown. */
  has: { parts: boolean; screen: boolean; transcription: boolean };
  files: ConfigLayersState;
  /** A person is signed in to an account: these settings go with it to their other devices, the folders do not. */
  everywhere: boolean;
  /** How long the stone's drives keep old versions; absent until their documents were read. */
  versions?: readonly DriveVersions[] | null;
  /** The module's node in each drive that has one, and the nodes that hold its settings. */
  at: NodeSlotProps["at"];
  configuredBy: NodeSlotProps["settings"];
  /** Each answers why it was refused, or `null`. */
  put: {
    part(part: Partial<RecordingSettingsVm>): Promise<string | null>;
    sound(on: boolean): Promise<string | null>;
    transcribes(on: boolean): Promise<string | null>;
  };
}

/** A folder of a drive as a person reads its way; without a name it is the drive's own top. */
const steps = (folder: string) =>
  folder.split("/").filter(Boolean).join(" › ") || "The drive's top folder";
const onOff = (on: boolean) => (on ? "On" : "Off");

/**
 * Each drive of the stone, and the folder its recordings are kept in: as the drives' listings have it,
 * and where a listing has none yet, as this device records into it.
 */
function folderRows({ at, setup, folders, drives }: RecordingSettingsState): PlaceSetting[] {
  const open = setup?.destinations ?? [];
  const stone = new Set([...at, ...folders].map(({ domain }) => domain));
  const kept = [
    ...folders,
    ...open
      .filter(
        ({ domain, drive }) =>
          (at.length === 0 || stone.has(domain)) &&
          !folders.some((one) => one.domain === domain && one.drive === drive),
      )
      .map(({ domain, drive, folder }) => ({ domain, drive, path: folder })),
  ];
  // Before the drives were asked nobody knows that one has none.
  const without = drives.length === 0 ? [] : at;
  const row = (domain: string, name: string, path: string | null): PlaceSetting => {
    const unread =
      path === null && drives.some((one) => one.domain === domain && one.unread === true);
    return {
      id: `folder:${name}`,
      label: `Folder in ${name}`,
      value: path !== null ? steps(path) : unread ? "Not read" : "None found",
      drive: { domain },
      control: null,
      ...(unread ? unknownLayer : ownLayer(path !== null)),
      off: FOLDER_OFF,
    };
  };
  return [
    ...kept.map((one) => row(one.domain, driveName(one, [...drives, ...open]), one.path)),
    ...without
      .filter(({ domain }) => !kept.some((one) => one.domain === domain))
      .map(({ domain }) => row(domain, domain, null)),
  ];
}

/** What the settings of recordings are now. */
export function recordingSettings(state: RecordingSettingsState): NodeSettings {
  const { settings, sound, transcribes, has, files, everywhere, put } = state;
  const rows: PlaceSetting[] = [];
  if (has.parts && settings !== null) {
    const { durationCapMinutes: minutes, segmentMb: mb } = settings;
    rows.push(
      {
        id: "length",
        label: "Length of a part",
        value: `${minutes} minutes`,
        control: {
          kind: "number",
          value: minutes,
          unit: "minutes",
          min: RECORDING_DURATION_CAP_MINUTES_MIN,
          max: RECORDING_DURATION_CAP_MINUTES_MAX,
          put: (durationCapMinutes) => put.part({ durationCapMinutes }),
        },
        ...settingLayer(
          files,
          "recording.duration_cap_minutes",
          minutes !== RECORDING_DURATION_CAP_MINUTES_DEFAULT,
          everywhere,
        ),
      },
      {
        id: "size",
        label: "Size of a part",
        value: `${mb} MB`,
        control: {
          kind: "number",
          value: mb,
          unit: "MB",
          min: RECORDING_SEGMENT_MB_MIN,
          max: RECORDING_SEGMENT_MB_MAX,
          put: (segmentMb) => put.part({ segmentMb }),
        },
        ...settingLayer(
          files,
          "recording.segment_mb",
          mb !== RECORDING_SEGMENT_MB_DEFAULT,
          everywhere,
        ),
      },
    );
  }
  // Both are on until somebody turns them off.
  if (has.screen && sound !== null) {
    rows.push({
      id: "sound",
      label: "Computer sound in screen recordings",
      value: onOff(sound),
      control: { kind: "switch", on: sound, turn: put.sound },
      ...settingLayer(files, "recording.system_audio", !sound, everywhere),
    });
  }
  if (has.transcription && transcribes !== null) {
    rows.push({
      id: "transcribe",
      // Only there: a transcript is written beside the voices it knows.
      label: "Transcribe in drives that keep voices",
      value: onOff(transcribes),
      control: { kind: "switch", on: transcribes, turn: put.transcribes },
      ...settingLayer(files, "transcription.after_recording", !transcribes, everywhere),
    });
  }
  rows.push(...folderRows(state), ...versionSettings(state.versions ?? []));

  const unread = [
    has.parts && settings === null && UNREAD,
    has.screen && sound === null && UNREAD_SOUND,
    has.transcription && transcribes === null && UNREAD_TRANSCRIPTION,
    files.error !== null && CONFIG_LAYERS_UNREADABLE,
  ];
  return {
    lead: has.parts
      ? "A recording is kept in parts, and a new part begins at this length or size. A change counts from the next recording."
      : null,
    settings: rows,
    links: [
      ...((state.versions?.length ?? 0) > 0 ? [VERSIONS_LINK] : []),
      ...configuredBy(state.configuredBy),
    ],
    note: unread.filter(Boolean).join(" ") || null,
  };
}

/** The last change of the numbers: the store writes them all at once, so each waits for the one before. */
let writing: Promise<unknown> = Promise.resolve();

const put: RecordingSettingsState["put"] = {
  part(part) {
    const mine = writing.then(() => {
      // The store's own, not what was drawn: a change made elsewhere meanwhile is kept.
      const { settings } = recordingSettingsStore.getState();
      return settings === null ? UNREAD : applyRecordingSettings({ ...settings, ...part });
    });
    writing = mine;
    return mine;
  },
  async sound(on) {
    const before = systemAudioEnabled();
    let refused: string | null = null;
    setSystemAudioEnabled(on);
    await persistCaptureSources({ systemAudio: on }, (raw) => {
      logFailure("places.recordings.sound")(raw);
      setSystemAudioEnabled(before);
      refused = sentence(syncErrorMessage(raw, "keeper could not save this setting"));
    });
    return refused;
  },
  async transcribes(afterRecording) {
    // The store takes one change at a time and says nothing of a second.
    if (transcriptionStore.getState().saving) return "keeper is still saving the last change.";
    await saveTranscriptionSettings({ afterRecording });
    return transcriptionStore.getState().error;
  },
};

/**
 * Says the settings of recordings while they are open, read anew each time they are opened; which sound
 * is kept is read once a launch, as its store does it.
 */
export function RecordingsSettings({ at, settings: configuredBy }: NodeSlotProps) {
  const screen = useCapabilitiesStore((s) => s.capabilities.recording);
  const transcription = useCapabilitiesStore((s) => s.capabilities.transcription);
  const settings = useStore(recordingSettingsStore, (s) => s.settings);
  const heard = useSystemAudioEnabled();
  const status = useStore(transcriptionStore, (s) => s.status);
  const files = useStore(configLayersStore);
  const everywhere = useAccountStore((s) => s.vm.identity !== null);
  const { setup, folders, drives } = useStore(recordingsHere);
  // Those of the stone: a drive that keeps recordings elsewhere has a stone of its own for them.
  const stone = useMemo(
    () => [...new Set([...at, ...folders].map(({ domain }) => domain))],
    [at, folders],
  );
  const versions = useVersionsOf(stone);

  // Nothing is said before all of it was asked: a value is never shown without its layer.
  const [read, setRead] = useState(false);
  useEffect(() => {
    let here = true;
    const known = recordingSettingsStore.getState().settings !== null;
    // None of these rejects: what could not be read is missing, and the settings say so.
    Promise.all([
      refreshConfigLayers(),
      known ? refreshRecordingSettings() : ensureRecordingSettingsHydrated(),
      screen && ensureCaptureSourcesHydrated(),
      transcription && refreshTranscription(),
    ]).then(() => {
      if (here) setRead(true);
    });
    return () => {
      here = false;
    };
  }, [screen, transcription]);

  const said = useMemo(
    () =>
      read
        ? recordingSettings({
            settings,
            // The switch stands at `on` before it was read, too.
            sound: captureSourcesForStart().systemAudio === undefined ? null : heard,
            transcribes: status?.afterRecording ?? null,
            // A recording of the screen is kept in parts as one of sound is.
            has: { parts: screen || setup?.available === true, screen, transcription },
            files,
            everywhere,
            versions,
            setup,
            folders,
            drives,
            at,
            configuredBy,
            put,
          })
        : null,
    [
      read,
      settings,
      heard,
      status,
      screen,
      transcription,
      files,
      everywhere,
      versions,
      setup,
      folders,
      drives,
      at,
      configuredBy,
    ],
  );
  useEffect(() => {
    if (said !== null) giveSettings(ID, said);
  }, [said]);
  return null;
}
