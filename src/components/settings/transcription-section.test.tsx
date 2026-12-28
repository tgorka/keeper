import { open as openFile } from "@tauri-apps/plugin-dialog";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ARRIVALS_LEGEND, TranscriptionSection } from "@/components/settings/transcription-section";
import * as ipc from "@/lib/ipc/client";
import { transcriptionStore } from "@/lib/stores/transcription";
import { TRANSCRIPT_FIXTURE } from "../../../dev/transcription-fixture";

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("@/lib/ipc/client", () => ({
  transcriptionStatus: vi.fn(),
  transcriptionStart: vi.fn(),
  transcriptRead: vi.fn(),
  transcriptMedia: vi.fn(),
  listenTranscriptWritten: vi.fn(() => Promise.resolve(() => {})),
  voicesPeople: vi.fn(),
  dictionaryTerms: vi.fn(),
  dictionaryTermSave: vi.fn(),
  voicesPersonRename: vi.fn(),
  transcriptionModelsAvailable: vi.fn(),
  transcriptionSettingsSet: vi.fn(),
  transcriptionArrivals: vi.fn(),
  transcriptionArrivalsSet: vi.fn(),
  frontendErrorReport: vi.fn(() => Promise.resolve()),
}));

const drive = (here: boolean, elsewhere: string | null = null): ipc.ArrivalsVm => ({
  drives: [{ profileId: "files-a", name: "alpha", here, elsewhere, waits: null }],
  refusal: null,
});

beforeEach(() => {
  vi.resetAllMocks();
  transcriptionStore.setState({ status: null, error: null, jobs: {}, people: {}, dictionary: {} });
  vi.mocked(ipc.transcriptionStatus).mockResolvedValue({
    available: true,
    reason: null,
    models: { state: "ready", sentence: "Ready", missing: [] },
    afterRecording: false,
    language: "auto",
    asrModel: "",
    diarizationModel: "",
    voicesDrives: [
      {
        profileId: "drive",
        name: "Drive",
        voicesRoot: "/Volumes/merope/tgdrive/voices",
        subfolder: "voices",
        localPath: "/Volumes/merope/tgdrive",
      },
    ],
  });
  vi.mocked(ipc.voicesPeople).mockResolvedValue(structuredClone(TRANSCRIPT_FIXTURE.people));
  vi.mocked(ipc.dictionaryTerms).mockResolvedValue([]);
  vi.mocked(ipc.transcriptionArrivals).mockResolvedValue({ drives: [], refusal: null });
  vi.mocked(ipc.transcriptRead).mockResolvedValue(structuredClone(TRANSCRIPT_FIXTURE));
  vi.mocked(ipc.transcriptMedia).mockResolvedValue({
    parts: [],
    hasCamera: false,
    hasScreen: false,
  });
  vi.mocked(ipc.transcriptionModelsAvailable).mockResolvedValue({
    asr: [
      { id: "parakeet-tdt-0.6b-v3", complete: true },
      { id: "parakeet-tdt-0.6b-v4", complete: true },
      { id: "parakeet-half", complete: false },
    ],
    diarization: [{ id: "speaker-diarization", complete: true }],
    defaults: { asr: "parakeet-tdt-0.6b-v3", diarization: "speaker-diarization" },
  });
});

