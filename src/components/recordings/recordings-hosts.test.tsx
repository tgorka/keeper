/**
 * One list of recordings in two hosts (all-in-river Epic 3, Story 3.3, E03-REQ-06): the Recordings view
 * and `Find` on the real Recordings stone. What is asked of the archive, what is listed and every question
 * are the same in both, and so is what was filtered.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RecordingFilterVm, RecordingHitVm } from "@/lib/ipc/client";

const device = vi.hoisted(() => ({
  searchRecordings: vi.fn(),
  recordingsSorted: vi.fn(),
  recordingDestinationProfiles: vi.fn(),
  recordingsReconcileNow: vi.fn(),
  recordingRemovePreview: vi.fn(),
  recordingRemove: vi.fn(),
  recordingsInDrives: vi.fn(),
  transcriptionStart: vi.fn(),
  listenRecordingsReconciled: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...device,
  frontendErrorReport: vi.fn(async () => undefined),
}));
const picker = vi.hoisted(() => ({ open: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-dialog", () => picker);

import type { PlaceTarget, PlaceVm } from "@/components/graph-journey/places/contract";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import {
  RECORDINGS_COPY_ID_LABEL,
  RECORDINGS_OPEN_LABEL,
  RECORDINGS_ROW_ACTIONS_LABEL,
} from "@/components/recordings/recording-row";
import {
  RECORDINGS_COUNT_SLOT,
  RECORDINGS_LIST_LABEL,
  RECORDINGS_MORE_ACTIONS_LABEL,
  RECORDINGS_RECONCILE_LABEL,
} from "@/components/recordings/recordings-browser";
import { RecordingsPane } from "@/components/recordings/recordings-pane";
import {
  REMOVE_RECORDING_CONFIRM,
  REMOVE_RECORDING_LABEL,
} from "@/components/recordings/remove-recording-dialog";
import { TRANSCRIBE_A_FILE_LABEL } from "@/components/transcription/transcribe-a-file";
import {
  TRANSCRIBE_AGAIN_LABEL,
  TRANSCRIBE_AGAIN_TITLE,
} from "@/components/transcription/transcribe-again";
import { WINDOW_ROW_ATTR } from "@/components/ui/window-list";
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import { recordingsVm } from "@/lib/places/recordings";
import { forgetRecordingsHere, recordingsHere } from "@/lib/places/recordings-here";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { recordingsFilterStore } from "@/lib/stores/recordings-filter";
import { transcriptionStore } from "@/lib/stores/transcription";
import { type ListGeometry, withListGeometry } from "@/test/layout";

const ROOT = "/home/ada/tgdrive/recordings";
const PROFILE = { id: "files-tg", name: "main", recordingsRoot: ROOT, subfolder: "recordings" };
const hit = (id: string, parts: Partial<RecordingHitVm> = {}): RecordingHitVm => ({
  sessionId: id,
  relativePath: `2026/${id}`,
  absolutePath: `${ROOT}/2026/${id}`,
  title: id,
  startedTs: 1_700_000_000_000,
  endedTs: 1_700_000_060_000,
  durationMs: 60_000,
  totalBytes: 40_000_000,
  durability: "local",
  tags: [],
  playablePath: `${ROOT}/2026/${id}/audio-0001.m4a`,
  transcript: null,
  transcribable: true,
  ...parts,
});
const ARCHIVE = [
  hit("Harbor call", { tags: ["harbor", "calls"], transcript: `${ROOT}/2026/Harbor call/t.json` }),
  hit("Walk", { tags: ["harbor"] }),
  hit("Standup"),
];

const deed = async () => null;
const onTarget = vi.fn<(target: PlaceTarget) => void>();
const onRow = vi.fn<(id: string | null) => void>();
const back = vi.fn();
/** The keys that came as far as the map around the stone. */
const onMapKey = vi.fn<(key: string) => void>();
function Stone() {
  const place = recordingsVm({
    status: IDLE_RECORDING_STATUS,
    recordedMs: null,
    level: null,
    warning: null,
    title: null,
    profiles: [PROFILE],
    folders: [],
    drives: [],
    setup: null,
    saved: { rows: [], total: 9_000 },
    create: null,
    archive: true,
    finds: true,
    canReveal: true,
    nowMs: 0,
    do: {
      pause: deed,
      resume: deed,
      finish: deed,
      dismiss: deed,
      quiet: deed,
      reveal: deed,
      find: () => null,
      back,
      leave: () => {},
      room: () => null,
      only: () => {},
    },
  }) as PlaceVm;
  return (
    <ul onKeyDown={(event) => onMapKey(event.key)}>
      <PlaceStone
        place={place}
        bounds={{ left: 400, top: 160, width: 615, height: 540 }}
        cutout="outcrop-water"
        onlyFresh={false}
        onOnlyFresh={() => {}}
        pin={null}
        returnedTo={null}
        onRow={onRow}
        onTarget={onTarget}
        driveOf={() => undefined}
      />
    </ul>
  );
}

