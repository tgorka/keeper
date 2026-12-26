import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RecordingHitVm, TranscriptionProgressVm } from "@/lib/ipc/client";
import { transcriptionStore } from "@/lib/stores/transcription";

// The row never touches Tauri: it calls back into the pane, which owns the IPC.
// The client is still mocked because the module graph reaches it.
vi.mock("@/lib/ipc/client", () => ({
  searchRecordings: vi.fn(),
  recordingOpenPath: vi.fn(),
  revealPath: vi.fn(),
  transcriptionCancel: vi.fn(() => Promise.resolve()),
  transcriptionStart: vi.fn(),
  frontendErrorReport: vi.fn(() => Promise.resolve()),
}));

import {
  DURABILITY_LOCAL_LABEL,
  DURABILITY_PUSHED_LABEL,
} from "@/components/recording/active-recording-banner";
import {
  RECORDINGS_COPIED_LABEL,
  RECORDINGS_COPY_ID_LABEL,
  RECORDINGS_MEETING_LABEL,
  RECORDINGS_NOT_TRANSCRIBED,
  RECORDINGS_ON_SERVER_LABEL,
  RECORDINGS_PLAY_LABEL,
  RECORDINGS_REVEAL_LABEL,
  RECORDINGS_ROW_DURABILITY_TESTID,
  RECORDINGS_SHOW_TRANSCRIPT_LABEL,
  RECORDINGS_TRANSCRIBE_LABEL,
  RECORDINGS_TRY_AGAIN_LABEL,
  type RecordingMeeting,
  RecordingRow,
} from "@/components/recordings/recording-row";
import {
  TRANSCRIBE_AGAIN_BODY,
  TRANSCRIBE_AGAIN_LABEL,
} from "@/components/transcription/transcribe-again";
import { TRANSCRIPTION_PROGRESS_LABEL } from "@/components/transcription/transcription-progress";

const ROOT = "/Users/alice/Movies/keeper";

/** A session that started at a fixed instant, so the date line is stable. */
const STARTED_TS = 1_700_000_000_000;

function hit(p: Partial<RecordingHitVm> & Pick<RecordingHitVm, "sessionId">): RecordingHitVm {
  const relativePath = p.relativePath ?? "2026/keeper-rec 2026-07-19 14.23.45";
  return {
    sessionId: p.sessionId,
    relativePath,
    absolutePath: p.absolutePath ?? `${ROOT}/${relativePath}`,
    title: p.title === undefined ? null : p.title,
    startedTs: p.startedTs === undefined ? STARTED_TS : p.startedTs,
    endedTs: p.endedTs === undefined ? STARTED_TS + 60_000 : p.endedTs,
    durationMs: p.durationMs === undefined ? 60_000 : p.durationMs,
    totalBytes: p.totalBytes ?? 412_000_000,
    durability: p.durability ?? "local",
    tags: p.tags ?? [],
    playablePath:
      p.playablePath === undefined ? `${ROOT}/${relativePath}/screen-0001.mp4` : p.playablePath,
    transcript: p.transcript === undefined ? null : p.transcript,
    transcribable: p.transcribable ?? true,
    outside: p.outside,
    transcriptionFailed: p.transcriptionFailed,
  };
}

function job(p: Partial<TranscriptionProgressVm>): TranscriptionProgressVm {
  return {
    jobId: "job",
    phase: "transcribing",
    part: 1,
    parts: 2,
    message: null,
    transcriptPath: null,
    fraction: null,
    elapsedMs: 0,
    replaceable: false,
    ...p,
  };
}