// E13-REQ-04: which Mac transcribes what arrives in a drive.
describe("the drives whose arriving recordings are transcribed", () => {
  it("has a switch for each drive, off until a person turns it on", async () => {
    vi.mocked(ipc.transcriptionArrivals).mockResolvedValue(drive(false));
    vi.mocked(ipc.transcriptionArrivalsSet).mockResolvedValue(drive(true));
    render(<TranscriptionSection open />);
    const alpha = await screen.findByRole("switch", { name: "alpha" });
    expect(alpha).not.toBeChecked();
    fireEvent.click(alpha);
    await waitFor(() => expect(alpha).toBeChecked());
    expect(ipc.transcriptionArrivalsSet).toHaveBeenCalledExactlyOnceWith("files-a", true);
  });

  it("names the other Mac that does it, whose place this one can take", async () => {
    vi.mocked(ipc.transcriptionArrivals).mockResolvedValue(drive(false, "studio-mac"));
    vi.mocked(ipc.transcriptionArrivalsSet).mockResolvedValue(drive(true));
    render(<TranscriptionSection open />);
    expect(await screen.findByText(/^studio-mac does it now\./)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch", { name: "alpha" }));
    await waitFor(() => expect(screen.queryByText(/studio-mac/)).not.toBeInTheDocument());
  });

  it("stays on while it waits for a sign-in, and says so with how much waits", async () => {
    const waits = "It waits until you sign in to your account. 3 recordings wait.";
    const [alpha] = drive(true).drives;
    vi.mocked(ipc.transcriptionArrivals).mockResolvedValue({
      drives: [{ ...alpha, waits }],
      refusal: null,
    });
    render(<TranscriptionSection open />);
    expect(await screen.findByText(waits)).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "alpha" })).toBeChecked();
  });

  it("follows a drive that waits until it runs or is another Mac's", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const [alpha] = drive(true).drives;
      const asked = { ...alpha, waits: "It starts once your account has answered." };
      vi.mocked(ipc.transcriptionArrivals)
        .mockResolvedValueOnce({ drives: [asked], refusal: null })
        .mockResolvedValue(drive(false, "studio-mac"));
      render(<TranscriptionSection open />);
      expect(await screen.findByText(asked.waits)).toBeInTheDocument();
      await vi.advanceTimersByTimeAsync(5_000);
      expect(await screen.findByText(/^studio-mac does it now\./)).toBeInTheDocument();
      expect(screen.getByRole("switch", { name: "alpha" })).not.toBeChecked();
      const read = vi.mocked(ipc.transcriptionArrivals).mock.calls.length;
      await vi.advanceTimersByTimeAsync(20_000);
      expect(ipc.transcriptionArrivals).toHaveBeenCalledTimes(read);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stays as it was where the change is refused, and says why", async () => {
    vi.mocked(ipc.transcriptionArrivals).mockResolvedValue(drive(false));
    vi.mocked(ipc.transcriptionArrivalsSet).mockRejectedValue({
      code: "internal",
      message: "Not now.",
      accountId: null,
      retriable: false,
    });
    render(<TranscriptionSection open />);
    fireEvent.click(await screen.findByRole("switch", { name: "alpha" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Not now.");
    expect(screen.getByRole("switch", { name: "alpha" })).not.toBeChecked();
  });

  it("is absent without a drive of the person's own, and says what is not known yet", async () => {
    const { unmount } = render(<TranscriptionSection open />);
    await screen.findByText("Ready");
    expect(screen.queryByText(ARRIVALS_LEGEND)).not.toBeInTheDocument();
    unmount();
    vi.mocked(ipc.transcriptionArrivals).mockResolvedValue({
      drives: [],
      refusal: "Your account does not know this Mac yet.",
    });
    render(<TranscriptionSection open />);
    expect(await screen.findByText(ARRIVALS_LEGEND)).toBeInTheDocument();
    expect(screen.getByText("Your account does not know this Mac yet.")).toBeInTheDocument();
  });
});

