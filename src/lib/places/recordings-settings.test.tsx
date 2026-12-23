/**
 * The settings of recordings on their stone (graph-modules E03 S4): opened by the stone's act, beside
 * keeper's own Settings section over the same stores, against a device that answers as Rust does.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";
import type { PlaceSetting, PlaceVm } from "@/components/graph-journey/places/contract";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import {
  DURATION_CAP_LABEL,
  RecordingSettingsControls,
} from "@/components/settings/recording-settings-controls";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import type { ConfigLayersVm, RecordingSettingsVm } from "@/lib/ipc/client";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { CONFIG_LAYERS_UNREADABLE, configLayersStore } from "@/lib/stores/config-layers";
import { resetRecordingAudioForTest, systemAudioEnabled } from "@/lib/stores/recording-audio";
import { resetCaptureSourcesForTest } from "@/lib/stores/recording-capture-sources";
import {
  recordingSettingsStore,
  resetRecordingSettingsForTest,
} from "@/lib/stores/recording-settings";
import { transcriptionStore } from "@/lib/stores/transcription";
import { accountVm } from "@/test/account-fixture";
import { areOpen, offerSettings, settingsStore, useSettingsHere } from "./module-settings";
import { recordingsHere } from "./recordings-here";
import { RecordingsSettings } from "./recordings-settings";

const device = vi.hoisted(() => ({
  configLayers: vi.fn(),
  recordingSettingsGet: vi.fn(),
  recordingSettingsSet: vi.fn(),
  recordingCaptureSourcesGet: vi.fn(),
  recordingCaptureSourcesSet: vi.fn(),
  transcriptionStatus: vi.fn(),
  transcriptionSettingsSet: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...device,
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

const SETUP: RecordingAudioSetupVm = {
  available: true,
  sentence: null,
  systemAudio: false,
  sources: [],
  destinations: [],
  lastProfileId: null,
};
const FILE = "your settings file, for every machine and folder";
const SERVER = "https://hq.example";
const AT = ["alpha", "beta"].map((domain) => ({ domain, server: SERVER, node: `${domain}-rec` }));
const refusal = (message: string) => ({
  code: "internal",
  message,
  accountId: null,
  retriable: false,
});

let stored: RecordingSettingsVm;
let transcribes: boolean;
const layers = (...keys: string[]): ConfigLayersVm => ({
  overrides: keys.map((key) => ({
    key,
    tier: "userGlobal",
    path: "/home/ada/.keeper/keeper.toml",
    folder: null,
    source: FILE,
  })),
  faults: [],
  mainFolder: null,
  summary: "",
});
const status = () => ({ afterRecording: transcribes, voicesDrives: [] });

/** The stone as a view with settings draws it, the fill the press mounts, and the Settings section. */
function Stone({ settings }: Pick<NodeSlotProps, "settings">) {
  const here = useSettingsHere("recordings");
  const open = useStore(settingsStore, (s) => areOpen(s.recordings));
  if (here === null) return null;
  const place: PlaceVm = {
    id: "recordings",
    title: "Recordings",
    icon: "mic",
    cloth: "red",
    folders: [],
    reading: { tone: "quiet", text: "2 saved" },
    face: here.face ?? { acts: [here.act], rows: [], empty: "Nothing recorded yet.", links: [] },
    ties: [],
  };
  return (
    <>
      <ul aria-label="Stones">
        <PlaceStone
          place={place}
          bounds={{ left: 0, top: 0, width: 615, height: 540 }}
          cutout="outcrop-water"
          onlyFresh={false}
          onOnlyFresh={() => {}}
          pin={null}
          returnedTo={null}
          onRow={() => {}}
          onTarget={() => {}}
          driveOf={() => undefined}
        />
      </ul>
      {open && <RecordingsSettings module="recordings" space="stone" at={AT} settings={settings} />}
      <section aria-label="Settings dialog">
        <RecordingSettingsControls />
      </section>
    </>
  );
}

