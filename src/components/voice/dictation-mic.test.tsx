import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { countNow, editCounts } from "@/lib/close-edits";
import { platformStore } from "@/lib/stores/platform";
import { DictationMic } from "./dictation-mic";
import {
  DICTATION_LIMIT_SENTENCE,
  DICTATION_NOTHING_HEARD_SENTENCE,
  type DictationCaptureOptions,
  type DictationCaptureSession,
  MIC_UNAVAILABLE_SENTENCE,
} from "./dictation-sound";

// Node 25+ defines a global `localStorage` without `--localstorage-file` that shadows jsdom's.
const jsdomWindow = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (
  typeof window !== "undefined" &&
  typeof window.localStorage?.getItem !== "function" &&
  jsdomWindow?.localStorage
) {
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: jsdomWindow.localStorage,
  });
}

const mockCall = vi.hoisted(() => vi.fn());

vi.mock("@/lib/core", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/core")>();
  return {
    ...actual,
    coreClient: () => ({
      call: mockCall,
      watch: vi.fn(),
      describe: vi.fn(),
    }),
  };
});

function setDesktop(chord: "linux" | "apple" | null) {
  platformStore.getState().applySnapshot({
    urlForm: "scheme",
    tablet: false,
    disclosure: null,
    desktop:
      chord === null
        ? undefined
        : {
            chord,
            revealLabel: chord === "linux" ? "Show in file manager" : "Reveal in Finder",
            closeAndQuit: "",
            updates: null,
            shortcutNotRegistered: null,
            launchAtLogin: null,
            encryptionExplanation: "",
            storageHonesty: "",
            storesUnencrypted: "",
            passphraseRefusal: null,
            storePassphraseNote: "",
            launchAtLoginNote: "",
            recoveryKeySave: "",
            recoveryKeySaved: "",
            recoveryKeyNotSaved: "",
            recoveryKeyRefusal: null,
          },
  });
}

function generatedTonePcm16(samples = 320): Uint8Array {
  const tone = new Int16Array(samples);
  for (let i = 0; i < samples; i += 1) tone[i] = Math.sin(i * 0.17) * 13_000;
  return new Uint8Array(tone.buffer);
}

