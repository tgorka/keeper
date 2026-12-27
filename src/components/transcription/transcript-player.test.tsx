/** What the player says and offers when a part does not play. */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  PAUSE_LABEL,
  PLAY_LABEL,
  PLAY_REFUSED_LABEL,
} from "@/components/notes/editor/media-playback";
import {
  type DesktopVm,
  type MediaRef,
  recordingNoteTargets,
  recordingOpenPath,
  syncOpenEntry,
  type TranscriptMediaVm,
} from "@/lib/ipc/client";
import { MOST_IN_MEMORY, MOST_UNASKED } from "@/lib/playable-media";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { platformStore } from "@/lib/stores/platform";
import {
  NO_DECODER_SENTENCE,
  OPEN_ELSEWHERE_LABEL,
  TOO_LARGE_SENTENCE,
  TranscriptPlayer,
  type TranscriptPlayerHandle,
  UNREAD_SENTENCE,
} from "./transcript-player";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  syncOpenEntry: vi.fn(async () => {}),
  recordingOpenPath: vi.fn(async () => {}),
  recordingNoteTargets: vi.fn(),
}));

const IN_DRIVE: MediaRef = {
  via: "file",
  profileId: "files-1",
  relativePath: "media/recordings/2026/walk omi/audio.mp3",
  kind: "audio",
};
const IN_RECORDINGS: MediaRef = {
  via: "recording",
  sessionId: "S1",
  relativePath: "2026/walk/audio.mp3",
  kind: "audio",
};
const media = (screenRef: MediaRef): TranscriptMediaVm => ({
  parts: [
    {
      file: "audio.mp3",
      offset: 0,
      duration: 40,
      screen: screenRef,
      camera: null,
      audioTracks: [],
      here: true,
    },
  ],
  hasCamera: false,
  hasScreen: false,
});
const show = (ref: MediaRef) =>
  render(
    <TranscriptPlayer
      media={media(ref)}
      follow
      onFollowChange={() => {}}
      onTime={() => {}}
      onJump={() => {}}
    />,
  );
const audio = () => document.querySelector("audio") as HTMLAudioElement;
const fail = (code: number) => {
  Object.defineProperty(audio(), "error", { configurable: true, value: { code, message: "why" } });
  act(() => void audio().dispatchEvent(new Event("error")));
};

/** Two parts, one after the other. */
const parted = (): TranscriptMediaVm => {
  const { parts, ...rest } = media(IN_DRIVE);
  const second = { ...IN_DRIVE, relativePath: "media/recordings/2026/walk omi/b.mp3" };
  return {
    ...rest,
    parts: [parts[0], { ...parts[0], file: "b.mp3", offset: 40, screen: second }],
  };
};
let ready: TranscriptPlayerHandle | null = null;
const showParts = () =>
  render(
    <TranscriptPlayer
      ref={(handle) => {
        ready = handle;
      }}
      media={parted()}
      follow
      onFollowChange={() => {}}
      onTime={() => {}}
      onJump={() => {}}
    />,
  );
/** Linux, with every file as large as `total`; answers how often bytes were asked for. */
function linux(total: number) {
  platformStore.setState({ desktop: { chord: "linux" } as DesktopVm });
  URL.createObjectURL = () => "blob:keeper/1";
  URL.revokeObjectURL = () => {};
  const fetched = vi.fn(async (_url: string, { headers }: { headers: { Range: string } }) => {
    const from = Number(/\d+/.exec(headers.Range)?.[0]);
    return {
      ok: true,
      headers: new Headers({ "Content-Range": `bytes ${from}-${total - 1}/${total}` }),
      blob: async () => ({ size: from === 0 ? 1 : total - from, type: "audio/mpeg" }) as Blob,
    };
  });
  vi.stubGlobal("fetch", fetched);
  vi.stubGlobal("Blob", class {});
  return fetched;
}
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 20)));

beforeEach(() => {
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, revealInFileManager: true },
  });
  // As an engine does: a press is told once, and of one that does not play no pause is told.
  const plays = new WeakSet<HTMLMediaElement>();
  vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(async function (
    this: HTMLMediaElement,
  ) {
    if (plays.has(this)) return;
    plays.add(this);
    this.dispatchEvent(new Event("play"));
  });
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(function (
    this: HTMLMediaElement,
  ) {
    if (plays.delete(this)) this.dispatchEvent(new Event("pause"));
  });
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
});
afterEach(() => {
  platformStore.setState({ desktop: null });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("says what is wrong in one sentence, and opens the part in another app", async () => {
  show(IN_DRIVE);
  expect(screen.queryByRole("alert")).toBeNull();
  fail(4);
  expect(screen.getByRole("alert")).toHaveTextContent(NO_DECODER_SENTENCE);
  // The engine says less of it than is known already.
  fireEvent.click(screen.getByRole("button", { name: PLAY_LABEL }));
  expect(screen.getByRole("alert")).toHaveTextContent(NO_DECODER_SENTENCE);
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: OPEN_ELSEWHERE_LABEL }));
  expect(syncOpenEntry).toHaveBeenCalledWith("files-1", IN_DRIVE.relativePath);
  fail(2);
  expect(screen.getByRole("alert")).toHaveTextContent(UNREAD_SENTENCE);
});