function renderRow(
  vm: RecordingHitVm,
  overrides: {
    canReveal?: boolean;
    onReveal?: () => void;
    onPlay?: () => void;
    canTranscribe?: boolean;
    job?: TranscriptionProgressVm;
    onTranscribe?: () => void;
    onShowTranscript?: (path: string) => void;
    onRemove?: (hit: RecordingHitVm) => void;
    meeting?: RecordingMeeting;
  } = {},
) {
  // The job strip under the row reads the store, as it does in the pane.
  transcriptionStore.setState({
    jobs: overrides.job === undefined ? {} : { [vm.absolutePath]: overrides.job },
  });
  // A row is an `<li>`; give it the list it belongs to so the DOM is legal.
  return render(
    <ul>
      <RecordingRow
        hit={vm}
        meeting={overrides.meeting}
        canReveal={overrides.canReveal ?? true}
        onReveal={overrides.onReveal ?? vi.fn()}
        onPlay={overrides.onPlay ?? vi.fn()}
        canTranscribe={overrides.canTranscribe ?? true}
        job={overrides.job}
        onTranscribe={overrides.onTranscribe ?? vi.fn()}
        onShowTranscript={overrides.onShowTranscript ?? vi.fn()}
        onRemove={overrides.onRemove ?? vi.fn()}
      />
    </ul>,
  );
}

beforeEach(() => {
  // jsdom lacks a clipboard by default.
  Object.assign(navigator, {
    clipboard: { writeText: vi.fn(() => Promise.resolve()) },
  });
});

