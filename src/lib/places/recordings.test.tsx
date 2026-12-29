/**
 * Recordings on the map (E06-REQ-14, E06-REQ-12): every state's reading, lead, acts and rows over
 * the pure function, then the feed against a device that answers as Rust does. What starts one is the
 * module's other fill, beside the view here as on the map; its own rules are `recordings-create.test.ts`.
 */
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { IDLE_RECORDING_STATUS, recordedMsAt } from "@/hooks/use-recording-session";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { RecordingHitVm, RecordingStatusVm } from "@/lib/ipc/client";
import type { RecordingAlarmKind } from "@/lib/ipc/gen/RecordingAlarmKind";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
import { homeVm } from "@/test/home-vm";
import type { DriveFolder } from "./drive-folders";
import { giveSettings, offerSettings, settingsStore } from "./module-settings";
import { needOf } from "./needs-the-person";
import { drawnStore, publishedStore, showPlaces } from "./published";
import {
  IDLE_POLL_MS,
  lengthOf,
  levelOf,
  loadRecordingsStoneBody,
  RecordingsPlace,
  type RecordingsState,
  recordingsVm,
  type SavedRecording,
  SPOKEN_LAG_MS,
  spokenTime,
} from "./recordings";
import { type NewRecordingState, newRecording, RecordingsCreate } from "./recordings-create";
import { recordingsHere } from "./recordings-here";
import { LIST_STANDS_MS } from "./recordings-saved";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "./requested-place";
import { NOT_READ } from "./sync-state";

const NOW = Date.UTC(2026, 11, 22, 14, 0);
const ROOT = "/home/ada/tgdrive/40-media/recordings";
const FOLDER = `${ROOT}/2026/harbor-call`;
const LINK = "keeper://d/tgdrive/node/rec1";

const status = (parts: Partial<RecordingStatusVm>): RecordingStatusVm => ({
  ...IDLE_RECORDING_STATUS,
  ...parts,
});
/** A live session that has recorded 12:41, 41 seconds of it in the current run. */
const LIVE = status({
  state: "recording",
  outputPath: FOLDER,
  startedAtEpochMs: NOW - 900_000,
  clock: { recordedMs: 720_000, runningSinceEpochMs: NOW - 41_000, canPause: true },
});
const PAUSED = status({
  ...LIVE,
  clock: { recordedMs: 761_000, runningSinceEpochMs: null, canPause: true },
});

const SETUP: RecordingAudioSetupVm = {
  available: true,
  sentence: null,
  systemAudio: true,
  sources: [
    { id: "mic-1", name: "Built-in microphone", isDefault: true },
    { id: "mic-2", name: "USB microphone", isDefault: false },
  ],
  destinations: [
    {
      profileId: "files-tg",
      domain: "tgdrive",
      drive: "main",
      name: "main",
      folder: "40-media/recordings",
    },
    {
      profileId: "files-ne",
      domain: "neuradrive",
      drive: "main",
      name: "main",
      folder: "recordings",
    },
  ],
  lastProfileId: "files-ne",
};
const NOTHING: RecordingAudioSetupVm = {
  ...SETUP,
  available: false,
  sentence: "no sound server answers on this device",
  sources: [],
  destinations: [],
};
const PROFILES = [
  {
    id: "files-tg",
    name: "main",
    recordingsRoot: ROOT,
    subfolder: "40-media/recordings",
  },
  {
    id: "files-ne",
    name: "main",
    recordingsRoot: "/home/ada/neuradrive/recordings",
    subfolder: "recordings",
  },
];
const FOLDERS: DriveFolder[] = [
  {
    domain: "tgdrive",
    drive: "main",
    path: "40-media/recordings",
    link: LINK,
    profileId: "files-tg",
  },
];

/** As on a real device: every drive's own name is `main`, and its domain is what tells it apart. */
const OPEN = { writable: true, reason: null };
const DRIVES = ["tgdrive", "neuradrive", "makidrive"].map((domain) => ({
  domain,
  drive: "main",
  write: OPEN,
}));

const hit = (id: string, parts: Partial<SavedRecording> = {}): SavedRecording => ({
  sessionId: id,
  relativePath: `2026/${id}`,
  absolutePath: `${ROOT}/2026/${id}`,
  title: id,
  startedTs: NOW - 7_200_000,
  endedTs: NOW - 4_320_000,
  durationMs: 2_880_000,
  totalBytes: 40_000_000,
  durability: "local",
  tags: [],
  playablePath: `${ROOT}/2026/${id}/audio-0001.m4a`,
  transcript: null,
  transcribable: false,
  profileId: "files-tg",
  ...parts,
});

const deeds = () => ({
  ask: vi.fn(() => null),
  change: vi.fn(),
  cancel: vi.fn(),
  close: vi.fn(),
  start: vi.fn(async () => null),
  pause: vi.fn(async () => null),
  resume: vi.fn(async () => null),
  finish: vi.fn(async () => null),
  dismiss: vi.fn(async () => null),
  quiet: vi.fn(async () => null),
  reveal: vi.fn(async () => null),
  find: vi.fn(() => null),
  findOnStone: vi.fn(),
  back: vi.fn(),
  leave: vi.fn(),
  room: vi.fn(() => null),
  only: vi.fn(),
});

/** A state of the stone: `ask` is the other fill's, which says `create` from the same device. */
type Stone = Partial<
  Omit<RecordingsState, "drives" | "do"> &
    Pick<NewRecordingState, "ask" | "drives"> & { do: ReturnType<typeof deeds> }
>;

function vm({ ask = null, ...parts }: Stone): PlaceVm | null {
  const at = parts.status ?? IDLE_RECORDING_STATUS;
  const does = parts.do ?? deeds();
  return recordingsVm({
    status: at,
    recordedMs: recordedMsAt(at, NOW),
    level: null,
    warning: at.warning === null ? null : { text: at.warning, stands: false },
    title: null,
    profiles: PROFILES,
    folders: FOLDERS,
    drives: DRIVES,
    setup: SETUP,
    saved: { rows: [], total: 0 },
    create: newRecording({
      at: parts.at ?? [],
      setup: parts.setup === undefined ? SETUP : parts.setup,
      folders: parts.folders ?? FOLDERS,
      drives: parts.drives ?? DRIVES,
      ask,
      do: does,
    }),
    archive: false,
    canReveal: false,
    nowMs: NOW,
    do: does,
    ...parts,
  });
}
/** The place, where a test knows there is one. */
function here(parts: Stone): PlaceVm {
  const place = vm(parts);
  if (place === null) throw new Error("Recordings is not on the map");
  return place;
}
const acts = (place: PlaceVm) => place.face.acts.map(({ id, main }) => (main ? `${id}*` : id));

