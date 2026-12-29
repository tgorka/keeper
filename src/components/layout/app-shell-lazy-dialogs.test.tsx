import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountVm, VerificationFlowVm } from "@/lib/ipc/client";

const evaluated = vi.hoisted(() => ({
  deviceVerification: 0,
  keyBackup: 0,
  searchOverlay: 0,
  exportDialog: 0,
  newChatDialog: 0,
  transcribeAFile: 0,
  commandPalette: 0,
  cheatSheetOverlay: 0,
}));

const verificationCallbacks = vi.hoisted(
  () => new Map<string, (flow: VerificationFlowVm) => void>(),
);

const mockPaletteQuery = vi.hoisted(() =>
  vi.fn().mockResolvedValue({ contacts: [], chats: [], actions: [] }),
);
const mockCheatSheetSections = vi.hoisted(() => vi.fn().mockResolvedValue([]));
const mockSubscribeVerification = vi.hoisted(() =>
  vi.fn(async (accountId: string, onBatch: (flow: VerificationFlowVm) => void) => {
    verificationCallbacks.set(accountId, onBatch);
    return 1;
  }),
);
const mockVerificationAccept = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
const mockBackupSavedRecoveryKey = vi.hoisted(() => vi.fn().mockResolvedValue(null));
const mockTranscriptRead = vi.hoisted(() => vi.fn(() => new Promise(() => {})));
const mockTranscriptMedia = vi.hoisted(() =>
  vi.fn().mockResolvedValue({ parts: [], hasCamera: false, hasScreen: false }),
);

vi.mock("@/lib/titlebar-drag", () => ({ beginTitleBarDrag: vi.fn() }));

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  const pending = () => new Promise(() => {});
  return {
    ...actual,
    paletteQuery: mockPaletteQuery,
    cheatSheetSections: mockCheatSheetSections,
    subscribeVerification: mockSubscribeVerification,
    unsubscribeVerification: vi.fn().mockResolvedValue(undefined),
    verificationAccept: mockVerificationAccept,
    verificationCancel: vi.fn().mockResolvedValue(undefined),
    backupSavedRecoveryKey: mockBackupSavedRecoveryKey,
    transcriptRead: mockTranscriptRead,
    transcriptMedia: mockTranscriptMedia,
    listenTranscriptWritten: vi.fn(() => Promise.resolve(() => {})),
    transcriptionStatus: pending,
    subscribeInbox: pending,
    unsubscribeInbox: vi.fn().mockResolvedValue(undefined),
    subscribeConnectionStatus: pending,
    unsubscribeConnectionStatus: vi.fn().mockResolvedValue(undefined),
    subscribeEncryptionStatus: pending,
    unsubscribeEncryptionStatus: vi.fn().mockResolvedValue(undefined),
    subscribeKeyBackupStatus: pending,
    unsubscribeKeyBackupStatus: vi.fn().mockResolvedValue(undefined),
    subscribeBridgeHealth: pending,
    unsubscribeBridgeHealth: vi.fn().mockResolvedValue(undefined),
  };
});

vi.mock("@/components/settings/device-verification-dialog", async (importOriginal) => {
  evaluated.deviceVerification += 1;
  return importOriginal<typeof import("@/components/settings/device-verification-dialog")>();
});
vi.mock("@/components/settings/key-backup-dialog", async (importOriginal) => {
  evaluated.keyBackup += 1;
  return importOriginal<typeof import("@/components/settings/key-backup-dialog")>();
});
vi.mock("@/components/search/search-overlay", async (importOriginal) => {
  evaluated.searchOverlay += 1;
  return importOriginal<typeof import("@/components/search/search-overlay")>();
});
vi.mock("@/components/export/export-dialog", async (importOriginal) => {
  evaluated.exportDialog += 1;
  return importOriginal<typeof import("@/components/export/export-dialog")>();
});
vi.mock("@/components/chat/new-chat-dialog", async (importOriginal) => {
  evaluated.newChatDialog += 1;
  return importOriginal<typeof import("@/components/chat/new-chat-dialog")>();
});
vi.mock("@/components/transcription/transcribe-a-file", async (importOriginal) => {
  evaluated.transcribeAFile += 1;
  return importOriginal<typeof import("@/components/transcription/transcribe-a-file")>();
});
vi.mock("@/components/command-palette/command-palette", async (importOriginal) => {
  evaluated.commandPalette += 1;
  return importOriginal<typeof import("@/components/command-palette/command-palette")>();
});
vi.mock("@/components/cheat-sheet/cheat-sheet-overlay", async (importOriginal) => {
  evaluated.cheatSheetOverlay += 1;
  return importOriginal<typeof import("@/components/cheat-sheet/cheat-sheet-overlay")>();
});

import { AppShell } from "@/components/layout/app-shell";
import { accountsStore } from "@/lib/stores/accounts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { cheatSheetStore } from "@/lib/stores/cheat-sheet";
import { commandPaletteStore } from "@/lib/stores/command-palette";
import { exportStore } from "@/lib/stores/export";
import { keyBackupStore } from "@/lib/stores/key-backup";
import { newChatStore } from "@/lib/stores/new-chat";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { searchStore } from "@/lib/stores/search";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { openTranscriptStore } from "@/lib/stores/transcription";
import { verificationStore } from "@/lib/stores/verification";