describe("Transcription settings", () => {
  it("cancels a dictionary term without saving it", async () => {
    render(<TranscriptionSection open />);
    fireEvent.click(await screen.findByRole("button", { name: "Add term" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Dictionary term" }), {
      target: { value: "Kowalski" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("textbox", { name: "Dictionary term" })).toBeNull();
    expect(ipc.dictionaryTermSave).not.toHaveBeenCalled();
  });

  it("cancels a person's new name without saving it", async () => {
    render(<TranscriptionSection open />);
    fireEvent.click((await screen.findAllByRole("button", { name: "Rename person" }))[0]);
    fireEvent.change(screen.getByRole("textbox", { name: "Person name" }), {
      target: { value: "Not this" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("textbox", { name: "Person name" })).toBeNull();
    expect(ipc.voicesPersonRename).not.toHaveBeenCalled();
  });

  it("opens a finished transcript only when asked, and re-reads People when it closes", async () => {
    let progress: ((p: ipc.TranscriptionProgressVm) => void) | undefined;
    vi.mocked(openFile).mockResolvedValue("/Users/alice/call.m4a");
    vi.mocked(ipc.transcriptionStart).mockImplementation((_path, onProgress) => {
      progress = onProgress;
      return Promise.resolve("job");
    });
    render(<TranscriptionSection open />);
    await screen.findAllByRole("button", { name: "Rename person" });
    fireEvent.click(screen.getByRole("button", { name: "Transcribe a file…" }));
    await waitFor(() => expect(progress).toBeDefined());
    await act(async () =>
      progress?.({
        jobId: "job",
        phase: "done",
        part: 1,
        parts: 1,
        message: null,
        transcriptPath: "/Users/alice/call.m4a.transcript.json",
        fraction: 1,
        elapsedMs: 1_000,
        replaceable: false,
      }),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Open transcript" }));
    await screen.findByRole("dialog");
    vi.mocked(ipc.voicesPeople).mockResolvedValue([
      ...TRANSCRIPT_FIXTURE.people,
      { ...TRANSCRIPT_FIXTURE.people[1], id: "p-jo", name: "Jo" },
    ]);
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    await waitFor(() =>
      expect(screen.getAllByRole("button", { name: "Rename person" })).toHaveLength(3),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

describe("Transcription models", () => {
  it("shows the published model set version the ready models came from", async () => {
    const status = await ipc.transcriptionStatus();
    vi.mocked(ipc.transcriptionStatus).mockResolvedValue({
      ...status,
      models: { state: "ready", sentence: "Ready", missing: [], version: "ab12cd34ef56".repeat(4) },
    });
    render(<TranscriptionSection open />);
    expect(await screen.findByText("Model set version ab12cd34ef56")).toBeTruthy();
  });

  it("offers the repository's choice first, disables incomplete ones and writes the key", async () => {
    const status = await ipc.transcriptionStatus();
    vi.mocked(ipc.transcriptionSettingsSet).mockResolvedValue({
      ...status,
      asrModel: "parakeet-tdt-0.6b-v4",
    });
    render(<TranscriptionSection open />);
    const speech = (await screen.findByLabelText("Speech model")) as HTMLSelectElement;
    const options = [...speech.options].map((option) => [option.text, option.disabled]);
    expect(options).toEqual([
      ["From the config repository (parakeet-tdt-0.6b-v3)", false],
      ["parakeet-tdt-0.6b-v3", false],
      ["parakeet-tdt-0.6b-v4", false],
      ["parakeet-half (incomplete)", true],
    ]);
    expect(speech.value).toBe("");

    fireEvent.change(speech, { target: { value: "parakeet-tdt-0.6b-v4" } });
    await waitFor(() =>
      expect(ipc.transcriptionSettingsSet).toHaveBeenCalledWith(
        null,
        null,
        "parakeet-tdt-0.6b-v4",
        null,
      ),
    );
    await waitFor(() => expect(speech.value).toBe("parakeet-tdt-0.6b-v4"));

    const speaker = screen.getByLabelText("Speaker model") as HTMLSelectElement;
    fireEvent.change(speaker, { target: { value: "" } });
    await waitFor(() =>
      expect(ipc.transcriptionSettingsSet).toHaveBeenLastCalledWith(null, null, null, ""),
    );
  });

  it("keeps a pick that is no longer on this Mac visible", async () => {
    const status = await ipc.transcriptionStatus();
    vi.mocked(ipc.transcriptionStatus).mockResolvedValue({
      ...status,
      diarizationModel: "diarizer-gone",
    });
    render(<TranscriptionSection open />);
    const speaker = (await screen.findByLabelText("Speaker model")) as HTMLSelectElement;
    await waitFor(() => expect(speaker.value).toBe("diarizer-gone"));
    expect(speaker.selectedOptions[0]?.text).toBe("diarizer-gone (not on this Mac)");
    expect(speaker.selectedOptions[0]?.disabled).toBe(true);
  });
});