describe("RecordingRow", () => {
  it("names an untitled session by its date and folder rather than leaving a blank line", () => {
    renderRow(hit({ sessionId: "s1", title: null, relativePath: "2026/standup-2026-07-19" }));

    const dateLabel = new Date(STARTED_TS).toLocaleString();
    expect(screen.getByText(`${dateLabel} · standup-2026-07-19`)).toBeInTheDocument();
    // And the date is not then repeated on the meta line beneath it.
    expect(screen.getByText(`1:00 · 412 MB`)).toBeInTheDocument();
  });

  it("names the meeting it is of, and the name leads back to it (D-69)", () => {
    const meeting = { title: "Planning", open: vi.fn() };
    const { unmount } = renderRow(hit({ sessionId: "s1", title: "Standup" }), { meeting });
    const name = screen.getByRole("button", { name: `${RECORDINGS_MEETING_LABEL}: Planning` });
    expect(name).toHaveTextContent("Planning");
    fireEvent.click(name);
    expect(meeting.open).toHaveBeenCalledOnce();
    unmount();
    renderRow(hit({ sessionId: "s1", title: "Standup" }));
    expect(screen.queryByRole("button", { name: new RegExp(RECORDINGS_MEETING_LABEL) })).toBeNull();
  });

  it("keeps a titled session's date on the meta line beside its duration and size", () => {
    renderRow(hit({ sessionId: "s1", title: "Standup", totalBytes: 1_290_000_000 }));

    expect(screen.getByText("Standup")).toBeInTheDocument();
    expect(
      screen.getByText(`${new Date(STARTED_TS).toLocaleString()} · 1:00 · 1.2 GB`),
    ).toBeInTheDocument();
  });

  it("says the date is unknown rather than inventing one for a stampless manifest", () => {
    renderRow(hit({ sessionId: "s1", title: null, startedTs: null, durationMs: null }));

    expect(screen.getByText("Date unknown · keeper-rec 2026-07-19 14.23.45")).toBeInTheDocument();
    // No duration to print either — the meta line is the size alone.
    expect(screen.getByText("412 MB")).toBeInTheDocument();
  });

  describe("of a recording another program made (E13-REQ-02, E13-REQ-03)", () => {
    const outside = {
      source: "omi-cloud",
      device: "Omi",
      timeUncertain: false,
      revision: 1,
      here: true,
    };
    const moment = new Date(STARTED_TS).toLocaleString();

    it("says what it was heard with and where it comes from, as its document has them", () => {
      renderRow(hit({ sessionId: "s1", title: "Harbor walk", outside }));
      expect(
        screen.getByText(`${moment} · 1:00 · 412 MB · Omi · from omi-cloud`),
      ).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Play/ })).toBeInTheDocument();
    });

    it("marks a time its source does not vouch for", () => {
      renderRow(
        hit({
          sessionId: "s1",
          title: "Harbor walk",
          outside: { ...outside, device: null, timeUncertain: true },
        }),
      );
      expect(
        screen.getByText(`${moment} · time uncertain · 1:00 · 412 MB · from omi-cloud`),
      ).toBeInTheDocument();
    });

    it("says that its audio is on the server, and has nothing to play", () => {
      renderRow(
        hit({
          sessionId: "s1",
          title: "Harbor walk",
          totalBytes: 0,
          playablePath: null,
          outside: { ...outside, here: false },
        }),
      );
      expect(
        screen.getByText(`${moment} · 1:00 · ${RECORDINGS_ON_SERVER_LABEL} · Omi · from omi-cloud`),
      ).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Play/ })).toBeNull();
      // Nor does it say "on this device" of bytes that are not.
      expect(screen.queryByTestId(RECORDINGS_ROW_DURABILITY_TESTID)).toBeNull();
    });
  });

  it("renders each indexed tag as its own chip, re-shaping nothing", () => {
    // Story 42.5: what the index holds is already the canonical tag, so a row
    // that lower-cased or re-split anything here could only disagree with the
    // sidebar tree. The manifest keeps the user's text; the chip shows the tag.
    renderRow(hit({ sessionId: "s1", title: "Standup", tags: ["work/standup", "q3"] }));

    expect(screen.getByText("work/standup")).toBeInTheDocument();
    expect(screen.getByText("q3")).toBeInTheDocument();
  });

  it("carries epic 41's own durability word beside the glyph, never a second vocabulary", () => {
    const { unmount } = renderRow(hit({ sessionId: "s1", title: "Standup", durability: "local" }));
    expect(screen.getByTestId(RECORDINGS_ROW_DURABILITY_TESTID)).toHaveTextContent(
      DURABILITY_LOCAL_LABEL,
    );
    unmount();

    // `verified` reads the same as `pushed`: the recording is on the drive either way.
    renderRow(hit({ sessionId: "s2", title: "Retro", durability: "verified" }));
    expect(screen.getByTestId(RECORDINGS_ROW_DURABILITY_TESTID)).toHaveTextContent(
      DURABILITY_PUSHED_LABEL,
    );
  });

  it("prints no durability word at all for a state it does not know", () => {
    renderRow(hit({ sessionId: "s1", title: "Standup", durability: "teleported" }));

    expect(screen.queryByText("teleported")).not.toBeInTheDocument();
    expect(screen.queryByTestId(RECORDINGS_ROW_DURABILITY_TESTID)).not.toBeInTheDocument();
  });

  it("drops Reveal where there is no file manager and shows the path as inert text", () => {
    renderRow(hit({ sessionId: "s1", title: "Standup", relativePath: "2026/standup" }), {
      canReveal: false,
    });

    expect(
      screen.queryByRole("button", { name: new RegExp(RECORDINGS_REVEAL_LABEL) }),
    ).not.toBeInTheDocument();
    // The path is still worth knowing — as text, not as a control that refuses.
    const path = screen.getByText("2026/standup");
    expect(path).toBeInTheDocument();
    expect(path.tagName).toBe("SPAN");
  });

  it("drops Play for a session with no media file rather than opening a folder", () => {
    renderRow(hit({ sessionId: "s1", title: "Standup", playablePath: null }));

    expect(
      screen.queryByRole("button", { name: new RegExp(RECORDINGS_PLAY_LABEL) }),
    ).not.toBeInTheDocument();
    // The other two actions are unaffected.
    expect(
      screen.getByRole("button", { name: `${RECORDINGS_REVEAL_LABEL}: Standup` }),
    ).toBeInTheDocument();
  });

  it("hands the whole hit back to the pane for Play and Reveal", () => {
    const onPlay = vi.fn();
    const onReveal = vi.fn();
    const vm = hit({ sessionId: "s1", title: "Standup" });
    renderRow(vm, { onPlay, onReveal });

    fireEvent.click(screen.getByRole("button", { name: `${RECORDINGS_PLAY_LABEL}: Standup` }));
    expect(onPlay).toHaveBeenCalledWith(vm);

    fireEvent.click(screen.getByRole("button", { name: `${RECORDINGS_REVEAL_LABEL}: Standup` }));
    expect(onReveal).toHaveBeenCalledWith(vm);
  });

  it("puts the immutable session id on the clipboard and confirms it transiently", async () => {
    renderRow(hit({ sessionId: "01JABCDEF", title: "Standup" }));

    fireEvent.click(screen.getByRole("button", { name: `${RECORDINGS_COPY_ID_LABEL}: Standup` }));

    expect(navigator.clipboard.writeText).toHaveBeenCalledWith("01JABCDEF");
    expect(await screen.findByText(RECORDINGS_COPIED_LABEL)).toBeInTheDocument();
  });

  it("claims no copy when the browser refuses the clipboard", async () => {
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn(() => Promise.reject(new Error("denied"))) },
    });
    renderRow(hit({ sessionId: "01JABCDEF", title: "Standup" }));

    fireEvent.click(screen.getByRole("button", { name: `${RECORDINGS_COPY_ID_LABEL}: Standup` }));

    await waitFor(() => expect(navigator.clipboard.writeText).toHaveBeenCalled());
    // No confirmation — the id did not make it.
    expect(screen.queryByText(RECORDINGS_COPIED_LABEL)).not.toBeInTheDocument();
  });

  describe("transcription", () => {
    const transcribe = { name: `${RECORDINGS_TRANSCRIBE_LABEL}: Standup` };
    const show = { name: `${RECORDINGS_SHOW_TRANSCRIPT_LABEL}: Standup` };
    const again = { name: `${TRANSCRIBE_AGAIN_LABEL}…: Standup` };

    it("offers Transcribe only where the Mac can transcribe and the session has media", () => {
      const onTranscribe = vi.fn();
      const vm = hit({ sessionId: "s1", title: "Standup" });
      const { unmount } = renderRow(vm, { onTranscribe });
      fireEvent.click(screen.getByRole("button", transcribe));
      expect(onTranscribe).toHaveBeenCalledWith(vm, false);
      unmount();

      renderRow(vm, { canTranscribe: false }).unmount();
      expect(screen.queryByRole("button", transcribe)).not.toBeInTheDocument();

      // Still recording, or no media: Rust says `transcribable: false`.
      renderRow(hit({ sessionId: "s2", title: "Standup", transcribable: false }));
      expect(screen.queryByRole("button", transcribe)).not.toBeInTheDocument();
    });

    it("offers Show transcript only where one exists, and even without the capability", () => {
      const { unmount } = renderRow(hit({ sessionId: "s1", title: "Standup" }));
      expect(screen.queryByRole("button", show)).not.toBeInTheDocument();
      unmount();

      const onShowTranscript = vi.fn();
      const path = `${ROOT}/standup/transcript.json`;
      renderRow(hit({ sessionId: "s1", title: "Standup", transcript: path }), {
        canTranscribe: false,
        onShowTranscript,
      });
      fireEvent.click(screen.getByRole("button", show));
      expect(onShowTranscript).toHaveBeenCalledWith(path);
    });

    it("shows a running job's determinate bar in place of Transcribe", () => {
      renderRow(hit({ sessionId: "s1", title: "Standup" }), {
        job: job({ phase: "diarizing", fraction: 0.426, elapsedMs: 83_000 }),
      });
      const bar = screen.getByRole("progressbar", { name: TRANSCRIPTION_PROGRESS_LABEL });
      expect(bar).toHaveAttribute("aria-valuenow", "43");
      expect(screen.getByText("diarizing · Part 1 of 2")).toBeInTheDocument();
      expect(screen.getByText("1:23")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Cancel transcription" })).toBeInTheDocument();
      expect(screen.queryByRole("button", transcribe)).not.toBeInTheDocument();
    });

    it("offers the transcript a job just wrote before the archive is read again", () => {
      const onShowTranscript = vi.fn();
      const path = `${ROOT}/standup/transcript.json`;
      renderRow(hit({ sessionId: "s1", title: "Standup" }), {
        job: job({ phase: "done", fraction: 1, transcriptPath: path }),
        onShowTranscript,
      });
      expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", show));
      expect(onShowTranscript).toHaveBeenCalledWith(path);
      // Done is not a lock: the session can be transcribed again — which now
      // replaces the transcript it just wrote.
      expect(screen.getByRole("button", again)).toBeInTheDocument();
      expect(screen.queryByRole("button", transcribe)).not.toBeInTheDocument();
    });

    it("asks before Transcribe again replaces a transcript, and does nothing on Cancel", async () => {
      const onTranscribe = vi.fn();
      const vm = hit({
        sessionId: "s1",
        title: "Standup",
        transcript: `${ROOT}/standup/transcript.json`,
      });
      renderRow(vm, { onTranscribe });
      fireEvent.click(screen.getByRole("button", again));
      const dialog = await screen.findByRole("alertdialog");
      expect(dialog).toHaveTextContent(TRANSCRIBE_AGAIN_BODY);
      fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
      await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
      expect(onTranscribe).not.toHaveBeenCalled();

      fireEvent.click(screen.getByRole("button", again));
      fireEvent.click(
        within(await screen.findByRole("alertdialog")).getByRole("button", {
          name: TRANSCRIBE_AGAIN_LABEL,
        }),
      );
      expect(onTranscribe).toHaveBeenCalledWith(vm, true);
    });

    // E13-REQ-04: an engine that failed twice.
    describe("a recording keeper gave up on by itself", () => {
      const why = "audio.mp3 could not be decoded.";
      const failed = hit({ sessionId: "s1", title: "Standup", transcriptionFailed: why });
      const again = `${RECORDINGS_TRY_AGAIN_LABEL}: Standup`;

      it("says so and why, with one way to try again", () => {
        const onTranscribe = vi.fn();
        renderRow(failed, { onTranscribe });
        expect(screen.getByRole("status")).toHaveTextContent(
          `${RECORDINGS_NOT_TRANSCRIBED} ${why}`,
        );
        expect(
          screen.queryByRole("button", { name: `${RECORDINGS_TRANSCRIBE_LABEL}: Standup` }),
        ).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: again }));
        expect(onTranscribe).toHaveBeenCalledExactlyOnceWith(failed, false);
      });

      it("gives way to the job a person started, and to a transcript", () => {
        const { unmount } = renderRow(failed, { job: job({}) });
        expect(screen.queryByRole("button", { name: again })).not.toBeInTheDocument();
        unmount();
        renderRow({ ...failed, transcript: "/t/transcript.json" });
        expect(screen.queryByText(why, { exact: false })).not.toBeInTheDocument();
      });

      it("offers nothing where this device cannot transcribe", () => {
        renderRow(failed, { canTranscribe: false });
        expect(screen.queryByText(why, { exact: false })).not.toBeInTheDocument();
        expect(screen.queryByRole("button", { name: again })).not.toBeInTheDocument();
      });
    });

    it("keeps a failure's sentence and Try again under the row, and no second Transcribe", () => {
      renderRow(hit({ sessionId: "s1", title: "Standup" }), {
        job: job({ phase: "failed", message: "The transcription models are missing." }),
      });
      expect(screen.getByText(/The transcription models are missing\./)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
      expect(screen.queryByRole("button", transcribe)).not.toBeInTheDocument();
    });
  });
});
