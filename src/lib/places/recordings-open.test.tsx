/**
 * A recording opened from the map (graph-modules E03 S5, D-77): the present player and transcript over
 * a recording on this disk, and over one that its drive has, which is fetched first.
 */

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { type ComponentType, Fragment, type PropsWithChildren, StrictMode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { NODE_OPENERS, NodeOpen, openerFor, pressedFill } from "@/lib/contributions/node-open";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { Transcript } from "@/lib/ipc/gen/Transcript";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { fileAssetUrl, readOnlyFileUrl } from "@/lib/viewers/file-asset-url";
import { withListGeometry } from "@/test/layout";
import SHELL_REGISTRY_SNAPSHOT from "../../../catalogue/shell-registry.json";
import { SESSION_TRANSCRIPT_FIXTURE, TRANSCRIPT_FIXTURE } from "../../../dev/transcription-fixture";
import type { SavedRecording } from "./recordings";
import { forgetRecordingsHere, recordingsHere } from "./recordings-here";
import { NO_TRANSCRIPT, TRANSCRIPT_VERSION } from "./recordings-open";

const device = vi.hoisted(() => ({
  mediaBlockResolve: vi.fn(),
  transcriptRead: vi.fn(),
  transcriptMedia: vi.fn(),
  transcriptionStatus: vi.fn(),
  listenTranscriptWritten: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesReadonlyGet: vi.fn(),
  filesReadonlyBytes: vi.fn(),
  filesReadonlyText: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...device,
}));
vi.mock("@/lib/failure", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

const FOLDER = "media/recordings/2026/2026-12-20 0905 harbor-walk";
const ID = "session-1";

const recording = (parts: Partial<SavedRecording> = {}): SavedRecording => ({
  sessionId: ID,
  relativePath: "2026/2026-12-20 0905 harbor-walk",
  absolutePath: `/home/ada/alpha/${FOLDER}`,
  title: "Harbor walk",
  startedTs: 0,
  endedTs: 0,
  durationMs: 42_000,
  totalBytes: 29_000_000,
  durability: "local",
  tags: [],
  playablePath: `/home/ada/alpha/${FOLDER}/audio-0000.m4a`,
  transcript: null,
  transcribable: false,
  profileId: "files-alpha",
  domain: "alpha",
  ...parts,
});
/** The same, of which nothing is on this disk. */
const far = (media: readonly string[], parts: Partial<SavedRecording> = {}) =>
  recording({
    absolutePath: "",
    playablePath: null,
    elsewhere: true,
    entry: "folder",
    inDrive: { drive: "main", folder: FOLDER, media },
    ...parts,
  });

const file = (name: string, parts: Partial<ReadOnlyEntryVm> = {}): ReadOnlyEntryVm => ({
  id: `entry ${name}`,
  name,
  path: `${FOLDER}/${name}`,
  revision: "1",
  kind: name.endsWith(".mov") ? "video" : name.endsWith(".m4a") ? "audio" : "file",
  size: 29_000_000,
  mediaType: null,
  mtimeMs: null,
  local: { state: { kind: "virtual" }, pinned: "none", releaseAtMs: null, arriving: false },
  node: null,
  tags: [],
  ...parts,
});
const materialized = {
  state: { kind: "materialized" },
  pinned: "none",
} as ReadOnlyEntryVm["local"];

const served = (name: string) => readOnlyFileUrl("alpha", `entry ${name}`);
/** The refusals of a body that is here: it is no text, or it is larger than a text may be. */
const HERE = ["not_text", "too_large"];
const written = (transcript: unknown) =>
  new TextEncoder().encode(JSON.stringify(transcript)).buffer;
/** What Rust says of a body asked for as a text. */
const refused = (reason: string) => ({
  code: "UNAVAILABLE",
  reason,
  message: "This file's text is not shown.",
  retryable: true,
});

/** The entries that are in keeper's cache. */
let cached: Set<string>;
let folder: ReadOnlyEntryVm[];
const play = vi.fn(async () => {});

beforeAll(async () => {
  await NODE_OPENERS["recordings.open"].load();
});

let undoGeometry = () => {};
beforeEach(() => {
  undoGeometry = withListGeometry({ viewport: 600, row: 60 }).undo;
  shellRegistryStore.getState().applyRegistry(SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm);
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
  vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(play);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
  play.mockClear();
  cached = new Set();
  folder = [];
  for (const one of Object.values(device)) one.mockReset();
  device.transcriptionStatus.mockResolvedValue(null);
  device.listenTranscriptWritten.mockResolvedValue(() => {});
  device.filesReadonlyList.mockImplementation(async () => ({ entries: folder }));
  device.filesReadonlyGet.mockImplementation(async (_domain, id) => {
    cached.add(id);
  });
  device.filesReadonlyText.mockImplementation(async (_domain, id) => {
    throw refused(cached.has(id) ? "not_text" : "not_cached");
  });
});
afterEach(() => {
  cleanup();
  undoGeometry();
  forgetRecordingsHere();
  vi.restoreAllMocks();
});

const close = vi.fn();
function open(listed: SavedRecording, Mode: ComponentType<PropsWithChildren> = Fragment) {
  recordingsHere.setState({ listed: [listed] });
  const opened = { module: "recordings", id: listed.sessionId, title: "Harbor walk" };
  return render(
    <Mode>
      <NodeOpen opened={opened} onClose={close} />
    </Mode>,
  );
}
const player = () => screen.findByRole("region", { name: "Transcript player" });
const sound = (name: string) => screen.findByLabelText<HTMLMediaElement>(name);

it("opens what the stone lists now, not what was once opened from Find", async () => {
  // Found while its sound was only on the server; it came since.
  recordingsHere.setState({ found: far(["entry audio-0000.m4a"]) });
  device.mediaBlockResolve.mockReturnValue(new Promise(() => {}));
  open(recording());
  await waitFor(() => expect(device.mediaBlockResolve).toHaveBeenCalled());
  expect(device.filesReadonlyList).not.toHaveBeenCalled();
});

describe("a recording on this disk (E03-REQ-16)", () => {
  const block = (parts: object) => ({
    transcribed: false,
    transcriptPath: null,
    media: {
      parts: [
        {
          file: "audio-0000.m4a",
          offset: 0,
          duration: 42,
          screen: {
            via: "recording",
            sessionId: ID,
            relativePath: "r/audio-0000.m4a",
            kind: "audio",
          },
          camera: null,
          audioTracks: [],
          here: true,
        },
      ],
      hasCamera: false,
      hasScreen: false,
    },
    ...parts,
  });

  it("opens the player beside its transcript, and a line seeks", async () => {
    const { path } = SESSION_TRANSCRIPT_FIXTURE;
    const { media } = block({});
    device.mediaBlockResolve.mockResolvedValue(block({ transcribed: true, transcriptPath: path }));
    device.transcriptRead.mockResolvedValue({ ...TRANSCRIPT_FIXTURE, path });
    device.transcriptMedia.mockResolvedValue(media);
    open(recording());
    await player();
    expect(device.mediaBlockResolve).toHaveBeenCalledWith(null, `session = "${ID}"`);
    expect(screen.getByText("The recordings and voices stay in our drive.")).toBeInTheDocument();
    const heard = await sound("audio-0000.m4a");
    fireEvent.click(screen.getByRole("button", { name: "Play from 00:00:06" }));
    fireEvent.loadedMetadata(heard);
    expect(heard.currentTime).toBe(6);
    expect(play).toHaveBeenCalled();
    // It is this disk's own: it is corrected here as in Recordings, and nothing is fetched.
    expect(screen.getByRole("button", { name: "Transcript actions" })).toBeInTheDocument();
    expect(device.filesReadonlyGet).not.toHaveBeenCalled();
  });

  it("opens paused", async () => {
    device.mediaBlockResolve.mockResolvedValue(block({}));
    open(recording());
    fireEvent.loadedMetadata(await sound("audio-0000.m4a"));
    expect(play).not.toHaveBeenCalled();
  });

  it("without a transcript, has the player and says that there is none", async () => {
    device.mediaBlockResolve.mockResolvedValue(block({}));
    open(recording());
    await player();
    expect(screen.getByText(NO_TRANSCRIPT)).toBeInTheDocument();
    expect(device.transcriptRead).not.toHaveBeenCalled();
  });

  it("says why it could not be opened, and tries again", async () => {
    device.mediaBlockResolve.mockRejectedValueOnce({ message: "the manifest cannot be read" });
    device.mediaBlockResolve.mockResolvedValueOnce(block({}));
    open(recording());
    expect(await screen.findByRole("alert")).toHaveTextContent("The manifest cannot be read.");
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await player();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("one of a drive whose block Rust refuses (D-77)", () => {
  it("plays all the same, by its entries", async () => {
    const SOUND = "audio-0000.m4a";
    device.mediaBlockResolve.mockRejectedValue({ message: "a newer keeper wrote its transcript" });
    folder = [file(SOUND, { local: materialized })];
    const inDrive = { drive: "main", folder: FOLDER, media: [`entry ${SOUND}`] };
    open(recording({ elsewhere: false, inDrive }));
    expect((await sound(SOUND)).src).toBe(fileAssetUrl("files-alpha", `${FOLDER}/${SOUND}`));
  });

  it("reads transcripts up to the version Rust writes", () => {
    const model = readFileSync(
      resolve(
        import.meta.dirname,
        "../../../src-tauri/crates/keeper-notes/src/transcription/model.rs",
      ),
      "utf8",
    );
    expect(model).toContain(`pub const TRANSCRIPT_VERSION: u32 = ${TRANSCRIPT_VERSION};`);
  });
});

describe("one that is only on the server (E03-REQ-17)", () => {
  const SOUND = "audio-0000.m4a";

  it("says its size and offers to fetch it; then it plays", async () => {
    folder = [file(SOUND), file("manifest.json", { size: 900 })];
    open(far([`entry ${SOUND}`]));
    expect(await screen.findByText("Its sound is on the server: 29 MB.")).toBeInTheDocument();
    expect(device.filesReadonlyList).toHaveBeenCalledWith("alpha", "main", FOLDER);
    expect(await screen.findByText(NO_TRANSCRIPT)).toBeInTheDocument();
    // Nothing comes, and nothing is there to play, before the person says so.
    expect(device.filesReadonlyGet).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "Transcript player" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
    await player();
    expect(device.filesReadonlyGet.mock.calls).toEqual([["alpha", `entry ${SOUND}`]]);
    expect((await sound(SOUND)).src).toBe(served(SOUND));
    expect(screen.queryByRole("button", { name: "Fetch" })).toBeNull();
  });

  it.each(HERE)("asks no second time for what was fetched before (%s)", async (reason) => {
    device.filesReadonlyText.mockRejectedValue(refused(reason));
    folder = [file(SOUND)];
    open(far([`entry ${SOUND}`]));
    expect((await sound(SOUND)).src).toBe(served(SOUND));
    expect(screen.queryByRole("button", { name: "Fetch" })).toBeNull();
    expect(device.filesReadonlyGet).not.toHaveBeenCalled();
  });

  it("says why it did not come, and fetches it again", async () => {
    folder = [file(SOUND)];
    device.filesReadonlyGet.mockRejectedValueOnce({ message: "keeper is offline" });
    open(far([`entry ${SOUND}`]));
    fireEvent.click(await screen.findByRole("button", { name: "Fetch" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("keeper is offline.");
    fireEvent.click(screen.getByRole("button", { name: "Fetch again" }));
    await player();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("hears of a refusal though Fetch was pressed the moment it was drawn", async () => {
    folder = [file(SOUND)];
    device.filesReadonlyGet.mockRejectedValue({ message: "keeper is offline" });
    // Before React has run the effects of what it drew, which StrictMode then runs twice.
    const press = new MutationObserver(() => {
      const fetch = screen.queryByRole("button", { name: "Fetch" });
      if (fetch === null) return;
      press.disconnect();
      fetch.click();
    });
    press.observe(document.body, { childList: true, subtree: true });
    open(far([`entry ${SOUND}`]), StrictMode);
    expect(await screen.findByRole("alert")).toHaveTextContent("keeper is offline.");
  });

  it("can be stopped: what was on its way still comes, and nothing after it", async () => {
    const [first, second] = ["screen-0000.mov", "screen-0001.mov"];
    folder = [file(second), file(first)];
    let came = () => {};
    device.filesReadonlyGet.mockImplementationOnce(
      () => new Promise<void>((done) => (came = done)),
    );
    open(far([`entry ${first}`, `entry ${second}`]));
    expect(
      await screen.findByText("Its picture and sound are on the server: 58 MB."),
    ).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
    expect(screen.getByText("Fetching 58 MB, file 1 of 2.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(screen.getByText(/^Stopped\. The file that was on its way/)).toBeInTheDocument();
    // Pressed again before it came: it is waited for, not asked for twice.
    fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await act(async () => came());
    expect(device.filesReadonlyGet.mock.calls).toEqual([["alpha", `entry ${first}`]]);
    expect(
      await screen.findByText("Its picture and sound are on the server: 29 MB."),
    ).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
    // In their order, though the folder lists them in another.
    expect((await sound(first)).src).toBe(served(first));
    expect(screen.getByText(/^Part 1 of 2/)).toBeInTheDocument();
  });

  it("says no more that a file is coming once it failed after a Stop", async () => {
    folder = [file(SOUND)];
    let fail = (_: unknown) => {};
    device.filesReadonlyGet.mockImplementationOnce(
      () =>
        new Promise<void>((_, no) => {
          fail = no;
        }),
    );
    open(far([`entry ${SOUND}`]));
    fireEvent.click(await screen.findByRole("button", { name: "Fetch" }));
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(screen.getByText(/^Stopped/)).toBeInTheDocument();
    await act(async () => fail({ message: "keeper is offline" }));
    expect(screen.queryByText(/^Stopped/)).toBeNull();
    expect(screen.getByText("Its sound is on the server: 29 MB.")).toBeInTheDocument();
  });

  it("fetches nothing more once it is closed", async () => {
    folder = [file("audio-0000.m4a"), file("audio-0001.m4a")];
    let came = () => {};
    device.filesReadonlyGet.mockImplementationOnce(
      () => new Promise<void>((done) => (came = done)),
    );
    const view = open(far(folder.map(({ id }) => id)));
    fireEvent.click(await screen.findByRole("button", { name: "Fetch" }));
    view.unmount();
    await act(async () => came());
    expect(device.filesReadonlyGet).toHaveBeenCalledOnce();
  });

  const transcribed = (transcript: Partial<Transcript> = {}) => {
    const { source } = TRANSCRIPT_FIXTURE.transcript;
    const parts = [
      { file: "screen-0000.mov", offset: 0, duration: 21, tracks: source.parts[0].tracks },
      { file: "screen-0001.mov", offset: 21, duration: 21, tracks: source.parts[0].tracks },
    ];
    device.filesReadonlyBytes.mockResolvedValue(
      written({
        ...TRANSCRIPT_FIXTURE.transcript,
        source: { ...source, parts },
        ...transcript,
      }),
    );
  };

  it("shows its transcript at once, read only, and plays by its lines once the rest came", async () => {
    transcribed();
    const names = ["screen-0000.mov", "screen-0001.mov", "camera-0001.mov"];
    folder = [...names.map((name) => file(name)), file("transcript.json", { size: 40_000 })];
    open(far(names.map((name) => `entry ${name}`)));
    expect(
      await screen.findByText("Its picture and sound are on the server: 87 MB."),
    ).toBeVisible();
    expect(await screen.findByText("Kowalsky will join us today.")).toBeInTheDocument();
    expect(device.filesReadonlyBytes).toHaveBeenCalledWith("alpha", "entry transcript.json");
    // Where it lies on the server nobody corrects it, and nothing plays yet.
    expect(screen.queryByRole("button", { name: "Transcript actions" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Play from 00:00:06" })).toBeNull();
    expect(device.transcriptRead).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
    await player();
    // The camera beside the part of its number, on the transcript's timeline.
    fireEvent.click(await screen.findByRole("button", { name: "Go to 00:00:15, u3" }));
    fireEvent.change(screen.getByRole("slider", { name: "Scrub" }), { target: { value: "30" } });
    expect((await sound("screen-0001.mov")).src).toBe(served("screen-0001.mov"));
    expect((await sound("camera-0001.mov")).src).toBe(served("camera-0001.mov"));
  });

  it("plays without a transcript that cannot be read, and says so", async () => {
    transcribed({ version: 2 });
    folder = [file(SOUND), file("transcript.json", { size: 40_000 })];
    cached.add(`entry ${SOUND}`);
    open(far([`entry ${SOUND}`]));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /a newer keeper may have written it/,
    );
    await player();
    expect(screen.queryByText(NO_TRANSCRIPT)).toBeNull();
  });

  it("does not hold back sound that is here for its transcript, and goes on where it was", async () => {
    transcribed();
    const bytes = await device.filesReadonlyBytes();
    let answer = () => {};
    device.filesReadonlyBytes.mockImplementation(
      () =>
        new Promise((done) => {
          answer = () => done(bytes);
        }),
    );
    const parts = ["screen-0000.mov", "screen-0001.mov"];
    for (const name of parts) cached.add(`entry ${name}`);
    folder = [...parts.map((name) => file(name)), file("transcript.json", { size: 40_000 })];
    open(far(parts.map((name) => `entry ${name}`)));
    const early = await sound(parts[0]);
    expect(screen.getByText("Opening its transcript.")).toBeInTheDocument();
    fireEvent.loadedMetadata(early);
    early.currentTime = 9;
    fireEvent.timeUpdate(early);
    fireEvent.play(early);
    play.mockClear();
    await act(async () => answer());
    await screen.findByText("Kowalsky will join us today.");
    const late = await sound(parts[0]);
    fireEvent.loadedMetadata(late);
    expect(late).not.toBe(early);
    expect(late.currentTime).toBe(9);
    expect(play).toHaveBeenCalled();
  });

  it("plays the parts alone, not a sound somebody put beside them", async () => {
    transcribed();
    const parts = ["screen-0000.mov", "screen-0001.mov"];
    const names = [...parts, "extra.m4a"];
    folder = [...names.map((name) => file(name)), file("transcript.json", { size: 40_000 })];
    open(far(names.map((name) => `entry ${name}`)));
    expect(
      await screen.findByText("Its picture and sound are on the server: 58 MB."),
    ).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Fetch" }));
    expect(await screen.findByText(/^Part 1 of 2/)).toBeInTheDocument();
    expect(device.filesReadonlyGet).not.toHaveBeenCalledWith("alpha", "entry extra.m4a");
  });

  it("plays from the drive's folder one that is here and that the index does not know", async () => {
    folder = [file(SOUND, { local: materialized })];
    open(far([`entry ${SOUND}`], { elsewhere: false }));
    expect((await sound(SOUND)).src).toBe(fileAssetUrl("files-alpha", `${FOLDER}/${SOUND}`));
    expect(device.filesReadonlyText).not.toHaveBeenCalled();
    expect(device.filesReadonlyGet).not.toHaveBeenCalled();
  });

  it("leaves out sound that is not the recording's, and says where there is none", async () => {
    folder = [file("note-to-self.m4a")];
    open(far([]));
    expect(await screen.findByText("There is nothing to play in it.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Fetch" })).toBeNull();
  });
});

describe("the frame every module opens in (D-77)", () => {
  beforeEach(() => close.mockClear());

  it("is a dialog with the name of what is open, and closes by Escape, its cross and its foot", async () => {
    folder = [];
    open(far([]));
    const dialog = screen.getByRole("dialog", { name: "Harbor walk" });
    expect(dialog).toHaveFocus();
    await screen.findByText("There is nothing to play in it.");
    fireEvent.keyDown(dialog, { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Close viewer" }));
    fireEvent.click(screen.getByRole("button", { name: "Back to river" }));
    expect(close).toHaveBeenCalledTimes(3);
  });

  it("closes by Escape though the button that had the focus went as it was pressed", async () => {
    folder = [file("audio-0000.m4a")];
    device.filesReadonlyGet.mockImplementation(() => new Promise(() => {}));
    open(far(["entry audio-0000.m4a"]));
    const fetch = await screen.findByRole("button", { name: "Fetch" });
    fetch.focus();
    fireEvent.click(fetch);
    expect(document.body).toHaveFocus();
    // Tab goes on inside it, and Escape is its own still.
    fireEvent.keyDown(document.body, { key: "Tab" });
    expect(screen.getByRole("dialog", { name: "Harbor walk" })).toHaveFocus();
    (document.activeElement as HTMLElement).blur();
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(close).toHaveBeenCalledOnce();
  });

  it("leaves Escape to a field of the fill that has something to take back", async () => {
    device.mediaBlockResolve.mockResolvedValue({
      transcribed: true,
      transcriptPath: TRANSCRIPT_FIXTURE.path,
      media: { parts: [], hasCamera: false, hasScreen: false },
    });
    device.transcriptRead.mockResolvedValue(TRANSCRIPT_FIXTURE);
    device.transcriptMedia.mockResolvedValue({ parts: [], hasCamera: false, hasScreen: false });
    open(recording());
    const search = await screen.findByRole("searchbox", { name: "Search the transcript" });
    fireEvent.change(search, { target: { value: "keeper" } });
    fireEvent.keyDown(search, { key: "Escape" });
    expect(search).toHaveValue("");
    expect(close).not.toHaveBeenCalled();
    fireEvent.keyDown(search, { key: "Escape" });
    expect(close).toHaveBeenCalledOnce();
  });

  it("says so where the list has let go of it", async () => {
    render(
      <NodeOpen opened={{ module: "recordings", id: "gone", title: "Gone" }} onClose={close} />,
    );
    expect(screen.getByText("This recording is not in the list any more.")).toBeInTheDocument();
  });

  it("asks for nothing and draws nothing until the press has brought it, and may be asked again", async () => {
    const load = vi.fn(async () => ({ default: ({ name }: { name: string }) => <p>{name}</p> }));
    load.mockRejectedValueOnce(new Error("no chunk"));
    const Fill = pressedFill(load);
    const view = render(<Fill name="harbor walk" />);
    expect(view.container).toBeEmptyDOMElement();
    expect(load).not.toHaveBeenCalled();
    await expect(Fill.load()).rejects.toThrow("no chunk");
    await Fill.load();
    view.rerender(<Fill name="harbor walk" />);
    expect(view.container).toHaveTextContent("harbor walk");
  });

  it("brings a module's own code before it is drawn, and refuses a module that opens nothing", async () => {
    await expect(openerFor("recordings")).resolves.toBe(NodeOpen);
    await expect(openerFor("wiki")).rejects.toThrow(/no fill/);
    await waitFor(() => expect(close).not.toHaveBeenCalled());
  });
});