const NONE: NodeSlotProps["settings"] = [];
const stone = () => screen.getByRole("list", { name: "Stones" });
const dialog = () => screen.getByRole("region", { name: "Settings dialog" });
const row = (id: string) =>
  stone().querySelector<HTMLElement>(`[data-setting="${id}"]`) as HTMLElement;
const said = () => settingsStore.getState().recordings as { settings: PlaceSetting[] };
const open = async (settings = NONE) => {
  render(<Stone settings={settings} />);
  fireEvent.click(within(stone()).getByRole("button", { name: "Settings" }));
  await within(stone()).findByRole("list", { name: "Settings" });
};
const length = () =>
  within(row("length")).getByRole("textbox", { name: "Length of a part minutes" });
const type = (input: HTMLElement, value: string) => {
  fireEvent.change(input, { target: { value } });
  fireEvent.blur(input);
};

beforeEach(() => {
  stored = {
    segmentMb: 500,
    durationCapMinutes: 30,
    destinationDir: "/home/ada/recordings",
    destinationKind: "folder",
    destinationProfileId: null,
    destinationProfileName: null,
    fps: 30,
    codec: "h264",
    scalePercent: 100,
    echoCancellation: false,
    pathTemplate: "{yyyy} {slug}",
  };
  transcribes = true;
  let sound = { systemAudio: true, microphone: true, camera: true };
  device.configLayers.mockReset().mockImplementation(async () => layers());
  device.recordingSettingsGet.mockReset().mockImplementation(async () => stored);
  device.recordingSettingsSet.mockReset().mockImplementation(async (next: RecordingSettingsVm) => {
    stored = next;
    return next;
  });
  device.recordingCaptureSourcesGet.mockReset().mockImplementation(async () => sound);
  device.recordingCaptureSourcesSet.mockReset().mockImplementation(async (patch) => {
    sound = { ...sound, systemAudio: patch.systemAudio ?? sound.systemAudio };
    return sound;
  });
  device.transcriptionStatus.mockReset().mockImplementation(async () => status());
  device.transcriptionSettingsSet.mockReset().mockImplementation(async (_, after) => {
    transcribes = after;
    return status();
  });
  resetRecordingSettingsForTest();
  resetRecordingAudioForTest();
  resetCaptureSourcesForTest();
  configLayersStore.setState({ layers: null, error: null });
  transcriptionStore.setState({ status: null, error: null, saving: false });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, recording: true, transcription: true },
  });
  recordingsHere.setState({
    folders: [
      { domain: "alpha", drive: "main", path: "media/recordings", link: null, profileId: null },
    ],
    drives: ["alpha", "beta"].map((domain) => ({
      domain,
      drive: "main",
      write: { writable: true, reason: null },
    })),
    setup: SETUP,
  });
  vi.mocked(toast.error).mockClear();
  offerSettings(["recordings"]);
});
afterEach(() => {
  cleanup();
  offerSettings([]);
});