describe("DictationMic (story 2.7, CV/AD-14, C2-REQ-19..C2-REQ-21)", () => {
  beforeEach(() => {
    mockCall.mockReset();
    window.localStorage.clear();
    setDesktop("linux");
  });

  afterEach(() => {
    cleanup();
    setDesktop("apple");
    vi.restoreAllMocks();
  });

  it("renders nothing on macOS and on phones so keeper's own voice stays unchanged", () => {
    setDesktop("apple");
    const { container, rerender } = render(<DictationMic onDictated={vi.fn()} />);
    expect(container.firstChild).toBeNull();

    setDesktop(null);
    rerender(<DictationMic onDictated={vi.fn()} />);
    expect(container.firstChild).toBeNull();
  });

  it("renders nothing where nothing hears a microphone, as in a browser", () => {
    const { container } = render(<DictationMic onDictated={vi.fn()} />);
    expect(container.firstChild).toBeNull();
  });

  it("records, shows clear live status, releases mic before transcribing, and returns text without auto-sending", async () => {
    const pcm = generatedTonePcm16(320);
    let captureOpts: DictationCaptureOptions | undefined;
    let micReleased = false;
    let resolveTranscribe!: (value: { text: string }) => void;

    mockCall.mockImplementation((op: string, input: unknown) => {
      expect(op).toBe("companion.transcribe");
      expect(micReleased).toBe(true);
      expect(input).toEqual({
        audioPcm16B64: Buffer.from(pcm).toString("base64"),
        language: "pl",
      });
      return new Promise<{ text: string }>((resolve) => {
        resolveTranscribe = resolve;
      });
    });

    const capture = vi.fn(
      async (opts?: DictationCaptureOptions): Promise<DictationCaptureSession> => {
        captureOpts = opts;
        return {
          async stop() {
            micReleased = true;
            return pcm;
          },
          cancel() {
            micReleased = true;
          },
        };
      },
    );

    // What is said is not safe on this disk while keeper listens or makes text of it.
    const drafts = () => countNow().drafts;
    const counted: number[] = [];
    const onDictated = vi.fn();
    render(<DictationMic onDictated={onDictated} capture={capture} />);
    counted.push(drafts());

    // Choose Polish
    fireEvent.change(screen.getByTestId("dictation-language"), { target: { value: "pl" } });
    fireEvent.click(screen.getByTestId("dictation-mic"));

    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    expect(screen.getByTestId("dictation-status")).toHaveTextContent("Recording 0:00");
    expect(screen.getByTestId("dictation-mic")).toHaveAttribute("aria-pressed", "true");
    counted.push(drafts());

    act(() => {
      captureOpts?.onElapsedSeconds?.(4);
    });
    expect(screen.getByTestId("dictation-status")).toHaveTextContent("Recording 0:04");

    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveTextContent("Transcribing…");
    });
    expect(micReleased).toBe(true);
    expect(mockCall).toHaveBeenCalledTimes(1);
    counted.push(drafts());
    expect(editCounts().kinds).toEqual(["dictation"]);

    await act(async () => {
      resolveTranscribe({ text: "Sprawdź budowanie." });
    });

    await waitFor(() => {
      expect(onDictated).toHaveBeenCalledWith("Sprawdź budowanie.");
    });
    expect(screen.getByTestId("dictation-mic")).toHaveAttribute("data-state", "idle");
    counted.push(drafts());
    expect(counted).toEqual([0, 1, 1, 0]);
  });

  it("releases microphone on cancel, ignores late transcription, and blocks a second overlapping start", async () => {
    const cancelSpy = vi.fn();
    let resolveStart!: (session: DictationCaptureSession) => void;
    const capture = vi.fn(
      () =>
        new Promise<DictationCaptureSession>((resolve) => {
          resolveStart = resolve;
        }),
    );

    const onDictated = vi.fn();
    render(<DictationMic onDictated={onDictated} capture={capture} />);

    // Start twice while opening: only one capture call is made.
    fireEvent.click(screen.getByTestId("dictation-mic"));
    expect(capture).toHaveBeenCalledTimes(1);

    // Cancel while the microphone is still opening -> late session is immediately cancelled.
    fireEvent.click(await screen.findByTestId("dictation-cancel"));
    await act(async () => {
      resolveStart({
        stop: vi.fn(async () => generatedTonePcm16()),
        cancel: cancelSpy,
      });
    });
    expect(cancelSpy).toHaveBeenCalledTimes(1);
    expect(onDictated).not.toHaveBeenCalled();

    // Now cancel during transcribing -> late result never lands in the draft.
    let resolveTranscribe!: (value: { text: string }) => void;
    mockCall.mockImplementation(
      () =>
        new Promise<{ text: string }>((resolve) => {
          resolveTranscribe = resolve;
        }),
    );

    const stopSpy = vi.fn(async () => generatedTonePcm16());
    const capture2 = vi.fn(async () => ({ stop: stopSpy, cancel: cancelSpy }));
    const { rerender } = render(<DictationMic onDictated={onDictated} capture={capture2} />);
    rerender(<DictationMic onDictated={onDictated} capture={capture2} />);
    const buttons = screen.getAllByTestId("dictation-mic");
    const lastButton = buttons[buttons.length - 1];
    expect(lastButton).toBeDefined();
    if (lastButton) fireEvent.click(lastButton);
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    const activeStop = screen
      .getAllByTestId("dictation-mic")
      .find((el) => el.getAttribute("data-state") === "recording");
    expect(activeStop).toBeDefined();
    if (activeStop) fireEvent.click(activeStop);
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "transcribing");
    });
    fireEvent.click(screen.getByTestId("dictation-cancel"));
    await act(async () => {
      resolveTranscribe({ text: "late text that must be discarded" });
    });
    expect(onDictated).not.toHaveBeenCalled();
  });

  it("releases microphone on window close (pagehide) and on unmount", async () => {
    const cancelA = vi.fn();
    const captureA = vi.fn(async () => ({
      stop: vi.fn(async () => generatedTonePcm16()),
      cancel: cancelA,
    }));
    const { unmount } = render(<DictationMic onDictated={vi.fn()} capture={captureA} />);
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    fireEvent(window, new Event("pagehide"));
    expect(cancelA).toHaveBeenCalledTimes(1);
    unmount();

    const cancelB = vi.fn();
    const captureB = vi.fn(async () => ({
      stop: vi.fn(async () => generatedTonePcm16()),
      cancel: cancelB,
    }));
    const second = render(<DictationMic onDictated={vi.fn()} capture={captureB} />);
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    second.unmount();
    expect(cancelB).toHaveBeenCalledTimes(1);
  });

  it("shows clear sentences for no mic, a mic that fails, nothing heard, busy, no model, Polish on English-only, and T3 disconnected", async () => {
    // 1. What keeper says of the microphone, in its own words
    const none = {
      code: "internal",
      message: "No microphone was found on this device — connect one and try again.",
      retriable: true,
    };
    const { rerender } = render(
      <DictationMic onDictated={vi.fn()} capture={vi.fn().mockRejectedValue(none)} />,
    );
    fireEvent.click(screen.getByTestId("dictation-mic"));
    expect(await screen.findByTestId("dictation-error")).toHaveTextContent(none.message);

    // 2. Anything else
    rerender(
      <DictationMic onDictated={vi.fn()} capture={vi.fn().mockRejectedValue(new Error("odd"))} />,
    );
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() =>
      expect(screen.getByTestId("dictation-error")).toHaveTextContent(MIC_UNAVAILABLE_SENTENCE),
    );

    // 4. Nothing heard (0-byte capture)
    rerender(
      <DictationMic
        onDictated={vi.fn()}
        capture={vi.fn(async () => ({
          stop: vi.fn(async () => new Uint8Array(0)),
          cancel: vi.fn(),
        }))}
      />,
    );
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    fireEvent.click(screen.getByTestId("dictation-mic"));
    expect(await screen.findByTestId("dictation-error")).toHaveTextContent(
      DICTATION_NOTHING_HEARD_SENTENCE,
    );

    // 5. Server refusals (busy, missing model, Polish on English-only, not running, not connected)
    const serverErrors: [string, string, string][] = [
      [
        "UNAVAILABLE",
        "speech_busy",
        "T3 Code's local transcriber is busy right now — wait a moment and try again.",
      ],
      [
        "UNAVAILABLE",
        "speech_no_model",
        "No local speech model is installed in T3 Code yet — download one in T3 Code's Settings → Voice.",
      ],
      [
        "REFUSED",
        "speech_unsupported_language",
        "T3 Code's active local model (Parakeet Unified EN 0.6B) supports English only, not Polish — choose a multilingual model in T3 Code's Settings → Voice.",
      ],
      ["UNAVAILABLE", "not_running", "The companion server is not running on this device."],
      ["UNAVAILABLE", "not_connected", "keeper is not connected to the companion server yet."],
    ];
    for (const [code, reason, message] of serverErrors) {
      mockCall.mockRejectedValueOnce({ code, reason, message, retryable: false });
      rerender(
        <DictationMic
          onDictated={vi.fn()}
          capture={vi.fn(async () => ({
            stop: vi.fn(async () => generatedTonePcm16()),
            cancel: vi.fn(),
          }))}
        />,
      );
      fireEvent.click(screen.getByTestId("dictation-mic"));
      await waitFor(() => {
        expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
      });
      fireEvent.click(screen.getByTestId("dictation-mic"));
      expect(await screen.findByTestId("dictation-error")).toHaveTextContent(message);
    }
  });

  it("keeps what was said when the minute is over", async () => {
    mockCall.mockResolvedValue({ text: "a whole minute" });
    let opts: DictationCaptureOptions | undefined;
    const onDictated = vi.fn();
    render(
      <DictationMic
        onDictated={onDictated}
        capture={vi.fn(async (o) => {
          opts = o;
          return { stop: vi.fn(async () => generatedTonePcm16()), cancel: vi.fn() };
        })}
      />,
    );
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    await act(async () => opts?.onLimit?.());
    expect(onDictated).toHaveBeenCalledExactlyOnceWith("a whole minute");
    expect(screen.getByTestId("dictation-error")).toHaveTextContent(DICTATION_LIMIT_SENTENCE);
  });
});