/** What the archive was asked last. */
const askedLast = () => device.searchRecordings.mock.lastCall?.[0] as RecordingFilterVm;
const listed = () =>
  within(screen.getByRole("list", { name: RECORDINGS_LIST_LABEL }))
    .getAllByRole("listitem")
    .map((row) => row.textContent ?? "");
const count = () => document.querySelector(`[data-slot="${RECORDINGS_COUNT_SLOT}"]`)?.textContent;
const field = (name: string) => screen.getByLabelText(name);
const write = (name: string, value: string) => fireEvent.change(field(name), { target: { value } });
async function choose(menu: string | RegExp, item: string | RegExp) {
  fireEvent.pointerDown(await screen.findByRole("button", { name: menu }), {
    button: 0,
    ctrlKey: false,
  });
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
}

beforeEach(() => {
  for (const one of Object.values(device)) one.mockReset();
  // As the engine: every word and every tag has to be there, and the count is of the whole archive.
  device.searchRecordings.mockImplementation(async (filter: RecordingFilterVm) => {
    const rows = ARCHIVE.filter(
      ({ title, tags }) =>
        (title ?? "").toLowerCase().includes(filter.query.toLowerCase()) &&
        filter.tags.every((tag) => tags.includes(tag)),
    );
    return { rows, total: rows.length === ARCHIVE.length ? 9_000 : rows.length };
  });
  device.recordingsSorted.mockResolvedValue({
    sorted: true,
    stay: true,
    drives: [],
    unread: false,
  });
  device.recordingDestinationProfiles.mockResolvedValue([PROFILE]);
  device.recordingsReconcileNow.mockResolvedValue(true);
  device.recordingsInDrives.mockResolvedValue([]);
  device.listenRecordingsReconciled.mockResolvedValue(() => {});
  device.transcriptionStart.mockResolvedValue(undefined);
  capabilitiesStore.getState().applySnapshot({
    ...DEFAULT_CAPABILITIES,
    recording: true,
    transcription: true,
    revealInFileManager: true,
  });
  recordingsHere.setState({ profiles: [PROFILE] });
  onTarget.mockReset();
  onMapKey.mockReset();
  back.mockReset();
});
afterEach(() => {
  cleanup();
  forgetRecordingsHere();
  transcriptionStore.setState({ jobs: {} });
});