describe("the settings of recordings on their stone (E03-REQ-13)", () => {
  it("are read by the press that opens them, and not before", async () => {
    render(<Stone settings={NONE} />);
    expect(device.configLayers).not.toHaveBeenCalled();
    const press = within(stone()).getByRole("button", { name: "Settings" });
    press.focus();
    fireEvent.click(press);
    await within(stone()).findByRole("list", { name: "Settings" });
    expect(device.configLayers).toHaveBeenCalledTimes(1);
    expect(said().settings.map(({ label, value }) => [label, value])).toEqual([
      ["Length of a part", "30 minutes"],
      ["Size of a part", "500 MB"],
      ["Computer sound in screen recordings", "On"],
      ["Transcribe in drives that keep voices", "On"],
      ["Folder in alpha", "media › recordings"],
      ["Folder in beta", "None found"],
    ]);
    // The keys go on in the first of them.
    expect(length()).toHaveFocus();
  });

  it("change the length of a part to 20 minutes, there and in the Settings section", async () => {
    await open();
    type(length(), "20");
    await waitFor(() => expect(row("length")).toHaveTextContent("this device"));
    expect(length()).toHaveValue("20");
    expect(recordingSettingsStore.getState().settings?.durationCapMinutes).toBe(20);
    expect(within(dialog()).getByLabelText(DURATION_CAP_LABEL)).toHaveValue(20);
    // Nothing else of the settings moved.
    expect(device.recordingSettingsSet.mock.calls).toEqual([
      [expect.objectContaining({ durationCapMinutes: 20, segmentMb: 500, fps: 30 })],
    ]);
  });

  it("say all your devices while an account carries them, and a folder is this device's alone", async () => {
    accountStore.setState({ vm: accountVm({ state: "ready", revision: 1 }) });
    try {
      await open();
      type(length(), "20");
      await waitFor(() => expect(row("length")).toHaveTextContent("all your devices"));
      expect(row("size")).toHaveTextContent("keeper's own");
      expect(said().settings.find(({ id }) => id === "folder:alpha")?.layer).toBe("this device");
    } finally {
      act(() => accountStore.setState({ vm: NO_ACCOUNT }));
    }
    // Signed out, they are this device's again.
    await waitFor(() => expect(row("length")).toHaveTextContent("this device"));
  });

  it("show what the Settings section changes", async () => {
    await open();
    const field = within(dialog()).getByLabelText(DURATION_CAP_LABEL);
    fireEvent.change(field, { target: { value: "45" } });
    fireEvent.blur(field);
    await waitFor(() => expect(length()).toHaveValue("45"));
  });

  it("keep the old value when keeper refuses the new one, and say why", async () => {
    device.recordingSettingsSet.mockRejectedValue(refusal("The disk is full."));
    await open();
    type(length(), "20");
    expect(await within(row("length")).findByRole("alert")).toHaveTextContent("The disk is full.");
    expect(length()).toHaveValue("30");
    expect(row("length")).toHaveTextContent("keeper's own");
    expect(within(dialog()).getByLabelText(DURATION_CAP_LABEL)).toHaveValue(30);
  });

  it("turn the sound and the transcript off and on, each by its own store", async () => {
    await open();
    const sound = within(row("sound")).getByRole("switch");
    const transcribe = within(row("transcribe")).getByRole("switch");
    fireEvent.click(sound);
    fireEvent.click(transcribe);
    await waitFor(() => expect(transcribe).not.toBeChecked());
    expect(sound).not.toBeChecked();
    expect(systemAudioEnabled()).toBe(false);
    expect(transcriptionStore.getState().status?.afterRecording).toBe(false);
    for (const id of ["sound", "transcribe"]) expect(row(id)).toHaveTextContent("this device");
  });

  it("leave a switch where it was when keeper refuses it, and say why", async () => {
    device.recordingCaptureSourcesSet.mockRejectedValue(refusal("The disk is full."));
    device.transcriptionSettingsSet.mockRejectedValue(refusal("No model is here."));
    await open();
    for (const [id, why] of [
      ["sound", "The disk is full."],
      ["transcribe", "No model is here."],
    ]) {
      fireEvent.click(within(row(id)).getByRole("switch"));
      expect(await within(row(id)).findByRole("alert")).toHaveTextContent(why);
      expect(within(row(id)).getByRole("switch")).toBeChecked();
    }
    expect(systemAudioEnabled()).toBe(true);
  });

  it("show no switch that nothing on this device follows", async () => {
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
    await open();
    expect(said().settings.map(({ id }) => id)).toEqual([
      "length",
      "size",
      "folder:alpha",
      "folder:beta",
    ]);
    expect(device.transcriptionStatus).not.toHaveBeenCalled();
  });

  it("say what could not be read, and show the rest", async () => {
    device.recordingSettingsGet.mockRejectedValue(refusal("no"));
    device.recordingCaptureSourcesGet.mockRejectedValue(refusal("no"));
    device.transcriptionStatus.mockRejectedValue(refusal("no"));
    device.configLayers.mockRejectedValue(refusal("no"));
    await open();
    expect(said().settings.map(({ id }) => id)).toEqual(["folder:alpha", "folder:beta"]);
    const face = stone();
    for (const sentence of [
      "The recording settings could not be read.",
      "Which sound is kept could not be read.",
      "Whether recordings are transcribed could not be read.",
      CONFIG_LAYERS_UNREADABLE,
    ]) {
      expect(face).toHaveTextContent(sentence);
    }
  });

  it("name the folder this device records into where a drive's listing has none", async () => {
    const into = (domain: string) => ({
      profileId: `files-${domain}`,
      domain,
      drive: "main",
      name: "main",
      folder: "media/calls",
    });
    // gamma has no node of recordings: it is not on this stone.
    const setup = { ...SETUP, destinations: [into("alpha"), into("beta"), into("gamma")] };
    recordingsHere.setState({ setup });
    await open();
    const folders = () =>
      said()
        .settings.filter(({ control }) => control === null)
        .map(({ label, value }) => [label, value]);
    expect(folders()).toEqual([
      ["Folder in alpha", "media › recordings"],
      ["Folder in beta", "media › calls"],
    ]);
    // Not asked yet: none is said to be missing.
    act(() => recordingsHere.setState({ setup: null, drives: [] }));
    expect(folders()).toEqual([["Folder in alpha", "media › recordings"]]);
  });

  it("say of a drive that could not be read that its folder is not known, and name a drive's top", async () => {
    recordingsHere.setState(({ folders, drives }) => ({
      folders: folders.map((one) => ({ ...one, path: "" })),
      drives: drives.map((one) => ({ ...one, unread: one.domain === "beta" })),
    }));
    await open();
    expect(row("folder:alpha")).toHaveTextContent("The drive's top folder");
    expect(row("folder:beta")).toHaveTextContent("Not read");
    expect(row("folder:beta")).toHaveTextContent("not known");
    expect(row("folder:beta")).not.toHaveTextContent("keeper's own");
  });

  it("have no length and size of a part where nothing is recorded", async () => {
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
    recordingsHere.setState({ setup: { ...SETUP, available: false } });
    await open();
    expect(said().settings.map(({ id }) => id)).toEqual(["folder:alpha", "folder:beta"]);
    expect(stone()).not.toHaveTextContent("kept in parts");
  });

  it("say a refusal that comes once they are closed", async () => {
    let refuse = () => {};
    device.recordingSettingsSet.mockImplementation(
      () =>
        new Promise((_, reject) => {
          refuse = () => reject(refusal("The disk is full."));
        }),
    );
    await open();
    type(length(), "20");
    fireEvent.click(within(stone()).getByRole("button", { name: "Done" }));
    expect(within(stone()).queryByRole("list", { name: "Settings" })).toBeNull();
    await waitFor(() => expect(device.recordingSettingsSet).toHaveBeenCalledTimes(1));
    expect(toast.error).not.toHaveBeenCalled();
    await act(async () => refuse());
    expect(toast.error).toHaveBeenCalledExactlyOnceWith("Length of a part: The disk is full.");
    expect(recordingSettingsStore.getState().settings?.durationCapMinutes).toBe(30);
  });

  it("write one number after the other, so a refused one takes nothing of the one before", async () => {
    let accept = () => {};
    device.recordingSettingsSet
      .mockImplementationOnce(
        (next: RecordingSettingsVm) =>
          new Promise((resolve) => {
            accept = () => resolve(next);
          }),
      )
      .mockRejectedValueOnce(refusal("The disk is full."));
    await open();
    type(length(), "20");
    const size = within(row("size")).getByRole("textbox");
    type(size, "250");
    await act(async () => {});
    expect(device.recordingSettingsSet).toHaveBeenCalledTimes(1);
    await act(async () => accept());
    expect(await within(row("size")).findByRole("alert")).toHaveTextContent("The disk is full.");
    expect(length()).toHaveValue("20");
    expect(size).toHaveValue("500");
    expect(recordingSettingsStore.getState().settings).toMatchObject({
      durationCapMinutes: 20,
      segmentMb: 500,
    });
  });

  it("lead to the nodes that configure recordings, and stand without one", async () => {
    await open([{ ...AT[0], node: "alpha-set", title: "How recordings are kept" }]);
    expect(settingsStore.getState().recordings).toMatchObject({
      links: [
        {
          verb: "Configures",
          inward: true,
          title: "How recordings are kept",
          drive: { domain: "alpha", server: SERVER },
          target: { to: "node", link: "keeper://d/alpha/node/alpha-set" },
        },
      ],
    });
    cleanup();
    act(() => offerSettings([]));
    act(() => offerSettings(["recordings"]));
    await open();
    expect(settingsStore.getState().recordings).toMatchObject({ links: [] });
    expect(length()).toBeInTheDocument();
  });

  it("are closed by Done and by Escape, and the focus is on the act again", async () => {
    await open();
    fireEvent.click(within(stone()).getByRole("button", { name: "Done" }));
    expect(within(stone()).getByRole("button", { name: "Settings" })).toHaveFocus();
    fireEvent.click(within(stone()).getByRole("button", { name: "Settings" }));
    await within(stone()).findByRole("list", { name: "Settings" });
    fireEvent.change(length(), { target: { value: "2" } });
    // First what was typed, then the settings.
    fireEvent.keyDown(length(), { key: "Escape" });
    expect(length()).toHaveValue("30");
    fireEvent.keyDown(length(), { key: "Escape" });
    expect(within(stone()).queryByRole("list", { name: "Settings" })).toBeNull();
    expect(device.recordingSettingsSet).not.toHaveBeenCalled();
  });
});

