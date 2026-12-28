/**
 * What starts a recording on the stone (graph-modules E03 S3): the drives it offers, the one it takes by
 * itself, why it is off, and that a start goes into the drive the person chose. `recordings.test.tsx`
 * has the rest of the question, beside the view that puts it on the stone. No sound is recorded: the
 * device is a stand-in.
 */
import { act, cleanup, render } from "@testing-library/react";
import { createElement } from "react";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import type { RecordingAudioDestinationVm } from "@/lib/ipc/gen/RecordingAudioDestinationVm";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import type { DriveAsked, DriveFolder } from "./drive-folders";
import { createsStore, showPlaces } from "./published";
import {
  type NewRecordingState,
  newRecording,
  type RecordingAsk,
  RecordingsCreate,
} from "./recordings-create";
import { forgetRecordingsHere, readRecordingSetup, recordingsHere } from "./recordings-here";

const device = vi.hoisted(() => ({ recordingAudioSetup: vi.fn(), recordingAudioStart: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...device,
}));

const takes = (domain: string, drive = "main"): RecordingAudioDestinationVm => ({
  profileId: `files-${domain}${drive === "main" ? "" : `-${drive}`}`,
  domain,
  drive,
  name: drive,
  folder: "media/recordings",
});
const SETUP: RecordingAudioSetupVm = {
  available: true,
  sentence: null,
  systemAudio: false,
  sources: [{ id: "mic-1", name: "Desk microphone", isDefault: true }],
  destinations: [takes("alpha"), takes("beta")],
  lastProfileId: null,
};
const node = (domain: string) => ({ domain, server: "https://hq.example", node: `${domain}-rec` });
const STONE = [node("alpha"), node("beta")];
const drive = (domain: string, reason: string | null = null, name = "main"): DriveAsked => ({
  domain,
  drive: name,
  write: { writable: reason === null, reason },
});
/** `here`: the drive has a folder on this device, so its listing gives an id to write by. */
const kept = (domain: string, here = true): DriveFolder => ({
  domain,
  drive: "main",
  path: "media/recordings",
  link: `keeper://d/${domain}/node/kept`,
  profileId: here ? `files-${domain}` : null,
});
const NO_FOLDER =
  "beta has no recordings folder here that keeper can write into. Give it one in Files.";
const ASK: RecordingAsk = { title: "", profileId: null, sourceId: null, systemAudio: false };

function create(parts: Partial<NewRecordingState>) {
  return newRecording({
    at: STONE,
    setup: SETUP,
    folders: [],
    drives: [drive("alpha"), drive("beta")],
    ask: null,
    do: {
      ask: () => null,
      change: () => {},
      cancel: () => {},
      close: () => {},
      start: async () => null,
    },
    ...parts,
  });
}
/** What is asked: the drives as they are offered, the one taken, the lead, and why Start is off. */
function asked(parts: Partial<NewRecordingState>) {
  const { asks } = create({ ask: ASK, ...parts });
  if (asks === null) throw new Error("nothing is asked");
  const at = asks.choices?.find(({ id }) => id === "drive");
  return {
    drives: at?.options.map(({ label, off }) => [label, off]),
    value: at?.value,
    lead: asks.lead,
    off: asks.acts[0].off,
  };
}

describe("the drive a recording goes into (E03-REQ-11)", () => {
  it("is the one recorded into last where that stands on the stone, else the stone's first", () => {
    expect(asked({ setup: { ...SETUP, lastProfileId: "files-beta" } }).value).toBe("files-beta");
    expect(asked({}).value).toBe("files-alpha");
    const elsewhere = {
      ...SETUP,
      destinations: [takes("gamma"), takes("alpha"), takes("beta")],
      lastProfileId: "files-gamma",
    };
    // The last one is on this device, and on another stone: it is neither taken nor offered here.
    expect(asked({ setup: elsewhere })).toMatchObject({
      value: "files-alpha",
      drives: [
        ["alpha", null],
        ["beta", null],
      ],
      lead: "It goes into alpha › media › recordings.",
      off: null,
    });
    // The stone's first, whatever order this device lists its drives in.
    expect(asked({ setup: elsewhere, at: [...STONE].reverse() }).value).toBe("files-beta");
  });

  it("is never swapped for another when the one the person chose is gone", () => {
    const gone = { ...SETUP, destinations: [takes("alpha")] };
    const said = asked({ setup: gone, ask: { ...ASK, profileId: "files-beta" } });
    expect(said).toMatchObject({
      value: null,
      lead: "Choose where it goes.",
      off: "Choose where it goes.",
    });
  });

  it("may be any this device records into while no drive has a node of the module", () => {
    expect(asked({ at: [], folders: [kept("alpha")] }).drives).toEqual([
      ["alpha", null],
      ["beta", null],
    ]);
  });

  it("may be one the stone has by its folder, beside those with a node, and any drive of a domain", () => {
    const setup = {
      ...SETUP,
      destinations: [takes("beta"), takes("alpha", "old"), takes("alpha")],
    };
    const drives = [drive("alpha"), drive("alpha", null, "old"), drive("beta")];
    expect(asked({ at: [node("alpha")], setup, drives, folders: [kept("beta")] }).drives).toEqual([
      ["alpha, old", null],
      ["alpha, main", null],
      ["beta", null],
    ]);
  });
});