describe.each([
  ["the view", RecordingsPane],
  ["the stone", Stone],
])("recordings in %s", (_, Host) => {
  async function stand() {
    const view = render(<Host />);
    await screen.findByRole("button", { name: `${RECORDINGS_COPY_ID_LABEL}: Walk` });
    return view;
  }

  it("asks the archive for a word, two tags, a person, dates and a kind, and counts all of it", async () => {
    await stand();
    expect(count()).toBe("9,000 sessions");
    device.recordingsSorted.mockResolvedValue({
      sorted: true,
      stay: true,
      unread: false,
      drives: [{ profileId: "files-tg", recordings: [{ folder: "recordings/2026/Harbor call" }] }],
    });
    fireEvent.click(screen.getByRole("button", { name: "Conversations" }));
    await waitFor(() => expect(askedLast().folders?.of).toEqual(["files-tg/2026/Harbor call"]));
    await choose("Tag", "harbor");
    await choose("Tag", "calls");
    write("Search recordings", "harbor");
    write("Participant", "Ada");
    write("Start date", "2026-12-01");
    write("End date", "2026-12-24");
    await choose("Durability", "on the drive");
    await waitFor(() =>
      expect(askedLast()).toEqual({
        query: "harbor",
        tags: ["harbor", "calls"],
        participant: "Ada",
        startTs: new Date("2026-12-01T00:00:00").getTime(),
        endTs: new Date("2026-12-24T23:59:59.999").getTime(),
        durability: "pushed",
        profileId: null,
        folders: { stay: true, of: ["files-tg/2026/Harbor call"], sessions: [] },
        limit: null,
      }),
    );
    await waitFor(() => expect(count()).toBe("1 session"));
    expect(listed()).toHaveLength(1);
    expect(listed()[0]).toContain("Harbor call");
  });

  it("keeps what was filtered while the person is away, asks for nothing else first, and writes it nowhere", async () => {
    const setItem = vi.fn();
    const keeps = { getItem: () => null, setItem, removeItem: () => {}, clear: () => {} };
    vi.stubGlobal("localStorage", keeps);
    vi.stubGlobal("sessionStorage", keeps);
    const first = await stand();
    fireEvent.click(screen.getByRole("button", { name: "Conversations" }));
    await waitFor(() => expect(askedLast().folders).toBeDefined());
    write("Search recordings", "walk");
    await waitFor(() => expect(askedLast().query).toBe("walk"));
    first.unmount();

    device.searchRecordings.mockClear();
    const second = render(<Host />);
    expect(field("Search recordings")).toHaveValue("walk");
    expect(screen.getByRole("button", { name: "Conversations" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await waitFor(() => expect(device.searchRecordings).toHaveBeenCalled());
    expect(device.searchRecordings.mock.calls[0]?.[0]).toMatchObject({
      query: "walk",
      folders: { stay: true },
    });
    second.unmount();

    vi.unstubAllGlobals();
    expect(setItem).not.toHaveBeenCalled();
    expect(document.cookie).not.toContain("walk");
  });

  it("asks before it transcribes over a transcript, and Cancel starts nothing", async () => {
    await stand();
    const again = `${TRANSCRIBE_AGAIN_LABEL}…: Harbor call`;
    fireEvent.click(screen.getByRole("button", { name: again }));
    const question = await screen.findByRole("alertdialog", { name: TRANSCRIBE_AGAIN_TITLE });
    fireEvent.click(within(question).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(device.transcriptionStart).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: again }));
    fireEvent.click(await screen.findByRole("button", { name: TRANSCRIBE_AGAIN_LABEL }));
    await waitFor(() => expect(device.transcriptionStart).toHaveBeenCalledOnce());
    expect(device.transcriptionStart.mock.calls[0]?.[0]).toBe(ARCHIVE[0].absolutePath);
    expect(device.transcriptionStart.mock.calls[0]?.[2]).toBe(true);
  });

  it("asks before it removes a recording, and Cancel removes nothing", async () => {
    device.recordingRemovePreview.mockResolvedValue({
      folder: "recordings/2026/Walk",
      drive: "tgdrive",
      bytes: 40_000_000,
      files: 3,
      durability: "local",
      notes: [],
    });
    device.recordingRemove.mockResolvedValue({ notesFailed: [] });
    await stand();
    await choose(`${RECORDINGS_ROW_ACTIONS_LABEL}: Walk`, REMOVE_RECORDING_LABEL);
    await screen.findByRole("button", { name: REMOVE_RECORDING_CONFIRM });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(device.recordingRemove).not.toHaveBeenCalled();

    await choose(`${RECORDINGS_ROW_ACTIONS_LABEL}: Walk`, REMOVE_RECORDING_LABEL);
    fireEvent.click(await screen.findByRole("button", { name: REMOVE_RECORDING_CONFIRM }));
    await waitFor(() => expect(device.recordingRemove).toHaveBeenCalledExactlyOnceWith("Walk"));
  });

  it("transcribes one, reconciles, copies an id and transcribes a file", async () => {
    const writeText = vi.fn(async () => undefined);
    vi.stubGlobal(
      "navigator",
      Object.assign(Object.create(navigator), { clipboard: { writeText } }),
    );
    try {
      await stand();
      fireEvent.click(screen.getByRole("button", { name: "Transcribe: Walk" }));
      await waitFor(() => expect(device.transcriptionStart).toHaveBeenCalledOnce());
      expect(device.transcriptionStart.mock.calls[0]?.[2]).toBe(false);
      await choose(RECORDINGS_MORE_ACTIONS_LABEL, RECORDINGS_RECONCILE_LABEL);
      expect(device.recordingsReconcileNow).toHaveBeenCalledOnce();
      fireEvent.click(screen.getByRole("button", { name: `${RECORDINGS_COPY_ID_LABEL}: Walk` }));
      expect(writeText).toHaveBeenCalledExactlyOnceWith("Walk");
      fireEvent.click(screen.getByRole("button", { name: TRANSCRIBE_A_FILE_LABEL }));
      await waitFor(() => expect(picker.open).toHaveBeenCalled());
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("draws only the rows in sight of nine thousand", async () => {
    const geometry: ListGeometry = withListGeometry({ viewport: 680, row: 68 });
    try {
      const many = Array.from({ length: 9_000 }, (_, at) => hit(`s${at}`));
      device.searchRecordings.mockResolvedValue({ rows: many, total: 9_000 });
      render(<Host />);
      await screen.findByRole("button", { name: `${RECORDINGS_COPY_ID_LABEL}: s0` });
      expect(document.querySelectorAll(`[${WINDOW_ROW_ATTR}]`).length).toBeLessThan(40);
    } finally {
      geometry.undo();
    }
  });
});

describe("Find on the stone alone", () => {
  const nameOf = (title: string) => `${RECORDINGS_OPEN_LABEL}: ${title}`;

  it("has no title of the view's, begins in its search, and goes back by its button", async () => {
    render(<Stone />);
    await waitFor(() => expect(field("Search recordings")).toHaveFocus());
    expect(screen.getByText("Recordings › Find")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { level: 1 })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "All recordings" }));
    expect(back).toHaveBeenCalled();
  });

  it("opens a recording as a row of the stone does, also one that the stone does not list", async () => {
    const elsewhere = hit("On the server", {
      playablePath: null,
      outside: { here: false } as RecordingHitVm["outside"],
    });
    const nowhere = hit("Nowhere", { playablePath: null });
    device.searchRecordings.mockResolvedValue({
      rows: [hit("Walk"), elsewhere, nowhere],
      total: 3,
    });
    const inDrive = { drive: "main", folder: "recordings/2026/On the server", media: ["e1"] };
    const known = {
      ...elsewhere,
      profileId: "files-tg",
      domain: "tgdrive",
      elsewhere: true,
      inDrive,
    };
    recordingsHere.setState({ listed: [known] });
    render(<Stone />);
    fireEvent.click(await screen.findByRole("button", { name: nameOf("Walk") }));
    expect(onTarget).toHaveBeenLastCalledWith({
      to: "open",
      what: { module: "recordings", id: "Walk", title: "Walk" },
    });
    expect(recordingsHere.getState().found).toMatchObject({
      sessionId: "Walk",
      profileId: "files-tg",
    });
    expect(onRow).toHaveBeenLastCalledWith("Walk");
    expect(document.querySelector('[data-place-row="Walk"]')).toHaveAccessibleName(nameOf("Walk"));
    // What the stone knows of one it lists is what opens it: where its drive has it.
    fireEvent.click(screen.getByRole("button", { name: nameOf("On the server") }));
    expect(recordingsHere.getState().found).toBe(known);
    expect(screen.queryByRole("button", { name: nameOf("Nowhere") })).toBeNull();
  });

  describe("the keys of what stands open over it are not the map's", () => {
    // What moves on the map, and what changes its light, its motion and its Inspector.
    const press = (on: Element) => {
      for (const key of ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "l", "m", "i"]) {
        fireEvent.keyDown(on, { key });
      }
    };

    it("in the question before a removal, whose refusal is heard", async () => {
      device.recordingRemovePreview.mockResolvedValue({
        folder: "recordings/2026/Walk",
        drive: "tgdrive",
        bytes: 40_000_000,
        files: 3,
        durability: "local",
        notes: [],
      });
      let refuse = (_raw: unknown) => {};
      device.recordingRemove.mockReturnValue(
        new Promise((_, no) => {
          refuse = no;
        }),
      );
      render(<Stone />);
      await choose(`${RECORDINGS_ROW_ACTIONS_LABEL}: Walk`, REMOVE_RECORDING_LABEL);
      const remove = await screen.findByRole("button", { name: REMOVE_RECORDING_CONFIRM });
      press(remove);
      fireEvent.click(remove);
      press(screen.getByRole("alertdialog"));
      expect(onMapKey).not.toHaveBeenCalled();
      await act(async () => refuse({ code: "internal", message: "The drive can only be read." }));
      expect(await screen.findByRole("alert")).toHaveTextContent("The drive can only be read.");
    });

    it("in the menu of tags", async () => {
      render(<Stone />);
      fireEvent.pointerDown(await screen.findByRole("button", { name: "Tag" }), {
        button: 0,
        ctrlKey: false,
      });
      press(await screen.findByRole("menuitem", { name: "harbor" }));
      expect(onMapKey).not.toHaveBeenCalled();
      expect(screen.getByRole("menu")).toBeInTheDocument();
    });

    it("with Alt, Ctrl and Meta as well, which go on from the body itself", async () => {
      render(<Stone />);
      const search = await screen.findByLabelText("Search recordings");
      const tag = await screen.findByRole("button", { name: "Tag" });
      fireEvent.pointerDown(tag, { button: 0, ctrlKey: false });
      const entry = await screen.findByRole("menuitem", { name: "harbor" });
      const held = ["altKey", "ctrlKey", "metaKey"].map((held) => ({ [held]: true }));
      for (const with_ of held) fireEvent.keyDown(entry, { key: "ArrowLeft", ...with_ });
      expect(onMapKey).not.toHaveBeenCalled();
      for (const with_ of held) fireEvent.keyDown(search, { key: "ArrowLeft", ...with_ });
      expect(onMapKey).toHaveBeenCalledTimes(3);
    });

    it("in the transcript, which Escape closes and nothing else with it", async () => {
      render(<Stone />);
      fireEvent.click(await screen.findByRole("button", { name: "Show transcript: Harbor call" }));
      const transcript = await screen.findByRole("dialog", { name: "Transcript" });
      press(transcript);
      expect(onMapKey).not.toHaveBeenCalled();
      fireEvent.keyDown(transcript, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(back).not.toHaveBeenCalled();
      expect(screen.getByText("Recordings › Find")).toBeInTheDocument();
    });
  });

  describe("a kind that is still on its way", () => {
    let slow: ((sorted: unknown) => void)[];
    const answer = () =>
      act(async () => {
        for (const say of slow) {
          say({
            sorted: true,
            stay: true,
            unread: false,
            drives: [{ profileId: "files-tg", recordings: [{ folder: "recordings/2026/Walk" }] }],
          });
        }
      });
    beforeEach(() => {
      slow = [];
      device.recordingsSorted.mockImplementation((only?: string) =>
        only === undefined
          ? Promise.resolve({ sorted: true, stay: true, drives: [], unread: false })
          : new Promise((say) => slow.push(say)),
      );
    });
    const button = (host: HTMLElement, name: string) => within(host).findByRole("button", { name });
    const every = () => expect(recordingsFilterStore.getState()).toMatchObject(EVERY);
    const EVERY = { kind: undefined, folders: undefined };

    it("does not come back once the person asked for all, though they left and returned", async () => {
      const first = render(<Stone />);
      fireEvent.click(await button(first.container, "Conversations"));
      first.unmount();
      const again = render(<Stone />);
      fireEvent.click(await button(again.container, "All"));
      await answer();
      every();
      expect(await button(again.container, "All")).toHaveAttribute("aria-pressed", "true");
    });

    it("goes on for who left and returned: the list that is here asks for it, whatever becomes of the first", async () => {
      const first = render(<Stone />);
      fireEvent.click(await button(first.container, "Conversations"));
      first.unmount();
      const again = render(<Stone />);
      await button(again.container, "Conversations");
      // The first one is never answered.
      expect(slow).toHaveLength(2);
      const [left, here] = slow;
      slow = [here];
      await answer();
      expect(await button(again.container, "Conversations")).toHaveAttribute(
        "aria-pressed",
        "true",
      );
      const { folders } = recordingsFilterStore.getState();
      // Or long after the list that asked it is gone.
      await act(async () => left({ sorted: true, stay: false, unread: true, drives: [] }));
      expect(recordingsFilterStore.getState()).toMatchObject({ folders, kindNote: null });
    });

    it("hides no kinds that a later answer of the same list offered", async () => {
      recordingsFilterStore.setState({
        kind: "conversation",
        folders: { stay: true, of: [], sessions: [] },
      });
      const { container } = render(<Stone />);
      fireEvent.click(await button(container, "All"));
      expect(await button(container, "Monologues")).toBeInTheDocument();
      await act(async () => slow[0]({ sorted: false, stay: true, unread: true, drives: [] }));
      expect(within(container).queryByRole("button", { name: "Monologues" })).not.toBeNull();
    });

    it("undoes no press made meanwhile in the other host, nor the clearing of the filters", async () => {
      const stone = render(<Stone />);
      const view = render(<RecordingsPane />);
      fireEvent.click(await button(view.container, "Conversations"));
      fireEvent.click(await button(stone.container, "All"));
      await answer();
      every();

      slow = [];
      const search = within(stone.container).getByLabelText("Search recordings");
      fireEvent.change(search, { target: { value: "nobody recorded this" } });
      fireEvent.click(await button(view.container, "Conversations"));
      fireEvent.click(await button(stone.container, "Clear filters"));
      await answer();
      every();
      expect(search).toHaveValue("");
    });
  });

  it("sends nobody to a view this device does not have", async () => {
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    device.searchRecordings.mockResolvedValue({ rows: [], total: 0 });
    render(<Stone />);
    expect(await screen.findByText(/^Nothing recorded yet/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Go to Recording" })).toBeNull();
  });

  it("has the view open no recording by its name: there it is as it was", async () => {
    render(<RecordingsPane />);
    await screen.findByRole("button", { name: `${RECORDINGS_COPY_ID_LABEL}: Walk` });
    expect(screen.queryByRole("button", { name: nameOf("Walk") })).toBeNull();
  });

  it("turns nothing back that the other host chose, though both stand", async () => {
    let landed = () => {};
    device.listenRecordingsReconciled.mockImplementation(async (tell: () => void) => {
      const before = landed;
      landed = () => {
        before();
        tell();
      };
      return () => {};
    });
    const stone = render(<Stone />);
    const view = render(<RecordingsPane />);
    const button = (host: HTMLElement) =>
      within(host).findByRole("button", { name: "Conversations" });
    fireEvent.click(await button(view.container));
    await waitFor(async () =>
      expect(await button(stone.container)).toHaveAttribute("aria-pressed", "true"),
    );
    // The index moved: both ask again, each for the kind that is listed.
    device.recordingsSorted.mockClear();
    await act(async () => landed());
    expect(device.recordingsSorted.mock.calls).toEqual([["conversation"], ["conversation"]]);
  });
});