describe("what Recordings says", () => {
  it("is not there with nothing to record with and nothing recorded", () => {
    expect(vm({ setup: NOTHING })).toBeNull();
    // Until both were read it says that it is loading, and its flag keeps its place.
    for (const unread of [{ setup: null }, { saved: null }]) {
      expect(vm(unread)?.reading).toMatchObject({ text: "Loading", unknown: "yet" });
    }
  });

  it("offers its settings where a fill has them, and gives them the stone while they are open", () => {
    const act = { id: "settings", label: "Settings", run: () => null };
    const saved = { rows: [hit("a")], total: 1 };
    expect(acts(here({ saved, settings: { act, face: null } }))).toEqual(["new*", "settings"]);
    expect(acts(here({ saved, settings: null }))).toEqual(["new*"]);
    const face = { settings: [], acts: [], rows: [], empty: "", links: [], done: true };
    const open = here({ saved, settings: { act, face } });
    expect(open.face).toMatchObject(face);
    expect(open.reading.text).toBe("1 saved");
    // One that runs has the stone, whatever was open.
    const live = here({ status: LIVE, settings: { act, face } });
    expect(live.face.done).toBeUndefined();
    expect(acts(live)).not.toContain("settings");
  });

  it("offers a new one when nothing is saved, and counts what is", () => {
    const empty = here({});
    expect(empty.reading).toEqual({ tone: "quiet", text: "New", icon: "plus" });
    expect(empty.face.empty).toBe("Nothing recorded yet.");
    expect(acts(empty)).toEqual(["new*"]);
    expect(empty.folders).toEqual([LINK]);
    expect(empty.ties).toEqual([]);

    const some = here({ saved: { rows: [hit("a"), hit("b")], total: 12 }, archive: true });
    expect(some.reading).toEqual({ tone: "quiet", text: "12 saved" });
    expect(acts(some)).toEqual(["new*", "find"]);
    expect(some.face.note).toBe("The 2 newest of 12.");
    // The stone's own switch counts what is listed: it is told that this is not all.
    expect(some.face.total).toBe(12);
    // The act that would start one belongs to the stone: a flag starts nothing.
    expect(some.reading.act).toBeUndefined();
  });

  it("keeps what was recorded where nothing can be, and says why it cannot", () => {
    const place = here({ setup: NOTHING, saved: { rows: [hit("a")], total: 1 } });
    expect(place.reading.text).toBe("1 saved");
    expect(place.face.acts[0].off).toBe("No sound server answers on this device.");
    // Read on the stone, not only when the dim button is pointed at.
    expect(place.face.lead).toBe("No sound server answers on this device.");
    const homeless = here({ setup: { ...SETUP, destinations: [] }, folders: [] });
    expect(homeless.face.acts[0].off).toMatch(/^No drive here keeps recordings/);
  });

  it("never says zero of an archive it could not read", () => {
    const place = here({ saved: "failed" });
    expect(place.reading).toEqual({ tone: "warn", text: "Not checked", icon: "warning" });
    expect(place.face.empty).toBe("What was recorded could not be read.");
  });

  it("asks where it goes: the drive last used chosen, the microphone only when there are several", () => {
    const does = deeds();
    const place = here({
      ask: { title: "", profileId: null, sourceId: null, systemAudio: false },
      do: does,
    });
    expect(place.face.lead).toBe("It goes into neuradrive › recordings.");
    expect(place.face.choices?.map(({ id, value }) => [id, value])).toEqual([
      ["drive", "files-ne"],
      ["microphone", "mic-1"],
      ["computer-sound", "no"],
    ]);
    // Taking it back is `cancel`: the stone draws that button itself.
    expect(acts(place)).toEqual(["start*"]);
    expect(place.face).toMatchObject({ rows: [], empty: "", links: [] });
    // The flag still says what it said: nothing runs yet.
    expect(place.reading.text).toBe("New");
    const [drive, , sound] = place.face.choices ?? [];
    drive.choose("files-tg");
    sound.choose("yes");
    const [title] = place.face.fields ?? [];
    expect(title).toMatchObject({ label: "Title", value: "", placeholder: "May stay empty" });
    title.change("Harbor call");
    expect(does.change.mock.calls).toEqual([
      [{ profileId: "files-tg" }],
      [{ systemAudio: true }],
      [{ title: "Harbor call" }],
    ]);
    // Escape takes the question back, as Cancel does.
    place.face.cancel?.();
    expect(does.cancel).toHaveBeenCalledOnce();

    const plain = here({
      ask: { title: "Harbor call", profileId: "files-tg", sourceId: null, systemAudio: false },
      setup: { ...SETUP, systemAudio: false, sources: SETUP.sources.slice(0, 1) },
    });
    expect(plain.face.choices?.map(({ id }) => id)).toEqual(["drive"]);
    expect(plain.face.lead).toBe("It goes into tgdrive › 40-media › recordings.");
    expect(plain.face.fields?.[0].value).toBe("Harbor call");
    expect(here({}).face.cancel).toBeUndefined();
  });

  it("tells two drives that are both called main apart, wherever it names one", () => {
    const folders: DriveFolder[] = [
      ...FOLDERS,
      {
        domain: "neuradrive",
        drive: "main",
        path: "recordings",
        link: "keeper://d/neuradrive/node/rec2",
        profileId: "files-ne",
      },
    ];
    const ask = { title: "", profileId: null, sourceId: null, systemAudio: false };
    const places = [here({ ask, folders }), here({ folders }), here({ folders, status: LIVE })];
    expect(places[0].face.choices?.[0].options.map(({ label }) => label)).toEqual([
      "tgdrive",
      "neuradrive",
    ]);
    expect(places[1].face.links.map(({ title, detail }) => [title, detail])).toEqual([
      ["recordings", "tgdrive › 40-media"],
      ["recordings", "neuradrive"],
    ]);
    for (const place of places) expect(JSON.stringify(place)).not.toMatch(/\bmain\b(?!":)/);

    // A domain with two drives here: then the drive's own name is what tells them apart.
    const archive = {
      ...SETUP.destinations[0],
      profileId: "files-ar",
      drive: "archive",
      name: "archive",
    };
    const setup = { ...SETUP, destinations: [...SETUP.destinations, archive] };
    const both = here({ ask: { ...ask, profileId: "files-ar" }, setup });
    expect(both.face.choices?.[0].options.map(({ label }) => label)).toEqual([
      "tgdrive, main",
      "neuradrive",
      "tgdrive, archive",
    ]);
    expect(both.face.lead).toBe("It goes into tgdrive, archive › 40-media › recordings.");
    // It is there though nothing is recorded into it.
    const drives = [...DRIVES, { domain: "tgdrive", drive: "archive", write: OPEN }];
    expect(here({ status: LIVE, drives }).face.lead).toBe(
      "Into tgdrive, main › 40-media › recordings",
    );
  });

  it("stands on its module's node, and leads to where they are kept (graph-modules E03-REQ-04)", () => {
    const at = [{ domain: "alpha", server: "https://hq.example", node: "audio" }];
    const folder = (domain: string): DriveFolder => ({
      domain,
      drive: "main",
      path: "media/recordings",
      link: `keeper://d/${domain}/node/kept`,
      profileId: null,
    });
    const place = here({ at, folders: [folder("alpha"), folder("beta")] });
    expect(place.folders).toEqual(["keeper://d/alpha/node/audio", "keeper://d/beta/node/kept"]);
    expect(place.face.links.map(({ target }) => target)).toEqual([
      { to: "node", link: "keeper://d/alpha/node/kept" },
      { to: "node", link: "keeper://d/beta/node/kept" },
    ]);
    // The one that runs goes into its drive's folder, whatever the stone is.
    const live = here({
      at: [{ ...at[0], domain: "tgdrive" }],
      status: LIVE,
    });
    expect(live.folders).toEqual(["keeper://d/tgdrive/node/audio"]);
    expect(live.ties).toEqual([{ link: LINK, verb: "Records into" }]);
  });

  it("shows and finishes the one that runs, also where it goes into no drive of the stone", () => {
    const does = deeds();
    const at = [{ domain: "alpha", server: "https://hq.example", node: "audio" }];
    const root = "/home/ada/beta/media/recordings";
    const beta = { id: "files-beta", name: "main", subfolder: "media/recordings" };
    const setup = {
      ...SETUP,
      destinations: [
        { profileId: beta.id, domain: "beta", drive: "main", name: "main", folder: beta.subfolder },
      ],
    };
    const place = here({
      at,
      folders: [],
      setup,
      profiles: [{ ...beta, recordingsRoot: root }],
      status: status({ ...LIVE, outputPath: `${root}/2026/harbor-call` }),
      do: does,
    });
    expect(place.folders).toEqual(["keeper://d/alpha/node/audio"]);
    expect(place.face.lead).toBe("Into beta › media › recordings");
    expect(acts(place)).toEqual(["pause", "finish*"]);
    void place.face.acts[1].run();
    expect(does.finish).toHaveBeenCalledOnce();
  });

  it("offers nothing new while no fill says what could be", () => {
    const place = here({ create: null, saved: { rows: [hit("a")], total: 1 }, archive: true });
    expect(acts(place)).toEqual(["find"]);
    expect(place.face.lead).toBeNull();
  });

  it("offers a screen, an app or a camera only where this device has the view that records them (E03-REQ-07)", () => {
    const does = deeds();
    const place = here({ films: true, do: does });
    expect(acts(place)).toEqual(["new*", "room"]);
    void place.face.acts[1].run();
    expect(does.room).toHaveBeenCalledOnce();
    expect(does.start).not.toHaveBeenCalled();
    expect(acts(here({}))).toEqual(["new*"]);
  });

  it("puts the archive with its search in place of the list, and one that runs beside it (E03-REQ-06)", () => {
    const does = deeds();
    const saved = { rows: [hit("a")], total: 9_000 };
    const found = here({ saved, archive: true, finds: true, do: does });
    expect(found.face).toMatchObject({ crumb: "Find", acts: [], rows: [], links: [] });
    expect(found.face.body).toBe(loadRecordingsStoneBody);
    expect(found.reading.text).toBe("9,000 saved");
    found.face.cancel?.();
    expect(does.back).toHaveBeenCalledOnce();
    // It stays in sight, and is finished from there.
    const live = here({ saved, archive: true, finds: true, status: LIVE });
    expect(live.face.crumb).toBe("Find");
    expect(acts(live)).toEqual(["pause", "finish*"]);
    expect(live.face.note).toBe("A recording runs.");
    // What a new one asks has the stone.
    const ask = { title: "", profileId: null, sourceId: null, systemAudio: false };
    expect(here({ saved, archive: true, finds: true, ask }).face.crumb).toBeUndefined();
    // It stays when the last one there was is removed: the person closes it.
    expect(here({ saved, finds: true }).face.crumb).toBe("Find");
    // On a folder stone, within never exposes a drilled Find body and routes Find to Recordings' own stone.
    const onStone = vi.fn();
    const folder = here({
      saved,
      archive: true,
      finds: true,
      do: { ...does, findOnStone: onStone },
    }).within?.(["tgdrive"]);
    expect(folder?.more).toBe(false);
    expect(folder?.face.crumb).toBeUndefined();
    const findAct = folder?.face.acts.find(({ id }) => id === "find");
    expect(findAct?.target).toMatchObject({ to: "place", id: "recordings", own: true });
    if (findAct?.target?.to === "place") findAct.target.first?.();
    expect(onStone).toHaveBeenCalledOnce();
  });

  it("says no drive's name before it is known which it is", () => {
    expect(here({ status: LIVE, folders: [], setup: null }).face.lead).toBeNull();
  });

  it("is starting until the first sound", () => {
    const place = here({ status: status({ state: "preflight", outputPath: FOLDER }) });
    expect(place.reading).toEqual({ tone: "live", text: "Starting", icon: "mic" });
    expect(place.face.lead).toBe("Into tgdrive › 40-media › recordings");
    expect(place.face.acts).toEqual([]);
    // Where it goes is not known at once, and then nothing is said of it.
    const first = here({ status: status({ state: "preflight" }) });
    expect(first.face.lead).toBeNull();
  });

  it("runs: the clock, where it goes, a pause at the flag, and a tie to the folder", () => {
    const does = deeds();
    const place = here({ status: LIVE, title: "Harbor call", do: does });
    expect(place.reading).toMatchObject({
      tone: "live",
      text: "Recording, 12 minutes 41 seconds",
      clock: { baseMs: 720_000, sinceMs: NOW - 41_000 },
      act: { id: "pause", label: "Pause recording" },
    });
    expect(place.face.lead).toBe("Harbor call, into tgdrive › 40-media › recordings");
    expect(acts(place)).toEqual(["pause", "finish*"]);
    expect(place.ties).toEqual([{ link: LINK, verb: "Records into" }]);
    // The neighbour is the folder, and says which drive it is in.
    expect(place.face.links).toMatchObject([
      {
        verb: "Records into",
        title: "recordings",
        detail: "tgdrive › 40-media",
        target: { to: "node", link: LINK },
      },
    ]);
    place.reading.act?.run();
    expect(does.pause).toHaveBeenCalledOnce();
  });

  it("stands still while paused, and goes on", () => {
    const place = here({ status: PAUSED });
    expect(place.reading).toMatchObject({
      tone: "live",
      text: "Paused, 12 minutes 41 seconds",
      clock: { baseMs: 761_000, sinceMs: null },
      act: { id: "resume" },
    });
    expect(place.face.lead).toBe("Into tgdrive › 40-media › recordings");
    expect(place.face.acts.map(({ label }) => label)).toEqual(["Go on", "Finish and save"]);
    expect(place.ties).toHaveLength(1);
  });

  it("offers no pause where there is none, and says so", () => {
    const place = here({
      status: status({
        ...LIVE,
        clock: { recordedMs: 0, runningSinceEpochMs: NOW - 5_000, canPause: false },
      }),
    });
    expect(place.reading.act).toBeUndefined();
    expect(acts(place)).toEqual(["finish*"]);
    expect(place.face.note).toBe("A recording cannot be paused on this device yet.");
    // An older keeper says no clock: the time since it began, and no promise about pausing.
    const old = here({ status: status({ ...LIVE, clock: undefined }) });
    expect(old.reading.clock).toEqual({ baseMs: 0, sinceMs: NOW - 900_000 });
    expect(old.reading.text).toBe("Recording, 15 minutes");
    expect(old.face.note).toBeNull();
  });

  it("says a microphone that went away, and a folder that is in no drive", () => {
    const place = here({
      status: status({
        ...LIVE,
        outputPath: "/home/ada/Movies/keeper/one",
        warning: "the USB microphone was unplugged",
      }),
    });
    expect(place.face.lead).toBe("The USB microphone was unplugged.");
    expect(place.face.note).toBe("Into a folder of this device, not into a drive");
    expect(place.reading.tone).toBe("live");
    expect(place.ties).toEqual([]);
  });

  it("says a silent microphone before all else, until the person knows", () => {
    const warning = "“USB microphone” sends no sound: your voice is missing";
    const silent = (kind: RecordingAlarmKind, quiet: boolean) =>
      here({
        status: status({
          ...LIVE,
          alarm: { kind, message: warning, sinceEpochMs: NOW - 5_000, quiet },
        }),
      });
    const place = silent("micSilent", false);
    expect(place.reading).toMatchObject({
      tone: "warn",
      text: "Microphone silent",
      icon: "warning",
    });
    expect(place.reading.clock).toEqual({ baseMs: 720_000, sinceMs: NOW - 41_000 });
    expect(place.face.lead).toBe(`${warning}.`);
    expect(acts(place)[0]).toBe("quiet");
    expect(acts(place)).toContain("finish*");
    expect(silent("nothingHeard", false).reading.text).toBe("No sound recorded");
    // The line at the right of the bar says the same, and ends it.
    const need = (recordings: PlaceVm) => needOf({ recordings, sync: NOT_READ, incognito: false });
    expect(need(place)).toMatchObject({
      what: "silent",
      text: "Microphone silent",
      stop: { id: "finish" },
    });

    const known = silent("micSilent", true);
    expect(known.reading.tone).toBe("live");
    expect(need(known)).toMatchObject({ what: "recording", text: "Recording" });
    expect(acts(known)).not.toContain("quiet");
    expect(known.face.lead).toBe(`${warning}.`);
  });

  it("says no more of where it goes than is known", () => {
    const lead = (profiles: RecordingsState["profiles"], title: string | null = null) =>
      here({ status: LIVE, profiles, title }).face.lead;
    expect(lead("failed")).toBe("The drive it goes into is not known");
    expect(lead("failed", "Harbor call")).toBe("Harbor call, the drive it goes into is not known");
    // No drive at all is also what Rust answers when it could not read them.
    expect(lead([])).toBe("Into a folder of this device");
    expect(lead(null)).toBeNull();
    expect(here({ status: LIVE, profiles: "failed" }).ties).toEqual([]);
  });

  it("warns when it stands and nobody paused it", () => {
    const warning = { text: "the microphone was disconnected", stands: true };
    const place = here({ status: PAUSED, warning });
    expect(place.reading).toMatchObject({
      tone: "warn",
      text: "Paused by itself",
      clock: { baseMs: 761_000, sinceMs: null },
      act: { id: "resume" },
    });
    expect(place.face.lead).toBe("The microphone was disconnected.");
    expect(place.face.note).toBe("Into tgdrive › 40-media › recordings");
  });

  it("is saving once it was finished, never paused by a clock that ended", () => {
    const ended = { recordedMs: 761_000, runningSinceEpochMs: null, canPause: false };
    const place = here({ status: status({ ...LIVE, state: "stopping", clock: ended }) });
    expect(place.reading).toEqual({ tone: "live", text: "Saving", icon: "mic" });
    expect(place.face.acts).toEqual([]);
    expect(place.face.note).toBeNull();
    const saved = here({ status: status({ ...LIVE, state: "finalized", clock: ended }) });
    expect(saved.reading).toEqual({ tone: "quiet", text: "1 saved" });
    expect(saved.face.note).toBeNull();
    const failed = here({ status: status({ ...LIVE, state: "failed", clock: ended }) });
    expect(failed.reading.text).toBe("Not saved");
  });

  it("shows how loud it is while it runs, and nothing where the recorder does not say", () => {
    expect(here({ status: LIVE, level: 0.4 }).face.level).toBe(0.4);
    expect(here({ status: PAUSED, level: 0.4 }).face.level).toBeNull();
    const heard = (level: unknown) =>
      levelOf(status({ ...LIVE, clock: { ...LIVE.clock, level } as RecordingStatusVm["clock"] }));
    expect([0.43, 7, -1, null, Number.NaN, undefined].map(heard)).toEqual([
      0.4,
      1,
      0,
      null,
      null,
      null,
    ]);
    expect(levelOf(IDLE_RECORDING_STATUS)).toBeNull();
  });

  it("puts the finished one first, before the archive holds it and after", () => {
    const done = status({ ...LIVE, state: "finalized", clock: undefined });
    const before = here({
      status: done,
      title: "Harbor call",
      saved: { rows: [hit("a")], total: 1 },
    });
    expect(before.reading.text).toBe("2 saved");
    expect(before.face.rows.map(({ title, detail, fresh }) => [title, detail, fresh])).toEqual([
      ["Harbor call", "Just saved", true],
      ["a", "48 min", undefined],
    ]);

    const kept = hit("harbor-call", { title: "Harbor call", endedTs: NOW - 60_000 });
    const after = here({ status: done, saved: { rows: [hit("a"), kept], total: 2 } });
    expect(after.reading.text).toBe("2 saved");
    expect(after.face.rows[0]).toMatchObject({ detail: "Just saved · 48 min", fresh: true });
    expect(after.face.rows).toHaveLength(2);
    // An hour later it is one of them.
    const later = here({
      status: done,
      saved: { rows: [kept], total: 1 },
      nowMs: NOW + 3_600_000,
    });
    expect(later.face.rows[0]).toMatchObject({ detail: "48 min" });
    expect(later.face.rows[0].fresh).toBeUndefined();
  });

  it("does not take another drive's recording of that minute for the one that runs", () => {
    const other = hit("harbor-call", {
      absolutePath: "",
      domain: "beta",
      relativePath: "40-media/recordings/2026/harbor-call",
    });
    const rows = (domain: string) =>
      here({ status: LIVE, saved: { rows: [{ ...other, domain }], total: 1 } }).face.rows;
    expect(rows("beta")).toHaveLength(1);
    expect(rows(FOLDERS[0].domain)).toHaveLength(0);
  });

  it("leaves the running one out of what is saved", () => {
    const place = here({
      status: LIVE,
      saved: { rows: [hit("harbor-call"), hit("a")], total: 2 },
    });
    expect(place.face.rows.map(({ id }) => id)).toEqual(["a"]);
  });

  it("says what failed and what is kept of it", () => {
    const failed = status({
      ...LIVE,
      state: "failed",
      error: "the disk is full",
      segmentsClosed: 2,
    });
    const place = here({
      status: failed,
      saved: { rows: [hit("harbor-call"), hit("a")], total: 2 },
    });
    expect(place.reading).toEqual({ tone: "warn", text: "Not saved", icon: "warning" });
    expect(place.face.lead).toBe("The disk is full. What was recorded until then is kept.");
    expect(acts(place)).toEqual(["new*", "dismiss"]);
    expect(place.face.rows[0]).toMatchObject({
      detail: "Kept until it failed · 48 min",
      tone: "warn",
    });
    // A start that failed kept nothing, and says no more than that.
    const start = here({ status: status({ state: "failed", error: "no microphone" }) });
    expect(start.face.lead).toBe("No microphone.");
  });

  it("opens a recording in keeper's viewer, names an untitled one by its moment, and marks its drive (E03-REQ-16)", () => {
    const does = deeds();
    const place = here({
      saved: {
        rows: [
          hit("a", { title: " " }),
          hit("b", { playablePath: null, durationMs: null, profileId: "files-ne" }),
          hit("c", { profileId: null }),
        ],
        total: 3,
      },
      canReveal: true,
      do: does,
    });
    const [untitled, empty, plain] = place.face.rows;
    // The moment alone, and whole: the words before it would be all a narrow stone shows.
    expect(untitled.title).toMatch(/^Dec 22, 2026, \d|^Dec 22, \d/);
    expect(untitled.drive).toEqual({ domain: "tgdrive" });
    // Over it the words stand before the moment: there is room for both.
    const what = { module: "recordings", id: "a", title: `Recording of ${untitled.title}` };
    expect(untitled.target).toEqual({ to: "open", what });
    untitled.acts?.[0].run();
    expect(does.reveal).toHaveBeenCalledWith(`${ROOT}/2026/a`);
    expect(empty).toMatchObject({ detail: "40 MB", target: undefined });
    expect(empty.drive).toEqual({ domain: "neuradrive" });
    expect(plain.drive).toBeNull();
  });

  it("lists every drive's with its mark, and says which are only on the server (E03-REQ-08, E03-REQ-09)", () => {
    const does = deeds();
    const rows = [
      hit("a", { domain: "alpha", elsewhere: false }),
      hit("b", { domain: "beta", elsewhere: true, profileId: "files-beta" }),
      // Known by its drive's rows alone.
      hit("c", {
        domain: "alpha",
        elsewhere: true,
        absolutePath: "",
        playablePath: null,
        durationMs: null,
        inDrive: { drive: "main", folder: "media/recordings/c", media: ["sound"] },
      }),
    ];
    const place = here({ saved: { rows, total: 3 }, canReveal: true, do: does });
    expect(place.face.rows.map(({ drive, detail }) => [drive?.domain, detail])).toEqual([
      ["alpha", "48 min"],
      ["beta", "On the server · 48 min"],
      ["alpha", "On the server · 40 MB"],
    ]);
    // One on the server opens by its entry in the drive; where that is not known there is nothing to open.
    expect(place.face.rows.map(({ target }) => target?.to)).toEqual(["open", undefined, "open"]);
    // What a press plays has the sign to play; a row is only selected by it.
    expect(place.face.rows.map(({ icon }) => icon)).toEqual(["mic", "drive", "drive"]);
    // There is a folder to show only where the index says which.
    expect(place.face.rows.map(({ acts }) => acts?.length)).toEqual([1, 1, 0]);
    expect(place.face.lead).toBeNull();
  });

  it("says who made one from elsewhere, each with its drive's mark (E13-REQ-02, INV-1)", () => {
    const outside = {
      source: "omi",
      device: "Omi",
      timeUncertain: false,
      revision: 1,
      here: true,
    };
    const rows = [
      hit("a", { domain: "alpha", elsewhere: false, title: null, outside }),
      hit("b", {
        domain: "beta",
        profileId: "files-beta",
        elsewhere: true,
        outside: { ...outside, source: "omi-cloud", timeUncertain: true, here: false },
      }),
      // No drive was read: the disk alone says that its sound is not here.
      hit("c", { domain: "alpha", playablePath: null, outside: { ...outside, here: false } }),
    ];
    const { face } = here({ saved: { rows, total: 3 } });
    expect(face.rows.map(({ drive, detail }) => [drive?.domain, detail])).toEqual([
      ["alpha", "48 min · Omi · from omi"],
      ["beta", "On the server · time uncertain · 48 min · Omi · from omi-cloud"],
      ["alpha", "On the server · 48 min · Omi · from omi"],
    ]);
    expect(face.rows.map(({ icon }) => icon)).toEqual(["mic", "drive", "drive"]);
  });

  it("opens by its entry one that is here and that the index does not know (D-77)", () => {
    const inDrive = { drive: "main", folder: "sessions/b", media: ["sound"] };
    const rows = [
      hit("b", {
        domain: "alpha",
        elsewhere: false,
        absolutePath: "",
        playablePath: null,
        inDrive,
      }),
    ];
    const [row] = here({ saved: { rows, total: 1 } }).face.rows;
    expect(row).toMatchObject({ icon: "mic", target: { to: "open", what: { id: "b" } } });
  });

  it("names a drive that could not be read, and lists the others (E03-REQ-10)", () => {
    const said = "The recordings of beta could not be read, so some may be missing here.";
    const saved = { rows: [hit("a", { domain: "alpha" })], total: 1, unread: said };
    const place = here({ saved });
    expect(place.face.lead).toBe(said);
    expect(place.face.rows).toHaveLength(1);
    expect(place.reading.text).toBe("1 saved");
    // Beside why nothing can be recorded, and under where the one that runs goes.
    expect(here({ saved, setup: NOTHING }).face.lead).toBe(
      `No sound server answers on this device. ${said}`,
    );
    const live = here({ saved, status: LIVE }).face;
    expect([live.lead, live.note]).toEqual([here({ status: LIVE }).face.lead, said]);
    // None is said to be empty that was not read, though this device records nothing itself.
    const none = here({ setup: NOTHING, saved: { rows: [], total: 0, unread: said } });
    expect(none.face.lead).toContain(said);
    expect(none.face.empty).toBe("What was recorded could not be read.");
    expect(none.reading.text).toBe("Not read yet");
  });

  it("offers the kinds only where something is sorted, and says of all how many are saved", () => {
    const one = { rows: [hit("a", { domain: "alpha" })], total: 1 };
    expect(here({ saved: one }).face.choices).toBeUndefined();
    const all = here({ saved: { ...one, total: 60, sorted: true } });
    const [choice] = all.face.choices ?? [];
    expect(choice).toMatchObject({ label: "Show", value: "all" });
    expect(choice?.options.map(({ label }) => label)).toEqual([
      "All",
      "Conversations",
      "Monologues",
      "Self",
      "Hide silence",
    ]);

    const talks = here({
      only: "conversation",
      saved: { ...one, total: 3, only: "conversation", all: 60, sorted: true },
    });
    expect(talks.face.choices?.[0]?.value).toBe("conversation");
    expect(talks.reading.text).toBe("60 saved");
    expect([talks.face.rows.length, talks.face.total]).toEqual([1, 3]);
    expect(talks.face.note).toBe("The 1 newest of 3.");

    // Asked for and not read yet: what is there is of another kind, so none of it stands under this one.
    const turning = here({ only: "self", saved: { ...one, total: 60, sorted: true } });
    expect([turning.face.rows, turning.face.empty]).toEqual([[], "Reading what was recorded."]);
    expect(turning.reading.text).toBe("60 saved");
    // None of that kind: the place stays, with the way back.
    const none = here({
      only: "monologue",
      setup: NOTHING,
      saved: { rows: [], total: 0, only: "monologue", all: 60, sorted: true },
    });
    expect(none.face.empty).toBe("No recording here is of this kind.");
    // While one runs the list says of what it is as well, with the way back.
    const live = here({
      status: LIVE,
      only: "conversation",
      saved: { ...one, total: 3, only: "conversation", all: 60, sorted: true },
    });
    expect(live.face.choices?.[0]?.value).toBe("conversation");
    expect(live.face.rows).toHaveLength(1);
    // What was just saved is of no kind yet: it stands where only silence is hidden.
    const ended = status({ ...LIVE, state: "finalized" });
    const spoken = { ...one, total: 1, only: "spoken" as const, all: 2, sorted: true };
    const just = here({ status: ended, only: "spoken", saved: spoken });
    expect(just.face.rows[0]?.detail).toBe("Just saved");
    expect(just.reading.text).toBe("3 saved");
    // Said to be silent since: it is left out like any other, however long ago nothing new was recorded.
    const folder = `40-Media/recordings/${FOLDER.slice(ROOT.length + 1)}`;
    const silent = { ...spoken, leftOut: [{ domain: "tgdrive", folder }] };
    const hidden = here({ status: ended, only: "spoken", saved: silent });
    expect(hidden.face.rows).toHaveLength(1);
    expect(hidden.reading.text).toBe("2 saved");
    // Another drive's folder of the same name is another recording.
    const elsewhere = { ...spoken, leftOut: [{ domain: "neuradrive", folder }] };
    const beside = here({ status: ended, only: "spoken", saved: elsewhere });
    expect(beside.face.rows[0]?.detail).toBe("Just saved");
    const talk = { ...spoken, only: "conversation" as const };
    expect(here({ status: ended, only: "conversation", saved: talk }).face.rows).toHaveLength(1);
    expect(none.face.choices?.[0]?.options[0]?.id).toBe("all");
  });

  it.each([
    [0, "0 seconds"],
    [1_000, "1 second"],
    [60_000, "1 minute"],
    [761_000, "12 minutes 41 seconds"],
    [3_661_000, "1 hour 1 minute 1 second"],
  ])("speaks %i ms as %s", (ms, said) => {
    expect(spokenTime(ms)).toBe(said);
  });

  it.each([
    [42_000, "42 sec"],
    [2_880_000, "48 min"],
    [3_600_000, "1 h"],
    [4_320_000, "1 h 12 min"],
  ])("says %i ms as %s", (ms, said) => {
    expect(lengthOf(ms)).toBe(said);
  });
});

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const device = vi.hoisted(() => ({
  recordingStatus: vi.fn(),
  recordingStop: vi.fn(),
  recordingAcknowledge: vi.fn(),
  recordingAudioSetup: vi.fn(),
  recordingAudioStart: vi.fn(),
  recordingPause: vi.fn(),
  recordingResume: vi.fn(),
  recordingSessionMeta: vi.fn(),
  recordingDestinationProfiles: vi.fn(),
  searchRecordings: vi.fn(),
  recordingsInDrives: vi.fn(),
  recordingsSorted: vi.fn(),
  recordingsReconcileNow: vi.fn(),
  listenRecordingsReconciled: vi.fn(),
  listenRecordingRemoved: vi.fn(),
  filesReadonlyRoots: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesRoles: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...device,
}));

/** Both fills of the module, as the map mounts them. */
function Fills({ at = [] }: Partial<Pick<NewRecordingState, "at">>) {
  return (
    <>
      <RecordingsPlace at={at} />
      <RecordingsCreate at={at} />
    </>
  );
}

const ID = "recordings";
const place = () => publishedStore.getState().places.find(({ id }) => id === ID);
const press = async (id: string) => {
  const found = place()?.face.acts.find((one) => one.id === id);
  if (found === undefined) throw new Error(`no act ${id}`);
  let said: string | null | undefined;
  await act(async () => {
    said = await found.run();
  });
  return said;
};
/** `ms` later, with the chunk of the list where it was asked for until then. */
const pass = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
    await vi.dynamicImportSettled();
    await vi.advanceTimersByTimeAsync(0);
  });