describe("a recording that cannot be started (E03-REQ-12)", () => {
  it("is off with one sentence: no drive that keeps recordings, no microphone, no sound at all", () => {
    const why = (setup: Partial<RecordingAudioSetupVm>, parts: Partial<NewRecordingState> = {}) => {
      const { act, why } = create({ setup: { ...SETUP, ...setup }, ...parts });
      // Read on the stone too, not only where the act is pointed at.
      expect(why).toBe(act.off ?? null);
      return why;
    };
    expect(why({})).toBeNull();
    expect(why({ destinations: [] }, { at: [] })).toBe(
      "No drive here keeps recordings. Give one a recordings folder in Files.",
    );
    expect(why({ destinations: [] }, { at: [node("beta")] })).toBe(NO_FOLDER);
    expect(why({ sources: [] })).toBe("No microphone is connected.");
    expect(why({ available: false, sentence: "no sound server answers" })).toBe(
      "No sound server answers.",
    );
    // Another drive of this device could: it is not on this stone.
    const drives = [drive("alpha", "This drive is a read-only copy."), drive("beta")];
    expect(why({ destinations: [takes("beta")] }, { at: [node("alpha")], drives })).toBe(
      "alpha: This drive is a read-only copy.",
    );
  });

  it("says for each drive of the stone why it cannot, where none can", () => {
    const { act } = create({
      setup: { ...SETUP, destinations: [] },
      drives: [drive("alpha", "This drive is a read-only copy."), drive("beta")],
    });
    expect(act.off).toBe(
      `No drive here can take a recording now. alpha: This drive is a read-only copy. ${NO_FOLDER}`,
    );
  });

  it("names the domain alone where several of its drives are here and none takes a recording", () => {
    const { act } = create({
      at: [node("beta")],
      setup: { ...SETUP, destinations: [] },
      drives: [drive("beta", "This drive is a read-only copy.", "logs"), drive("beta")],
    });
    expect(act.off).toBe(NO_FOLDER);
  });

  it("waits for this device's answer, and then the act says no more", () => {
    const { act, why } = create({ setup: null });
    expect([act.off, why]).toEqual(["Asking this device what it can record.", null]);
    expect(create({}).act.off).toBeNull();
  });

  it("records what the computer plays without a microphone, and only that", () => {
    const setup = { ...SETUP, sources: [], systemAudio: true };
    expect(create({ setup }).act.off).toBeNull();
    const { off, lead } = asked({ setup });
    expect(off).toBe(
      "No microphone is connected. Choose the computer's sound to record that alone.",
    );
    expect(lead).toBe(off);
    expect(asked({ setup, ask: { ...ASK, systemAudio: true } })).toMatchObject({
      off: null,
      lead: "It goes into alpha › media › recordings.",
    });
  });

  it.each<[string, Partial<NewRecordingState>, string]>([
    [
      "can only be read",
      { drives: [drive("alpha"), drive("beta", "This drive is a read-only copy.")] },
      "beta: This drive is a read-only copy.",
    ],
    ["has no recordings folder", {}, NO_FOLDER],
    [
      "keeps its files on the server alone",
      { folders: [kept("beta", false)] },
      "beta keeps no files on this device. Choose a folder for it in Files.",
    ],
    [
      "has a folder this device cannot write",
      { folders: [kept("beta")] },
      "keeper cannot write into the recordings folder of beta on this device.",
    ],
    [
      "keeper does not know here",
      { drives: [drive("alpha")] },
      "keeper has not found beta on this device.",
    ],
    // Also while the drives are being read: the sentence is true then too.
    ["was not read yet", { drives: [] }, "keeper has not found beta on this device."],
  ])("lists a drive that %s, off, with its reason, and takes the other", (_, parts, off) => {
    const setup = { ...SETUP, destinations: [takes("alpha")], lastProfileId: null };
    expect(asked({ setup, ...parts })).toMatchObject({
      drives: [
        ["alpha", null],
        ["beta", off],
      ],
      value: "files-alpha",
      off: null,
    });
    expect(create({ setup, ...parts }).act.off).toBeNull();
  });
});