describe("whose each value is (E03-REQ-14, E03-REQ-15)", () => {
  it("is said beside it: set here, never set, set by a file", async () => {
    stored = { ...stored, durationCapMinutes: 20 };
    device.configLayers.mockImplementation(async () => layers("transcription.after_recording"));
    await open();
    expect(row("length")).toHaveTextContent("this device");
    expect(row("size")).toHaveTextContent("keeper's own");
    expect(row("transcribe")).toHaveTextContent(FILE);
    expect(row("folder:alpha")).toHaveTextContent("this device");
    expect(row("folder:beta")).toHaveTextContent("keeper's own");
  });

  it("turns the control off where a file decides, which names the file's layer", async () => {
    stored = { ...stored, segmentMb: 250 };
    device.configLayers.mockImplementation(async () =>
      layers("recording.segment_mb", "recording.system_audio"),
    );
    await open();
    const size = within(row("size")).getByRole("textbox");
    const sound = within(row("sound")).getByRole("switch");
    for (const control of [size, sound]) {
      expect(control).toHaveAttribute("aria-disabled", "true");
      expect(control).toHaveAccessibleDescription(
        `${FILE} It is set there, so it cannot be changed here.`,
      );
    }
    expect(size).toHaveAttribute("readonly");
    expect(size).toHaveValue("250");
    fireEvent.click(sound);
    expect(device.recordingCaptureSourcesSet).not.toHaveBeenCalled();
    // The others are not in it.
    expect(length()).not.toHaveAttribute("aria-disabled");
  });

  it("is read again each time they are opened", async () => {
    await open();
    expect(row("size")).toHaveTextContent("keeper's own");
    fireEvent.click(within(stone()).getByRole("button", { name: "Done" }));
    stored = { ...stored, segmentMb: 250 };
    device.configLayers.mockImplementation(async () => layers("recording.segment_mb"));
    fireEvent.click(within(stone()).getByRole("button", { name: "Settings" }));
    await within(stone()).findByRole("list", { name: "Settings" });
    expect(row("size")).toHaveTextContent(FILE);
    expect(within(row("size")).getByRole("textbox")).toHaveValue("250");
  });
});