const DESKTOP_CAPABILITIES = { ...DEFAULT_CAPABILITIES, trayIcon: true };

const ACCOUNT: AccountVm = {
  accountId: "acc-lazy-1",
  userId: "@alice:example.org",
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
};

function resetAllStores() {
  accountsStore.getState().clear();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  cheatSheetStore.setState({ isOpen: false });
  commandPaletteStore.setState({ isOpen: false });
  exportStore.setState({
    isOpen: false,
    preset: { scope: "everything", accountId: null, roomId: null },
    job: null,
  });
  keyBackupStore.getState().reset();
  newChatStore.setState({ isOpen: false, busy: false });
  primaryViewStore.getState().setView("inbox");
  searchStore.setState({ isOpen: false, scope: "global", source: "messages" });
  openTranscriptStore.setState({ path: null });
  verificationStore.setState({ flow: null, modalOpen: false, activeAccountId: null });
  verificationCallbacks.clear();
}

// This suite tests AppShell's lazy dialog chunks without mounting the River ground (D-123).
beforeEach(() => {
  resetAllStores();
  const registry = shellRegistryStore.getState().registry;
  if (registry !== null) {
    shellRegistryStore.setState({
      registry: { ...registry, views: registry.views.filter((view) => view.id !== "journey") },
      // It went, so nobody waits for it.
      hadRiver: true,
    });
  }
});

afterEach(() => {
  cleanup();
  resetAllStores();
});