describe("a laptop's own microphone under a closed lid", () => {
  const OWN = { id: "own", name: "MacBook Air Microphone", isDefault: true, isOff: true };
  const setup = {
    ...SETUP,
    sources: [{ ...OWN, id: "usb", name: "Desk", isOff: false, isDefault: false }, OWN],
  };
  const start = (parts: Partial<NewRecordingState>) => {
    const { asks } = create({ ask: ASK, setup, ...parts });
    return [asks?.lead, asks?.acts[0].label, asks?.acts[0].off];
  };

  it("is said before Start, and refuses nobody", () => {
    expect(start({})).toEqual([
      "The lid is closed. It switches “MacBook Air Microphone” off. Open the lid or choose another microphone.",
      "Start anyway",
      null,
    ]);
    const plain = ["It goes into alpha › media › recordings.", "Start", null];
    expect(start({ ask: { ...ASK, sourceId: "usb" } })).toEqual(plain);
    expect(start({ setup: { ...setup, sources: [{ ...OWN, isOff: false }] } })).toEqual(plain);
  });
});

describe("the fill recordings.create", () => {
  const said = () => {
    const create = createsStore.getState().recordings;
    if (create == null) throw new Error("the fill says nothing");
    return create;
  };
  const press = async (id: string) => {
    const { act: main, asks } = said();
    const found = [main, ...(asks?.acts ?? [])].find((one) => one.id === id);
    let answer: string | null | undefined;
    await act(async () => {
      answer = await found?.run();
    });
    return answer;
  };
  const choose = (choice: string, id: string) =>
    said()
      .asks?.choices?.find((one) => one.id === choice)
      ?.choose(id);
  const mount = async () => {
    recordingsHere.setState({ drives: [drive("alpha"), drive("beta")] });
    const view = render(createElement(RecordingsCreate, { at: STONE }));
    await act(async () => readRecordingSetup());
    return view;
  };

  beforeEach(() => {
    device.recordingAudioSetup.mockReset().mockResolvedValue(SETUP);
    device.recordingAudioStart
      .mockReset()
      .mockResolvedValue({ ...IDLE_RECORDING_STATUS, state: "preflight" });
  });
  afterEach(() => {
    cleanup();
    showPlaces([]);
    forgetRecordingsHere();
  });

  it("starts into beta when beta was chosen, and says the session it started (E03-REQ-11)", async () => {
    await mount();
    await press("new");
    await act(async () => choose("drive", "files-beta"));
    expect(said().asks?.lead).toBe("It goes into beta › media › recordings.");
    expect(await press("start")).toBeNull();
    expect(device.recordingAudioStart).toHaveBeenCalledExactlyOnceWith({
      profileId: "files-beta",
      title: null,
      sourceId: null,
      systemAudio: false,
    });
    expect(recordingsHere.getState().started?.state).toBe("preflight");
    expect(said().asks).toBeNull();
  });

  it("starts what was chosen last, though the stone was not drawn again since", async () => {
    await mount();
    await press("new");
    const start = said().asks?.acts[0];
    await act(async () => {
      choose("drive", "files-beta");
      said().asks?.fields?.[0].change("Harbor call");
      await start?.run();
    });
    expect(device.recordingAudioStart.mock.calls[0][0]).toMatchObject({
      profileId: "files-beta",
      title: "Harbor call",
    });
  });

  it("speaks of a closed lid no longer than it is closed", async () => {
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const lid = (isOff: boolean) => ({
      ...SETUP,
      sources: [{ id: "own", name: "Own", isDefault: true, isOff }],
    });
    device.recordingAudioSetup.mockResolvedValue(lid(true));
    await mount();
    await press("new");
    expect(said().asks?.lead).toContain("The lid is closed.");
    device.recordingAudioSetup.mockResolvedValue(lid(false));
    await act(async () => vi.advanceTimersByTimeAsync(3_000));
    expect(said().asks?.lead).toBe("It goes into alpha › media › recordings.");
    const asked = device.recordingAudioSetup.mock.calls.length;
    await act(async () => vi.advanceTimersByTimeAsync(30_000));
    expect(device.recordingAudioSetup).toHaveBeenCalledTimes(asked);
  });

  it("starts nothing when the chosen drive went away meanwhile, and says so", async () => {
    await mount();
    await press("new");
    await act(async () => choose("drive", "files-beta"));
    device.recordingAudioSetup.mockResolvedValue({ ...SETUP, destinations: [takes("alpha")] });
    await act(async () => readRecordingSetup());
    expect(await press("start")).toBe("Choose where it goes.");
    expect(device.recordingAudioStart).not.toHaveBeenCalled();
    expect(said().asks?.lead).toBe("Choose where it goes.");
  });

  it("asks again what can be recorded as the choices open, and when somebody looks at one that is off", async () => {
    device.recordingAudioSetup.mockResolvedValue({ ...SETUP, sources: [] });
    await mount();
    expect(said().act.off).toBe("No microphone is connected.");
    device.recordingAudioSetup.mockResolvedValue(SETUP);
    await act(async () => showPlaces(["recordings"]));
    expect(said().act.off).toBeNull();
    const before = device.recordingAudioSetup.mock.calls.length;
    await act(async () => showPlaces([]));
    await act(async () => showPlaces(["recordings"]));
    expect(device.recordingAudioSetup).toHaveBeenCalledTimes(before);
    await press("new");
    expect(device.recordingAudioSetup).toHaveBeenCalledTimes(before + 1);
  });

  it("asks again when the drives come after the answer, so no reason outlives its cause", async () => {
    device.recordingAudioSetup.mockResolvedValue({ ...SETUP, destinations: [takes("alpha")] });
    await mount();
    await act(async () => showPlaces(["recordings"]));
    const before = device.recordingAudioSetup.mock.calls.length;
    device.recordingAudioSetup.mockResolvedValue(SETUP);
    await act(async () => recordingsHere.setState({ folders: [kept("alpha"), kept("beta")] }));
    expect(device.recordingAudioSetup).toHaveBeenCalledTimes(before + 1);
    await press("new");
    expect(said().asks?.choices?.[0].options.map(({ off }) => off)).toEqual([null, null]);
    // All of them can: other drives are no reason to ask any more.
    const then = device.recordingAudioSetup.mock.calls.length;
    await act(async () => recordingsHere.setState({ folders: [kept("alpha")] }));
    expect(device.recordingAudioSetup).toHaveBeenCalledTimes(then);
  });

  it("never moves the first choice to another drive while the question is open", async () => {
    const gamma = { ...SETUP, destinations: [takes("gamma"), takes("alpha")] };
    device.recordingAudioSetup.mockResolvedValue({ ...gamma, lastProfileId: "files-gamma" });
    recordingsHere.setState({ drives: [drive("alpha"), drive("gamma")] });
    // No node is known yet, so any drive may be offered.
    const { rerender } = render(createElement(RecordingsCreate, { at: [] }));
    await act(async () => readRecordingSetup());
    await press("new");
    expect(said().asks?.lead).toBe("It goes into gamma › media › recordings.");
    rerender(createElement(RecordingsCreate, { at: [node("alpha")] }));
    expect(said().asks?.lead).toBe("Choose where it goes.");
    expect(await press("start")).toBe("Choose where it goes.");
    expect(device.recordingAudioStart).not.toHaveBeenCalled();
  });

  it("forgets the question when Recordings leave the map", async () => {
    await mount();
    await press("new");
    await act(async () => forgetRecordingsHere());
    await act(async () => readRecordingSetup());
    expect(said().act.off).toBeNull();
    expect(said().asks).toBeNull();
  });

  it("goes by the newest answer, whichever comes last", async () => {
    await mount();
    const answers: ((setup: RecordingAudioSetupVm) => void)[] = [];
    device.recordingAudioSetup.mockImplementation(
      () => new Promise((resolve) => void answers.push(resolve)),
    );
    readRecordingSetup();
    readRecordingSetup();
    await act(async () => answers[1](SETUP));
    await act(async () => answers[0]({ ...SETUP, sources: [] }));
    expect(said().act.off).toBeNull();
  });

  it("goes with the map, and an answer that comes later says nothing", async () => {
    let answer = (_: RecordingAudioSetupVm) => {};
    device.recordingAudioSetup.mockImplementation(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const { unmount } = await mount();
    unmount();
    forgetRecordingsHere();
    expect(createsStore.getState().recordings).toBeNull();
    await act(async () => answer(SETUP));
    expect(recordingsHere.getState().setup).toBeNull();
  });

  it("opens the prepared form with a named drive chosen without starting (C3-REQ-03)", async () => {
    await mount();
    expect(said().drives).toEqual(["alpha", "beta"]);
    let refusal: string | null | undefined;
    await act(async () => {
      refusal = said().open?.("beta");
    });
    expect(refusal).toBeNull();
    expect(said().asks?.lead).toBe("It goes into beta › media › recordings.");
    expect(said().asks?.choices?.find(({ id }) => id === "drive")?.value).toBe("files-beta");
    // Enter opens the prepared form; the person starts it.
    expect(device.recordingAudioStart).not.toHaveBeenCalled();

    let missing: string | null | undefined;
    await act(async () => {
      missing = said().open?.("gamma");
    });
    expect(missing).toContain("gamma");
  });

  it("only offers drives whose nodes are present for Tab completion (INV-1, CV/AD-6)", async () => {
    recordingsHere.setState({ drives: [drive("alpha"), drive("beta")] });
    render(createElement(RecordingsCreate, { at: [node("alpha")] }));
    await act(async () => readRecordingSetup());
    expect(said().drives).toEqual(["alpha"]);
  });
});