it("offers no other app where there is none to hand it to", () => {
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES } });
  show(IN_DRIVE);
  fail(4);
  expect(screen.getByRole("alert")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: OPEN_ELSEWHERE_LABEL })).toBeNull();
});

it("finds the file of a recording by its session", async () => {
  vi.mocked(recordingNoteTargets).mockResolvedValue([
    {
      relativePath: IN_RECORDINGS.relativePath,
      absolutePath: "/r/2026/walk/audio.mp3",
      kind: "audio",
    },
  ]);
  show(IN_RECORDINGS);
  fail(3);
  fireEvent.click(screen.getByRole("button", { name: OPEN_ELSEWHERE_LABEL }));
  await waitFor(() => expect(recordingOpenPath).toHaveBeenCalledWith("/r/2026/walk/audio.mp3"));
  expect(recordingNoteTargets).toHaveBeenCalledWith("S1");
});

it("keeps saying that a part is too large when Play is pressed, and says it of no other part", async () => {
  linux(MOST_IN_MEMORY + 1);
  showParts();
  expect(await screen.findByRole("alert")).toHaveTextContent(TOO_LARGE_SENTENCE);
  fireEvent.click(screen.getByRole("button", { name: PLAY_LABEL }));
  expect(screen.getByRole("alert")).toHaveTextContent(TOO_LARGE_SENTENCE);
  expect(screen.getByRole("button", { name: PLAY_LABEL })).toBeInTheDocument();
  linux(5);
  act(() => ready?.seek(50));
  await settle();
  expect(screen.queryByRole("alert")).toBeNull();
});

it("reads a large part when a line is played, and the next one when it goes on by itself", async () => {
  const fetched = linux(MOST_UNASKED + 1);
  showParts();
  await settle();
  expect(fetched).toHaveBeenCalledTimes(1);
  act(() => ready?.seek(12, true));
  await waitFor(() => expect(audio().getAttribute("src")).toBe("blob:keeper/1"));
  expect(fetched).toHaveBeenCalledTimes(2);
  act(() => void audio().dispatchEvent(new Event("ended")));
  await waitFor(() => expect(fetched).toHaveBeenCalledTimes(4));
  expect(audio().getAttribute("aria-label")).toBe("b.mp3");
});

it("does not start by itself once Pause was pressed while it was read", async () => {
  linux(MOST_UNASKED + 1);
  showParts();
  await settle();
  act(() => ready?.seek(12, true));
  act(() => ready?.pause());
  await waitFor(() => expect(audio().getAttribute("src")).toBe("blob:keeper/1"));
  vi.mocked(HTMLMediaElement.prototype.play).mockClear();
  act(() => void audio().dispatchEvent(new Event("loadedmetadata")));
  expect(audio().currentTime).toBe(12);
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
});

it("pauses a part it went on to before that one has begun", async () => {
  linux(5);
  showParts();
  await waitFor(() => expect(audio().getAttribute("src")).toBe("blob:keeper/1"));
  act(() => void audio().dispatchEvent(new Event("loadedmetadata")));
  fireEvent.click(screen.getByRole("button", { name: PLAY_LABEL }));
  act(() => ready?.seek(50));
  expect(audio().getAttribute("aria-label")).toBe("b.mp3");
  fireEvent.click(screen.getByRole("button", { name: PAUSE_LABEL }));
  expect(screen.getByRole("button", { name: PLAY_LABEL })).toBeInTheDocument();
  vi.mocked(HTMLMediaElement.prototype.play).mockClear();
  act(() => void audio().dispatchEvent(new Event("loadedmetadata")));
  expect(audio().currentTime).toBe(10);
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
});

it("says that a play was refused where nothing else is known", async () => {
  show(IN_DRIVE);
  vi.mocked(HTMLMediaElement.prototype.play).mockRejectedValueOnce(new Error("not now"));
  fireEvent.click(screen.getByRole("button", { name: PLAY_LABEL }));
  expect(await screen.findByRole("alert")).toHaveTextContent(PLAY_REFUSED_LABEL);
});
