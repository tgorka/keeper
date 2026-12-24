/**
 * Surface integration tests for Linux local dictation (story 2.7, CV/AD-14,
 * C2-REQ-20): verifies CompanionChat and the river bar's `/nixi` draft both
 * insert dictated text at the cursor, keep what was typed meanwhile, never
 * auto-send, and stay absent on macOS.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CompanionChat } from "@/components/companion-chat";
import { SearchBar } from "@/components/graph-journey/search-bar";
import { useCypherHelp, useSearch } from "@/components/graph-journey/use-search";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import { platformStore } from "@/lib/stores/platform";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { provideDictationCapture } from "./dictation-sound";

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

function setDesktop(chord: "linux" | "apple") {
  platformStore.getState().applySnapshot({
    urlForm: "scheme",
    tablet: false,
    disclosure: null,
    desktop: {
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

function samplePcm(): Uint8Array {
  return new Uint8Array(640).fill(16);
}

function emptyTranscript(): CompanionTranscriptVm {
  return {
    threadId: "t-dictate",
    title: "Dictation thread",
    sequence: 1,
    runId: null,
    runPhase: "idle",
    lastError: null,
    pending: null,
    reset: true,
    live: true,
    items: [],
    events: [],
  };
}

function RiverBarHarness({ openCompanion }: { openCompanion: () => Promise<boolean> }) {
  const search = useSearch(null, [], { seq: 0, event: null, recent: [] });
  const help = useCypherHelp(null, [], false);
  return (
    <SearchBar
      search={search}
      drives={[]}
      current={null}
      within="everything"
      motion={false}
      help={help}
      commands={{ openCompanion }}
      onLeave={vi.fn()}
    />
  );
}

describe("Linux dictation surfaces (story 2.7, C2-REQ-20)", () => {
  beforeEach(() => {
    mockCall.mockReset();
    window.localStorage.clear();
    setDesktop("linux");
    shellRegistryStore.getState().applyRegistry({
      views: [],
      categories: [],
      panelKinds: [],
      slots: [],
      commands: [
        {
          declaredBy: "app",
          module: "app",
          action: "nixi",
          aliases: ["n"],
          argument: "text",
        },
      ],
    });
  });

  afterEach(() => {
    cleanup();
    setDesktop("apple");
    vi.restoreAllMocks();
  });

  it("inserts dictated text at the cursor in CompanionChat, keeps text typed meanwhile, and never auto-sends", async () => {
    const pcm = samplePcm();
    let resolveTranscribe!: (value: { text: string }) => void;
    const calls: string[] = [];

    mockCall.mockImplementation((op: string, input: { afterSequence?: number }) => {
      calls.push(op);
      if (op === "companion.transcript") {
        if (input.afterSequence === undefined) {
          return Promise.resolve(emptyTranscript());
        }
        return new Promise<CompanionTranscriptVm>(() => {});
      }
      if (op === "companion.transcribe") {
        return new Promise<{ text: string }>((resolve) => {
          resolveTranscribe = resolve;
        });
      }
      // Who reads the conversation: not what this test is about, and not known here.
      if (op === "companion.settings" || op === "companion.threads") {
        return Promise.reject(new Error("not here"));
      }
      throw new Error(`unexpected op ${op}`);
    });

    provideDictationCapture(async () => ({
      stop: vi.fn(async () => pcm),
      cancel: vi.fn(),
    }));

    render(<CompanionChat threadId="t-dictate" />);
    const input = (await screen.findByTestId("companion-chat-input")) as HTMLTextAreaElement;

    // Type initial draft and place cursor in the middle (after "Check").
    fireEvent.change(input, { target: { value: "Check now", selectionStart: 5, selectionEnd: 5 } });
    input.setSelectionRange(5, 5);
    fireEvent.select(input);

    // Start and stop dictation -> transcribing in flight.
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    fireEvent.click(screen.getByTestId("dictation-mic"));
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "transcribing");
    });

    // Person keeps typing at the end while transcription is in flight.
    fireEvent.change(input, {
      target: { value: "Check now please", selectionStart: 5, selectionEnd: 5 },
    });
    input.setSelectionRange(5, 5);
    fireEvent.select(input);

    await act(async () => {
      resolveTranscribe({ text: "the build" });
    });

    await waitFor(() => {
      expect(input.value).toBe("Check the build now please");
    });
    expect(calls).not.toContain("companion.send");
  });

  it("hides Linux dictation in CompanionChat on macOS", async () => {
    setDesktop("apple");
    mockCall.mockImplementation((op: string, input: { afterSequence?: number }) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(emptyTranscript());
      }
      return new Promise(() => {});
    });

    render(<CompanionChat threadId="t-dictate" />);
    await screen.findByTestId("companion-chat-input");
    expect(screen.queryByTestId("dictation-mic")).toBeNull();
  });

  it("inserts dictated text into the river bar /nixi draft on Linux without auto-opening Nixi, and hides on macOS", async () => {
    const pcm = samplePcm();
    const openCompanion = vi.fn().mockResolvedValue(true);
    mockCall.mockImplementation(async (op: string) => {
      if (op === "companion.transcribe") {
        return { text: "check the nightly build" };
      }
      throw new Error(`unexpected op ${op}`);
    });
    provideDictationCapture(async () => ({
      stop: vi.fn(async () => pcm),
      cancel: vi.fn(),
    }));

    const { unmount } = render(<RiverBarHarness openCompanion={openCompanion} />);
    const input = screen.getByRole("searchbox") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "/nixi" } });

    const mic = await screen.findByTestId("dictation-mic");
    fireEvent.click(mic);
    await waitFor(() => {
      expect(screen.getByTestId("dictation-status")).toHaveAttribute("data-state", "recording");
    });
    fireEvent.click(screen.getByTestId("dictation-mic"));

    await waitFor(() => {
      expect(input.value).toBe("/nixi check the nightly build");
    });
    expect(openCompanion).not.toHaveBeenCalled();

    unmount();

    // On macOS, no Linux dictation button is shown in `/nixi`.
    setDesktop("apple");
    render(<RiverBarHarness openCompanion={openCompanion} />);
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "/nixi hello" } });
    expect(screen.queryByTestId("dictation-mic")).toBeNull();
  });
});