describe("the Recordings feed", () => {
  let session: RecordingStatusVm;
  let archive: RecordingHitVm[];

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW, shouldAdvanceTime: false });
    session = IDLE_RECORDING_STATUS;
    archive = [];
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
    resetCoreClientForTest({
      call: async () => ({ domains: [] }),
      watch: () => ({ started: Promise.resolve(), stop() {} }),
    } as unknown as CoreClient);
    for (const one of Object.values(device)) one.mockReset();
    device.recordingStatus.mockImplementation(async () => ({ ...session }));
    device.recordingAudioSetup.mockResolvedValue(SETUP);
    device.recordingDestinationProfiles.mockResolvedValue(PROFILES);
    device.recordingSessionMeta.mockResolvedValue(null);
    device.searchRecordings.mockImplementation(async ({ profileId }: { profileId: string }) => {
      const rows = archive.filter(() => profileId === null || profileId === "files-tg");
      return { rows, total: rows.length };
    });
    device.recordingsInDrives.mockResolvedValue([]);
    device.recordingsReconcileNow.mockResolvedValue(true);
    device.listenRecordingsReconciled.mockResolvedValue(() => {});
    device.listenRecordingRemoved.mockResolvedValue(() => {});
    device.filesReadonlyRoots.mockResolvedValue([]);
    showPlaces([ID]);
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    showPlaces([]);
    resetCoreClientForTest();
    vi.useRealTimers();
  });

  it("starts into the chosen drive, pauses, goes on, finishes, and lists what it kept", async () => {
    render(<Fills />);
    await pass(0);
    expect(place()?.reading.text).toBe("New");

    await press("new");
    await act(async () => place()?.face.choices?.[0].choose("files-tg"));
    await act(async () => place()?.face.choices?.[1].choose("mic-2"));
    await act(async () => place()?.face.fields?.[0].change(" Harbor call "));
    device.recordingAudioStart.mockImplementation(async () => {
      session = status({
        ...LIVE,
        startedAtEpochMs: NOW,
        clock: { recordedMs: 0, runningSinceEpochMs: NOW, canPause: true },
      });
      return session;
    });
    expect(await press("start")).toBeNull();
    expect(device.recordingAudioStart).toHaveBeenCalledWith({
      profileId: "files-tg",
      title: "Harbor call",
      sourceId: "mic-2",
      systemAudio: false,
    });
    // At once, not at the next idle poll.
    expect(place()?.reading.tone).toBe("live");
    expect(place()?.face.choices).toBeUndefined();
    await pass(5_000);

    device.recordingPause.mockImplementation(async () => {
      session = status({
        ...session,
        clock: { recordedMs: 5_000, runningSinceEpochMs: null, canPause: true },
      });
      return session;
    });
    await act(async () => void place()?.reading.act?.run());
    expect(place()?.reading.text).toBe("Paused, 5 seconds");
    await pass(10_000);
    expect(place()?.reading.text).toBe("Paused, 5 seconds");

    device.recordingResume.mockImplementation(async () => {
      session = status({
        ...session,
        clock: { recordedMs: 5_000, runningSinceEpochMs: Date.now(), canPause: true },
      });
      return session;
    });
    await press("resume");
    expect(place()?.reading.text).toBe("Recording, 5 seconds");
    await pass(2_000);

    device.recordingStop.mockImplementation(async () => {
      session = status({ ...session, state: "stopping" });
    });
    await press("finish");
    // At once: the acts are gone before the next poll.
    expect(place()?.reading.text).toBe("Saving");
    session = status({ ...session, state: "finalized" });
    await pass(1_000);
    expect(place()?.reading.text).toBe("1 saved");
    expect(place()?.face.rows[0]).toMatchObject({ detail: "Just saved", fresh: true });
    // The archive hears of it a moment later, and the row can be opened then.
    archive = [hit("harbor-call", { title: "Harbor call", endedTs: Date.now() })];
    await pass(5_000);
    expect(place()?.face.rows[0]).toMatchObject({
      title: "Harbor call",
      detail: "Just saved · 48 min",
      drive: { domain: "tgdrive" },
    });
    expect(place()?.reading.text).toBe("1 saved");
  });

  it("says a lost microphone until the person goes on, and again when it is lost again", async () => {
    const lost = "The microphone was disconnected, the recording is paused";
    const stand = (warning: string | null) =>
      status({
        ...LIVE,
        warning,
        clock: { recordedMs: 5_000, runningSinceEpochMs: null, canPause: true },
      });
    const run = (warning: string | null) =>
      status({
        ...LIVE,
        warning,
        clock: { recordedMs: 5_000, runningSinceEpochMs: Date.now(), canPause: true },
      });
    device.recordingPause.mockImplementation(async () => {
      session = stand(session.warning);
      return session;
    });
    device.recordingResume.mockImplementation(async () => {
      session = run(session.warning);
      return session;
    });
    session = run(null);
    const { unmount } = render(<Fills />);
    await pass(0);
    // The person's own pause is no fault.
    await press("pause");
    expect(place()?.reading).toMatchObject({ tone: "live", text: "Paused, 5 seconds" });
    await press("resume");
    session = stand(lost);
    await pass(1_000);
    expect(place()?.reading).toMatchObject({ tone: "warn", text: "Paused by itself" });
    expect(place()?.face.lead).toBe(`${lost}.`);
    await press("resume");
    // Rust keeps the warning to the end; what it says of a pause is over.
    expect(place()?.reading.tone).toBe("live");
    expect(place()?.face.lead).toBe("Into tgdrive › 40-media › recordings");
    // Leaving the map and coming back forgets none of it.
    unmount();
    render(<Fills />);
    await pass(0);
    expect(place()?.face.lead).toBe("Into tgdrive › 40-media › recordings");
    await press("pause");
    expect(place()?.reading.tone).toBe("live");
    await press("resume");
    session = stand(lost);
    await pass(1_000);
    expect(place()?.reading.text).toBe("Paused by itself");
  });

  it("keeps the choices open and says why when it could not start", async () => {
    render(<Fills />);
    await pass(0);
    await press("new");
    device.recordingAudioStart.mockRejectedValue({ message: "the microphone is in use" });
    expect(await press("start")).toBe("The microphone is in use.");
    expect(place()?.face.choices).toHaveLength(3);
    await act(async () => place()?.face.cancel?.());
    expect(place()?.face.choices).toBeUndefined();
  });

  it("says nothing of a Cancel when the running recording closed the question itself", async () => {
    render(<Fills />);
    await pass(0);
    await press("new");
    let go: (started: unknown) => void = () => {};
    device.recordingAudioStart.mockImplementation(
      () =>
        new Promise((done) => {
          go = done;
        }),
    );
    const start = place()?.face.acts.find(({ id }) => id === "start");
    const said = vi.fn();
    await act(async () => void Promise.resolve(start?.run()).then(said));
    // Seen running by the status before the start itself is answered.
    session = status({ ...LIVE, startedAtEpochMs: NOW });
    await pass(6_000);
    expect(place()?.reading.tone).toBe("live");
    expect(place()?.face.choices).toBeUndefined();
    await act(async () => go(session));
    expect(said).toHaveBeenCalledWith(null);
  });

  it("says that a recording runs which had started when it was cancelled", async () => {
    render(<Fills />);
    await pass(0);
    await press("new");
    let go: (started: unknown) => void = () => {};
    device.recordingAudioStart.mockImplementation(
      () =>
        new Promise((done) => {
          go = done;
        }),
    );
    const start = place()?.face.acts.find(({ id }) => id === "start");
    let said: unknown;
    await act(async () => {
      const starting = Promise.resolve(start?.run());
      place()?.face.cancel?.();
      session = status({ ...LIVE, startedAtEpochMs: NOW });
      go(session);
      said = await starting;
    });
    expect(said).toMatch(/had already started when you cancelled/);
    expect(place()?.reading.tone).toBe("live");
  });

  it("asks only while a person can see it: once for whether it is there, at once when they look", async () => {
    let hidden = false;
    vi.spyOn(document, "visibilityState", "get").mockImplementation(() =>
      hidden ? "hidden" : "visible",
    );
    const look = (away: boolean) =>
      act(async () => {
        hidden = away;
        document.dispatchEvent(new Event("visibilitychange"));
      });
    const asked = () => device.recordingStatus.mock.calls.length;
    showPlaces(["messages"]);
    session = LIVE;
    render(<Fills />);
    await pass(0);
    // No flag of it is up, and the place is known to be there.
    expect(place()?.reading.tone).toBe("live");
    for (let second = 0; second < 12; second += 1) await pass(1_000);
    expect(asked()).toBe(1);

    act(() => showPlaces([ID]));
    expect(asked()).toBe(2);
    for (let second = 0; second < 3; second += 1) await pass(1_000);
    expect(asked()).toBe(5);

    await look(true);
    session = status({ ...LIVE, state: "finalized", clock: undefined });
    for (let second = 0; second < 12; second += 1) await pass(1_000);
    expect(asked()).toBe(5);
    await look(false);
    expect(asked()).toBe(6);
    expect(place()?.reading.text).toBe("1 saved");
  });

  it("reads again what could not be read when somebody looks again", async () => {
    device.recordingDestinationProfiles.mockRejectedValueOnce(new Error("locked"));
    session = LIVE;
    render(<Fills />);
    await pass(0);
    expect(place()?.face.lead).toBe("The drive it goes into is not known");
    act(() => showPlaces([]));
    act(() => showPlaces([ID]));
    await pass(0);
    expect(place()?.face.lead).toBe("Into tgdrive › 40-media › recordings");
  });

  it("is said again only for what a person sees: not for a second, a byte or a silent room", async () => {
    let level = 0;
    const running = () =>
      status({
        ...LIVE,
        onDiskBytes: Date.now() - NOW + 1,
        currentSegmentBytes: Date.now() - NOW,
        clock: { ...LIVE.clock, level } as RecordingStatusVm["clock"],
      });
    device.recordingStatus.mockImplementation(async () => running());
    render(<Fills />);
    await pass(0);
    expect(place()?.reading.text).toBe("Recording, 12 minutes 41 seconds");
    const heard = vi.fn();
    const stop = publishedStore.subscribe(heard);
    // A minute: the spoken time follows within its lag, and nothing else speaks.
    // Second by second: a render waits for the end of each `act`.
    for (let second = 0; second < 60; second += 1) await pass(1_000);
    expect(heard).toHaveBeenCalledTimes(60_000 / SPOKEN_LAG_MS);
    expect(place()?.reading.text).toBe("Recording, 13 minutes 41 seconds");
    expect(place()?.face.level).toBe(0);
    // Somebody speaks.
    level = 0.62;
    await pass(1_000);
    expect(place()?.face.level).toBe(0.6);
    stop();
  });

  it("finds a recording started elsewhere, and says nothing twice while nothing changes", async () => {
    render(<Fills />);
    await pass(0);
    const heard = vi.fn();
    const stop = publishedStore.subscribe(heard);
    for (let poll = 0; poll < 4; poll += 1) await pass(IDLE_POLL_MS);
    expect(heard).not.toHaveBeenCalled();
    session = LIVE;
    await pass(IDLE_POLL_MS);
    expect(place()?.reading.tone).toBe("live");
    stop();
  });

  describe("the archive with its search (E03-REQ-06)", () => {
    beforeEach(() => {
      archive = [hit("walk")];
      // As on Linux: there is no Recordings view here, and the index is filled all the same.
      capabilitiesStore.setState({
        capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
        hydrated: true,
      });
    });
    const offered = () => place()?.face.acts.map(({ id }) => id);

    it("is offered where the index of this device holds something, whatever views it has", async () => {
      render(<Fills />);
      await pass(0);
      expect(offered()).toContain("find");
      // A screen, an app and a camera are chosen in the Recording view, which is not here.
      expect(offered()).not.toContain("room");
    });

    it("is not offered where only a drive's rows know of recordings, on a Mac either: nothing is there to search", async () => {
      archive = [];
      // It has the Recordings view, and its index is empty all the same.
      capabilitiesStore.setState({
        capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, recording: true },
        hydrated: true,
      });
      device.recordingsInDrives.mockResolvedValue([
        {
          domain: "tgdrive",
          drive: "main",
          profileId: "files-tg",
          unread: false,
          total: 1,
          recordings: [
            {
              folder: "40-media/recordings/2026/walk",
              folderId: "f1",
              mediaIds: ["e1"],
              title: "Walk",
              recordedAt: null,
              changedMs: NOW,
              sizeBytes: 1,
              here: false,
            },
          ],
        },
      ]);
      render(<Fills />);
      await pass(0);
      expect(place()?.face.rows.map(({ title }) => title)).toEqual(["Walk"]);
      expect(offered()).toContain("room");
      expect(offered()).not.toContain("find");
    });

    /** Its own stone stands in the river, which this test does not draw. */
    const onItsStone = () => {
      const stone = document.createElement("div");
      stone.dataset.placeStone = ID;
      document.body.append(stone);
      return () => stone.remove();
    };

    it("opens on the stone, stays while one that began elsewhere runs, and gives way to one asked for here", async () => {
      const gone = onItsStone();
      render(<Fills />);
      await pass(0);
      await press("find");
      expect(place()?.face.crumb).toBe("Find");
      session = LIVE;
      await pass(IDLE_POLL_MS);
      expect(place()?.face.crumb).toBe("Find");
      expect(place()?.face.acts.map(({ id }) => id)).toEqual(["pause", "finish"]);

      session = status({ state: "finalized", outputPath: FOLDER });
      await pass(IDLE_POLL_MS);
      act(() => recordingsHere.setState(({ awaited }) => ({ awaited: awaited + 1 })));
      expect(place()?.face.crumb).toBeUndefined();
      // Rust still begins it: the stone looks every second, not at its idle pace.
      session = LIVE;
      await pass(1_000);
      expect(place()?.reading.tone).toBe("live");
      gone();
    });

    it("goes back to the act it was opened by, and is forgotten with the stone", async () => {
      const gone = onItsStone();
      render(<Fills />);
      await pass(0);
      await press("find");
      act(() => place()?.face.cancel?.());
      expect(place()?.face.crumb).toBeUndefined();
      expect(place()?.face.returnTo).toMatchObject({ row: "find" });
      await press("find");
      act(() => place()?.face.onLeave?.());
      expect(place()?.face).toMatchObject({ returnTo: null });
      expect(place()?.face.crumb).toBeUndefined();
      gone();
    });

    it("leads from a folder's strip to its own stone, for a strip has no room for it", async () => {
      render(<Fills />);
      await pass(0);
      await press("find");
      expect(place()?.face.crumb).toBeUndefined();
      expect(requestedPlaceStore.getState().placeId).toBe(ID);
      resetRequestedPlaceForTest();
    });

    it("says that it stands on the map for as long as it does", async () => {
      const { unmount } = render(<Fills />);
      await pass(0);
      expect(recordingsHere.getState().stands).toBe(true);
      unmount();
      expect(recordingsHere.getState().stands).toBe(false);
    });
  });

  it("closes the question when one is started elsewhere, and it stays closed after that one", async () => {
    render(<Fills />);
    await pass(0);
    await press("new");
    expect(place()?.face.choices).toHaveLength(3);
    session = LIVE;
    await pass(IDLE_POLL_MS);
    expect(place()?.reading.tone).toBe("live");
    expect(place()?.face.choices).toBeUndefined();
    session = status({ ...LIVE, state: "finalized", clock: undefined });
    await pass(1_000);
    expect(place()?.reading.text).toBe("1 saved");
    expect(place()?.face.choices).toBeUndefined();
  });

  it("closes its settings when one is started elsewhere, and they stay closed after that one (E03 S4)", async () => {
    offerSettings(["recordings"]);
    render(<Fills />);
    await pass(0);
    act(
      () =>
        void place()
          ?.face.acts.find(({ id }) => id === "settings")
          ?.run(),
    );
    act(() => giveSettings("recordings", { settings: [], links: [], lead: "Settings of it" }));
    expect(place()?.face.lead).toBe("Settings of it");
    session = LIVE;
    await pass(IDLE_POLL_MS);
    expect(place()?.reading.tone).toBe("live");
    expect(settingsStore.getState().recordings).toBeNull();
    session = status({ ...LIVE, state: "finalized", clock: undefined });
    await pass(1_000);
    expect(place()?.face.lead).not.toBe("Settings of it");
    offerSettings([]);
  });

  it("asks again until the archive has the one that ended, though each answer is the same", async () => {
    session = status({ ...LIVE, state: "finalized", clock: undefined });
    archive = [hit("a")];
    showPlaces(["messages"]);
    render(<Fills />);
    await pass(0);
    const asked = () => device.recordingsInDrives.mock.calls.length;
    expect(asked()).toBe(1);
    await pass(1_000);
    await pass(3_000);
    expect(asked()).toBe(3);
    expect(place()?.face.rows[0]).toMatchObject({ detail: "Just saved" });
    archive = [hit("harbor-call", { endedTs: Date.now() }), hit("a")];
    await pass(10_000);
    expect(place()?.face.rows[0]).toMatchObject({ detail: "Just saved · 48 min" });
    // It is there: nobody looks, and nothing is asked any more.
    await pass(60_000);
    expect(asked()).toBe(4);
  });

  it("has the index brought up once where it is behind, and reads it only when it moved", async () => {
    let moved = () => {};
    device.listenRecordingsReconciled.mockImplementation(async (heard: () => void) => {
      moved = heard;
      return () => {};
    });
    archive = [hit("old-name")];
    device.recordingsInDrives.mockResolvedValue([
      {
        domain: "alpha",
        drive: "main",
        profileId: "files-tg",
        recordings: [
          {
            folder: `${PROFILES[0].subfolder}/2026/new-name`,
            folderId: "f1",
            mediaIds: ["s1"],
            sizeBytes: 4_000_000,
            title: "new-name",
            recordedAt: null,
            changedMs: NOW - 7_200_000,
            here: true,
          },
        ],
        total: 1,
        unread: false,
      },
    ]);
    render(<Fills />);
    await pass(0);
    expect(device.recordingsReconcileNow).toHaveBeenCalledOnce();
    const searched = () => device.searchRecordings.mock.calls.length;
    const before = searched();
    // Every minute the drives' rows alone: a search of the index reads files.
    await pass(LIST_STANDS_MS);
    expect(device.recordingsInDrives).toHaveBeenCalledTimes(2);
    expect(searched()).toBe(before);

    archive = [hit("new-name")];
    await act(async () => moved());
    await pass(0);
    expect(place()?.face.rows).toMatchObject([
      { title: "new-name", detail: "48 min", icon: "mic", drive: { domain: "alpha" } },
    ]);
    expect(place()?.reading.text).toBe("1 saved");
    expect(device.recordingsReconcileNow).toHaveBeenCalledOnce();
  });

  it("reads the list once the map has drawn, and not before", async () => {
    drawnStore.setState({ drawn: false });
    render(<Fills />);
    await pass(60_000);
    expect(device.searchRecordings).not.toHaveBeenCalled();
    expect(device.recordingsInDrives).not.toHaveBeenCalled();
    act(() => showPlaces([ID]));
    await pass(0);
    expect(device.recordingsInDrives).toHaveBeenCalledOnce();
    expect(place()?.reading.text).toBe("New");
  });

  it("hears of a recording made elsewhere while somebody looks, and asks nothing while nobody does", async () => {
    const made = {
      folder: "media/recordings/2026/2026-12-22 1300 omi",
      folderId: "f1",
      mediaIds: ["s1"],
      sizeBytes: 4_000_000,
      title: "omi",
      recordedAt: "2026-12-22T13:00",
      changedMs: null,
      here: false,
    };
    const alpha = {
      domain: "alpha",
      drive: "main",
      profileId: "files-alpha",
      recordings: [] as (typeof made)[],
      total: 0,
      unread: false,
    };
    device.recordingsInDrives.mockImplementation(async () => [structuredClone(alpha)]);
    render(<Fills />);
    await pass(0);
    expect(place()?.reading.text).toBe("New");
    await pass(LIST_STANDS_MS);
    expect(device.recordingsInDrives).toHaveBeenCalledTimes(2);

    alpha.recordings = [made];
    alpha.total = 1;
    await pass(LIST_STANDS_MS);
    expect(place()?.face.rows).toMatchObject([
      { title: "omi", detail: "On the server · 4 MB", drive: { domain: "alpha" } },
    ]);

    act(() => showPlaces([]));
    await pass(10 * LIST_STANDS_MS);
    expect(device.recordingsInDrives).toHaveBeenCalledTimes(3);
    // It is old by now: read as soon as somebody looks.
    act(() => showPlaces([ID]));
    await pass(0);
    expect(device.recordingsInDrives).toHaveBeenCalledTimes(4);

    // A drive that could not be read is asked again soon.
    alpha.unread = true;
    await pass(LIST_STANDS_MS);
    expect(place()?.face.lead).toMatch(/^The recordings of alpha could not be read/);
    // The same answer says nothing again.
    const heard = vi.fn();
    const stop = publishedStore.subscribe(heard);
    await pass(3_000);
    expect(device.recordingsInDrives).toHaveBeenCalledTimes(6);
    expect(heard).not.toHaveBeenCalled();
    stop();
    alpha.unread = false;
    await pass(10_000);
    expect(place()?.face.lead).toBeNull();
  });

  it("stands on the node of its module where a drive has one, else in the drive's folder", async () => {
    device.filesReadonlyRoots.mockResolvedValue(
      ["alpha", "beta"].map((domain) => ({ domain, drive: "main", write: OPEN })),
    );
    device.filesRoles.mockResolvedValue({ recordings: "media/recordings" });
    device.filesReadonlyList.mockImplementation(async (domain: string) => ({
      editId: null,
      entries: [
        {
          kind: "folder",
          name: "recordings",
          path: "media/recordings",
          node: { id: `kept-${domain}` },
        },
      ],
    }));
    const kept = ["keeper://d/alpha/node/kept-alpha", "keeper://d/beta/node/kept-beta"];
    const { rerender } = render(<Fills />);
    await pass(0);
    expect(place()?.folders).toEqual(kept);
    const at = [{ domain: "alpha", server: "https://hq.example", node: "audio" }];
    rerender(<Fills at={at} />);
    expect(place()?.folders).toEqual(["keeper://d/alpha/node/audio", kept[1]]);
    rerender(<Fills at={[...at, { ...at[0], domain: "beta" }]} />);
    expect(place()?.folders).toEqual(["keeper://d/alpha/node/audio", "keeper://d/beta/node/audio"]);
  });

  it("is not there while the home hides it, and leaves the map with it", async () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["recording", "recordings"] }));
    const { unmount } = render(<Fills />);
    await pass(0);
    expect(device.recordingStatus).not.toHaveBeenCalled();
    act(() => homeStore.getState().applyHome(homeVm()));
    await pass(0);
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });

  it("stands on what was recorded where this device cannot say what it records", async () => {
    device.recordingAudioSetup.mockRejectedValue(new Error("command not found"));
    archive = [hit("a")];
    render(<Fills />);
    await pass(0);
    expect(place()?.reading.text).toBe("1 saved");
    expect(place()?.face.acts[0].off).toBe("keeper could not ask this device what it can record.");
  });
});