describe("AppShell lazy-loaded closed dialogs (E02-REQ-07, E02-REQ-09)", () => {
  it("has no static imports of the 8 closed dialog/overlay modules in app-shell.tsx", () => {
    const appShellPath = resolve(dirname(fileURLToPath(import.meta.url)), "app-shell.tsx");
    const source = readFileSync(appShellPath, "utf8");
    const lazyTargets = [
      "@/components/chat/new-chat-dialog",
      "@/components/cheat-sheet/cheat-sheet-overlay",
      "@/components/command-palette/command-palette",
      "@/components/export/export-dialog",
      "@/components/search/search-overlay",
      "@/components/settings/device-verification-dialog",
      "@/components/settings/key-backup-dialog",
      "@/components/transcription/transcribe-a-file",
    ];
    for (const target of lazyTargets) {
      const escaped = target.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      expect(source, `static import of ${target}`).not.toMatch(
        new RegExp(`^import\\s+[\\s\\S]*?from\\s+["']${escaped}["']`, "m"),
      );
      expect(source, `dynamic import of ${target}`).toMatch(
        new RegExp(`import\\(["']${escaped}["']\\)`),
      );
    }
  });

  // This test MUST run before any dialog module has been imported in this file
  // so it observes the true cold-boot evaluation count of all 8 lazy chunks.
  it("evaluates 0 of the 8 closed dialog modules on cold boot and opens each on first trigger", async () => {
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    accountsStore.getState().addAccount(ACCOUNT);

    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      render(<AppShell />);

      // Cold boot: zero dialogs rendered and zero lazy dialog chunks evaluated.
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(evaluated).toEqual({
        deviceVerification: 0,
        keyBackup: 0,
        searchOverlay: 0,
        exportDialog: 0,
        newChatDialog: 0,
        transcribeAFile: 0,
        commandPalette: 0,
        cheatSheetOverlay: 0,
      });

      // 1. Cmd+K opens CommandPalette, and pressing Escape closes it cleanly while
      //    restoring focus to the previously focused control without React warnings (E02-REQ-09).
      const chatsButton = screen.getByRole("button", { name: "Chats" });
      chatsButton.focus();
      expect(document.activeElement).toBe(chatsButton);

      fireEvent.keyDown(window, { key: "k", metaKey: true });
      const paletteInput = await screen.findByRole("combobox");
      expect(evaluated.commandPalette).toBe(1);
      expect(evaluated.searchOverlay).toBe(0);
      expect(evaluated.newChatDialog).toBe(0);
      expect(evaluated.cheatSheetOverlay).toBe(0);

      fireEvent.keyDown(paletteInput, { key: "Escape" });
      // The focus goes back once the key is up.
      fireEvent.keyUp(window, { key: "Escape" });
      await waitFor(() => {
        expect(commandPaletteStore.getState().isOpen).toBe(false);
        expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
      });
      await waitFor(() => {
        expect(document.activeElement).toBe(chatsButton);
      });
      // Re-opening after close uses the already-mounted lazy component without warnings.
      fireEvent.keyDown(window, { key: "k", metaKey: true });
      expect(await screen.findByRole("combobox")).toBeInTheDocument();
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });
      await waitFor(() => {
        expect(commandPaletteStore.getState().isOpen).toBe(false);
      });
      expect(evaluated.commandPalette).toBe(1);
      expect(consoleError).not.toHaveBeenCalled();

      // 2. Cmd+Shift+F opens SearchOverlay.
      fireEvent.keyDown(window, { key: "f", metaKey: true, shiftKey: true });
      expect(
        await screen.findByRole("dialog", { name: "Search your local archive" }),
      ).toBeInTheDocument();
      expect(evaluated.searchOverlay).toBe(1);
      act(() => searchStore.getState().close());
      await waitFor(() => {
        expect(screen.queryByRole("dialog", { name: "Search your local archive" })).toBeNull();
      });

      // 3. Cmd+N opens NewChatDialog.
      fireEvent.keyDown(window, { key: "n", metaKey: true });
      expect(await screen.findByText("Start a new chat")).toBeInTheDocument();
      expect(evaluated.newChatDialog).toBe(1);
      act(() => newChatStore.getState().close());
      await waitFor(() => {
        expect(screen.queryByText("Start a new chat")).toBeNull();
      });

      // 4. Cmd+? opens CheatSheetOverlay.
      fireEvent.keyDown(window, { key: "?", metaKey: true });
      expect(await screen.findByPlaceholderText("Search shortcuts…")).toBeInTheDocument();
      expect(evaluated.cheatSheetOverlay).toBe(1);
      act(() => cheatSheetStore.getState().close());
      await waitFor(() => {
        expect(screen.queryByPlaceholderText("Search shortcuts…")).toBeNull();
      });

      // 5. Incoming device verification event via `useVerification()` mounts and opens
      //    DeviceVerificationDialog even though the dialog was never mounted at boot.
      await waitFor(() => {
        expect(verificationCallbacks.has(ACCOUNT.accountId)).toBe(true);
      });
      expect(evaluated.deviceVerification).toBe(0);
      act(() => {
        verificationCallbacks.get(ACCOUNT.accountId)?.({
          flowId: "$incoming-lazy",
          phase: "requested",
          emojis: null,
          qrCodeSvg: null,
          reason: null,
        });
      });
      expect(await screen.findByText("Verify this device")).toBeInTheDocument();
      expect(evaluated.deviceVerification).toBe(1);
      expect(mockVerificationAccept).toHaveBeenCalledWith(ACCOUNT.accountId, "$incoming-lazy");
      act(() => verificationStore.getState().close());
      await waitFor(() => {
        expect(screen.queryByText("Verify this device")).toBeNull();
      });

      // 6. Opening KeyBackupDialog through keyBackupStore mounts it on demand.
      expect(evaluated.keyBackup).toBe(0);
      act(() => keyBackupStore.getState().openRestore(ACCOUNT.accountId));
      expect(await screen.findByText("Restore key backup")).toBeInTheDocument();
      expect(evaluated.keyBackup).toBe(1);
      act(() => keyBackupStore.getState().close());
      await waitFor(() => {
        expect(screen.queryByText("Restore key backup")).toBeNull();
      });

      // 7. Opening ExportDialog mounts it, and closing it keeps ExportJobWatcher mounted
      //    so a background failure still surfaces the persistent AlertDialog.
      expect(evaluated.exportDialog).toBe(0);
      act(() => {
        exportStore.getState().open({ scope: "everything", accountId: null, roomId: null });
      });
      expect(await screen.findByText("Export archive")).toBeInTheDocument();
      expect(evaluated.exportDialog).toBe(1);
      act(() => {
        exportStore.getState().startJob(42);
        exportStore.getState().close();
      });
      await waitFor(() => {
        expect(screen.queryByText("Export archive")).toBeNull();
      });
      act(() => {
        exportStore.getState().applyProgress({
          exportId: 42,
          phase: "failed",
          messagesWritten: 0,
          totalMessages: 10,
          mediaCopied: 0,
          mediaSkipped: 0,
          outputPaths: [],
          error: "Disk full.",
        });
      });
      expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
      expect(screen.getByText(/Disk full\./)).toBeInTheDocument();
      act(() => exportStore.getState().clearJob());
      await waitFor(() => {
        expect(screen.queryByRole("alertdialog")).toBeNull();
      });

      // 8. Opening a transcript path via openTranscriptStore mounts TranscribeAFileHost.
      expect(evaluated.transcribeAFile).toBe(0);
      act(() => {
        openTranscriptStore.setState({ path: "/tmp/example.transcript.json" });
      });
      expect(await screen.findByRole("dialog", { name: "Transcript" })).toBeInTheDocument();
      expect(evaluated.transcribeAFile).toBe(1);
      act(() => {
        openTranscriptStore.setState({ path: null });
      });
      await waitFor(() => {
        expect(screen.queryByRole("dialog", { name: "Transcript" })).toBeNull();
      });

      const reactLifecycleWarnings = consoleError.mock.calls.filter((args) =>
        /unmount|act\(|cannot update/i.test(args.map(String).join(" ")),
      );
      expect(reactLifecycleWarnings).toEqual([]);
    } finally {
      consoleError.mockRestore();
    }
  });
});
