import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({
  // The default agent (story 100.3): read by Settings › Agents and the agent
  // room's menu on mount; a read that never answers renders neither.
  agentsDefaultGet: vi.fn(() => new Promise(() => {})),
  agentsDefaultSet: vi.fn(),
  // Settings › About's "Built from" row (117.3): the build's commit.
  buildCommit: vi.fn(() => Promise.resolve("0000000test")),
  // The agents server's status (Epic 106): never answered here, so the section draws nothing.
  hqStatusSubscribe: vi.fn(() => new Promise(() => {})),
  hqStatusUnsubscribe: vi.fn(() => Promise.resolve()),
  // Settings › Local socket (123.4): a build where the wire is not linked, so
  // the section renders itself away.
  wireSettingsGet: vi.fn(() =>
    Promise.reject({ code: "unsupported", message: "", accountId: null, retriable: false }),
  ),
  wireProposalsSubscribe: vi.fn(() => Promise.resolve("wire-1")),
  wireProposalsUnsubscribe: vi.fn(() => Promise.resolve()),
  // This device's name (R-HQ-94): never answered here, so the section draws nothing.
  deviceNameGet: vi.fn(() => new Promise(() => {})),
  deviceNameSet: vi.fn(),
  deviceNameReset: vi.fn(),
  // Settings › Agents › Answers from (106.5): never answers here, so the section stays absent.
  agentInstancesSubscribe: vi.fn(() => new Promise(() => {})),
  agentInstancesUnsubscribe: vi.fn(() => Promise.resolve()),
  agentGrantsSubscribe: vi.fn(() => new Promise(() => {})),
  agentGrantsUnsubscribe: vi.fn(() => Promise.resolve()),
  // Settings › Sync & drives › Jobs (122.4): never answers here, so the section stays reading.
  jobsSubscribe: vi.fn(() => new Promise(() => {})),
  jobsUnsubscribe: vi.fn(() => Promise.resolve()),
  frontendErrorReport: vi.fn(() => Promise.resolve()),
  // The About sub-block's background-update plan and its writer.
  autoUpdateGet: vi.fn(() =>
    Promise.resolve({
      supported: true,
      enabled: true,
      firstCheckDelayMs: 120_000,
      checkIntervalMs: 21_600_000,
      retryDelayMs: 1_800_000,
      restartCheckIntervalMs: 60_000,
    }),
  ),
  autoUpdateSet: vi.fn((enabled: boolean) =>
    Promise.resolve({
      supported: true,
      enabled,
      firstCheckDelayMs: 120_000,
      checkIntervalMs: 21_600_000,
      retryDelayMs: 1_800_000,
      restartCheckIntervalMs: 60_000,
    }),
  ),
  // Settings › Account (Epic 82) re-reads the account on open. No account is
  // this suite's world, so every pre-existing section renders exactly as before.
  accountState: vi.fn(() =>
    Promise.resolve({
      configured: false,
      id: null,
      name: null,
      issuerHost: null,
      repoHost: null,
      repoMode: null,
      state: "none",
      sentence: null,
      problem: false,
      attempt: null,
      identity: null,
      device: null,
      devices: [],
      lastSyncedMs: null,
      forgeConnected: false,
      faults: [],
      offers: { drives: [], providers: [], matrix: [] },
      restore: { sentence: null, pending: [], listeningOff: false },
      revision: 0,
    }),
  ),
  encryptionPosture: vi.fn(() => Promise.resolve(null)),
  honorRemoteDeletions: vi.fn(() => Promise.resolve(false)),
  setHonorRemoteDeletions: vi.fn(() => Promise.resolve()),
  incognitoGetGlobal: vi.fn(() => Promise.resolve(false)),
  incognitoSetGlobal: vi.fn(() => Promise.resolve()),
  notifyGetPreviewEnabled: vi.fn(() => Promise.resolve(true)),
  notifySetPreviewEnabled: vi.fn(() => Promise.resolve()),
  // The Notes search section (Story 76.4 / 76.6): a name list and a model
  // picker, both read on open.
  notesServiceFileNamesGet: vi.fn(() =>
    Promise.resolve(["index.md", "agents.md", "claude.md", "log.md"]),
  ),
  notesServiceFileNamesSet: vi.fn((names: string[]) => Promise.resolve(names)),
  notesEmbeddingModelGet: vi.fn(() => Promise.resolve(null)),
  notesEmbeddingModelSet: vi.fn(() => Promise.resolve()),
  dockBadgeModeGet: vi.fn(() => Promise.resolve("all")),
  dockBadgeModeSet: vi.fn(() => Promise.resolve()),
  notificationPermissionState: vi.fn(() => Promise.resolve("granted")),
  iosOpenAppSettings: vi.fn(() => Promise.resolve()),
  pushGatewayGet: vi.fn(() => Promise.resolve({ url: null, refusal: null })),
  unifiedpushStatus: vi.fn(() => Promise.resolve(null)),
  unifiedpushConfirm: vi.fn(() => Promise.resolve(null)),
  listenUnifiedpushStatus: vi.fn(() => Promise.resolve(() => {})),
  pushGatewaySet: vi.fn(() => Promise.resolve({ url: null, refusal: null })),
  launchAtLoginGet: vi.fn(() => Promise.resolve(false)),
  launchAtLoginSet: vi.fn(() => Promise.resolve()),
  menuBarPresenceGet: vi.fn(() => Promise.resolve(false)),
  menuBarPresenceSet: vi.fn(() => Promise.resolve()),
  undoSendWindow: vi.fn(() => Promise.resolve(10)),
  setUndoSendWindow: vi.fn(() => Promise.resolve()),
  undoSendAgentWindow: vi.fn(() => Promise.resolve(0)),
  setUndoSendAgentWindow: vi.fn(() => Promise.resolve()),
  // The Recording section mounts the shared segmentation + destination + fps
  // controls (Story 17.5 + 19.5), which lazily hydrate from this read when
  // `recording` is on.
  recordingSettingsGet: vi.fn(() =>
    Promise.resolve({
      segmentMb: 500,
      durationCapMinutes: 30,
      destinationDir: "/Users/alice/Movies/keeper",
      fps: 30,
      codec: "h264",
      scalePercent: 100,
      echoCancellation: false,
    }),
  ),
  // Story 41.2: the Destination card asks which synced folders are flagged on
  // mount. No flagged profile is this suite's world — today's card.
  recordingDestinationProfiles: vi.fn(() => Promise.resolve([])),
  recordingSettingsSet: vi.fn((vm: unknown) => Promise.resolve(vm)),
  hotkeyGet: vi.fn(() =>
    Promise.resolve({
      accelerator: "Control+Alt+Space",
      isDefault: true,
      active: true,
      conflict: null,
    }),
  ),
  hotkeySet: vi.fn(() =>
    Promise.resolve({
      accelerator: "Control+Alt+Space",
      isDefault: true,
      active: true,
      conflict: null,
    }),
  ),
  // The optional Start/Stop Recording hotkey (Story 20.4): unset by default.
  recordingHotkeyGet: vi.fn(() =>
    Promise.resolve({
      accelerator: "",
      isDefault: true,
      active: false,
      conflict: null,
    }),
  ),
  recordingHotkeySet: vi.fn(() =>
    Promise.resolve({
      accelerator: "Control+Alt+R",
      isDefault: false,
      active: true,
      conflict: null,
    }),
  ),
  recordingHotkeyClear: vi.fn(() =>
    Promise.resolve({
      accelerator: "",
      isDefault: true,
      active: false,
      conflict: null,
    }),
  ),
  // The voice reach row (Story 63.5) exists on `voice_availability`'s answer
  // alone. `unsupported` is the default here — every build without a voice
  // port — so every pre-existing Shortcuts assertion is untouched; the cases
  // that care opt in with a real availability.
  voiceAvailability: vi.fn(() =>
    Promise.resolve({ kind: "unsupported", message: "voice is not available in this build" }),
  ),
  voiceWakeGet: vi.fn(() =>
    Promise.resolve({
      enabled: false,
      phrase: "hey nixie",
      limits: "limits",
      locale: "en-US",
      localeChosen: null,
      onDeviceLocales: ["en-US"],
      stopPhrase: "stop",
      voiceTarget: null,
    }),
  ),
  voiceHotkeyGet: vi.fn(() =>
    Promise.resolve({
      accelerator: "",
      isDefault: true,
      active: false,
      conflict: null,
    }),
  ),
  voiceHotkeySet: vi.fn(() =>
    Promise.resolve({
      accelerator: "Control+Alt+V",
      isDefault: false,
      active: true,
      conflict: null,
    }),
  ),
  voiceHotkeyClear: vi.fn(() =>
    Promise.resolve({
      accelerator: "",
      isDefault: true,
      active: false,
      conflict: null,
    }),
  ),
  egressList: vi.fn(() => Promise.resolve([])),
  debugModeGet: vi.fn(() => Promise.resolve(false)),
  debugModeSet: vi.fn(() => Promise.resolve()),
  // Story 65.3: where this device's log is, and the voice port's record.
  debugLogPath: vi.fn(() => Promise.resolve("/Users/alice/Library/Logs/keeper/keeper.log")),
  // About's daily log upload switch, and "Send log now" (disabled here: no account).
  logUploadGet: vi.fn(() => Promise.resolve(true)),
  logUploadSet: vi.fn((enabled: boolean) => Promise.resolve(enabled)),
  accountSendLog: vi.fn(),
  voiceEvents: vi.fn(() => Promise.resolve([])),
  // Settings › Voice (Story 108.3a) mounts on every tier and draws itself
  // away on `unsupported`; what it reads while it is drawn.
  voiceWatch: vi.fn(() => Promise.resolve(1)),
  voiceUnwatch: vi.fn(() => Promise.resolve()),
  listenVoiceWake: vi.fn(() => Promise.resolve(() => {})),
  voiceAgentTargets: vi.fn(() => Promise.resolve([])),
  voiceOldTargetNoticeGet: vi.fn(() => Promise.resolve(null)),
  voiceOldTargetNoticeDismiss: vi.fn(() => Promise.resolve()),
  voiceTargetSet: vi.fn(),
  voiceAuthorize: vi.fn(),
  voiceStart: vi.fn(),
  voiceStop: vi.fn(),
  voiceLocaleSet: vi.fn(),
  voiceWakeSet: vi.fn(),
  // Settings › Model providers (Story 108.3a): no provider configured.
  providersList: vi.fn(() => Promise.resolve([])),
  providerSave: vi.fn(),
  providerRemove: vi.fn(),
  providerProbe: vi.fn(),
  providerCredentialSourceGet: vi.fn(() => Promise.resolve(null)),
  providerCredentialSourceSet: vi.fn(),
  verificationCancel: vi.fn(() => Promise.resolve()),
  iosSyncDisclosureShownGet: vi.fn(() => Promise.resolve(true)),
  iosSyncDisclosureShownSet: vi.fn(() => Promise.resolve()),
  // Folder sync (Epic 29): only read when the `sync` capability is on, which
  // the default desktop tier below leaves off.
  syncProfiles: vi.fn(() => Promise.resolve([])),
  syncTasks: vi.fn(async () => ({ tasks: [], unknown: [] })),
  syncTasksLedger: vi.fn(async () => ({
    chosenProfileId: null,
    resolvedProfileId: null,
    resolvedProfileName: null,
    root: null,
    subfolder: "tasks",
  })),
  syncTasksLedgerSet: vi.fn(async () => undefined),
  filesReadonlyRoots: vi.fn(() => Promise.resolve([])),
  syncStatuses: vi.fn(() => Promise.resolve([])),
  syncProfileSave: vi.fn(),
  syncProfileRemove: vi.fn(),
  syncProfileSetEnabled: vi.fn(),
  syncFolderNow: vi.fn(),
  syncVerify: vi.fn(),
  syncDevice: vi.fn(() => Promise.resolve({ id: "01DEVICE", label: "iPhone" })),
  // Settings › Sync's "New drives go in": absent here, as on a phone.
  syncDriveFolderGet: vi.fn(() => Promise.resolve(null)),
  // The git report (Story 34.14) renders BESIDE the `sync` gate, so it mounts on
  // every desktop tier including one with sync off. `unsupported` is the default
  // here because that is the one state which renders nothing, leaving every
  // pre-existing assertion in this file untouched; the cases that care opt in.
  syncGitStatus: vi.fn(() =>
    Promise.resolve({
      state: "unsupported",
      summary: null,
      problem: null,
      engine: "git",
      configuredPath: null,
    }),
  ),
  syncGitPathSet: vi.fn(),
  // Settings → Quick capture (Story 45.16). The section hydrates the vault
  // mirror and, once it has a vault, reads the template list and the
  // consequence of the configured tag. Mocked here because a module factory
  // replaces the WHOLE module: an omitted name is `undefined`, and the failure
  // is a rejected promise nothing renders rather than an error anyone sees.
  notesVaults: vi.fn(() => Promise.resolve([])),
  notesVaultActive: vi.fn(() => Promise.resolve(null)),
  notesTemplates: vi.fn(() => Promise.resolve([])),
  notesCaptureImpact: vi.fn(() => Promise.resolve([])),
  notesVaultSettingsSave: vi.fn(),
  capabilities: vi.fn(),
  // Settings › Agents & voice: the old agent rooms' count (108.2).
  oldAgentRoomsGet: vi.fn(() => Promise.resolve({ remaining: 0, left: 0, failure: null })),
  oldAgentRoomsLeave: vi.fn(),
}));

// The About section (mounted by the dialog) imports the updater/process plugins
// and the app-version read; mock them so the dialog renders in jsdom without a
// Tauri runtime.
vi.mock("@tauri-apps/api/app", () => ({
  getVersion: vi.fn(() => Promise.resolve("0.0.0-test")),
}));
vi.mock("@tauri-apps/plugin-updater", () => ({
  check: vi.fn(() => Promise.resolve(null)),
}));
vi.mock("@tauri-apps/plugin-process", () => ({
  relaunch: vi.fn(() => Promise.resolve()),
}));
// The Recording section's Destination chooser (Story 19.5) opens the OS-native
// directory picker; mock it so the dialog renders without a Tauri runtime.
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(() => Promise.resolve(null)),
}));

import { CAPTURE_SECTION_TITLE } from "@/components/notes/capture-settings";
import {
  SDK_STORE_ENCRYPTED_STATUS,
  SDK_STORE_UNENCRYPTED_STATUS,
  STORAGE_HONESTY_SENTENCE,
} from "@/components/settings/at-rest-encryption-choice";
import {
  DEVICE_NAME_RESET,
  DEVICE_NAME_SAVE,
  DEVICE_NAME_TITLE,
} from "@/components/settings/device-name-section";
import {
  BADGE_NOT_LIVE_SENTENCE,
  NO_BACKGROUND_SYNC_SENTENCE,
} from "@/components/settings/no-background-sync-disclosure";
import {
  OLD_AGENT_ROOMS_LEAVE,
  oldAgentRoomsLeftSentence,
  oldAgentRoomsSentence,
} from "@/components/settings/old-agent-rooms-section";
import { UNIFIEDPUSH_LABEL } from "@/components/settings/phone-push";
import { PUSH_GATEWAY_LABEL } from "@/components/settings/push-gateway-field";
import {
  SETTINGS_BACK_LABEL,
  SETTINGS_CATEGORIES_LABEL,
} from "@/components/settings/settings-categories";
import {
  ARCHIVE_STORAGE_TITLE,
  SettingsDialog,
  UNDO_SEND_UNREAD,
  undoSendUnsaved,
  VOICE_SHORTCUT_LABEL,
  VOICE_SHORTCUT_NOTE,
} from "@/components/settings/settings-dialog";
import { SYNC_GIT_TITLE } from "@/components/settings/sync-git-row";
import { SYNC_SECTION_SENTENCE, SYNC_SECTION_TITLE } from "@/components/settings/sync-section";
import type { AccountVm } from "@/lib/ipc/client";
import {
  deviceNameGet,
  deviceNameReset,
  deviceNameSet,
  dockBadgeModeSet,
  encryptionPosture,
  type HotkeyVm,
  honorRemoteDeletions,
  hotkeyGet,
  hotkeySet,
  iosOpenAppSettings,
  launchAtLoginGet,
  menuBarPresenceGet,
  notificationPermissionState,
  notifyGetPreviewEnabled,
  notifySetPreviewEnabled,
  oldAgentRoomsGet,
  oldAgentRoomsLeave,
  recordingHotkeyClear,
  recordingHotkeyGet,
  recordingHotkeySet,
  setHonorRemoteDeletions,
  setUndoSendAgentWindow,
  setUndoSendWindow,
  syncDevice,
  syncGitStatus,
  syncProfiles,
  undoSendAgentWindow,
  undoSendWindow,
  unifiedpushConfirm,
  unifiedpushStatus,
  voiceAvailability,
  voiceHotkeyClear,
  voiceHotkeyGet,
  voiceHotkeySet,
} from "@/lib/ipc/client";
import { accountsStore } from "@/lib/stores/accounts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { encryptionStatusStore } from "@/lib/stores/encryption-status";
import { keyBackupStore } from "@/lib/stores/key-backup";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { resetSyncStoreForTest } from "@/lib/stores/sync";
import { verificationStore } from "@/lib/stores/verification";
import { voiceStore } from "@/lib/stores/voice";
import { wizardStore } from "@/lib/stores/wizard";

const mockPosture = vi.mocked(encryptionPosture);
const mockHonorGet = vi.mocked(honorRemoteDeletions);
const mockHonorSet = vi.mocked(setHonorRemoteDeletions);
const mockUndoGet = vi.mocked(undoSendWindow);
const mockUndoSet = vi.mocked(setUndoSendWindow);
const mockAgentUndoGet = vi.mocked(undoSendAgentWindow);
const mockAgentUndoSet = vi.mocked(setUndoSendAgentWindow);
const mockHotkeyGet = vi.mocked(hotkeyGet);
const mockHotkeySet = vi.mocked(hotkeySet);
const mockRecordingHotkeyGet = vi.mocked(recordingHotkeyGet);
const mockRecordingHotkeySet = vi.mocked(recordingHotkeySet);
const mockRecordingHotkeyClear = vi.mocked(recordingHotkeyClear);
const mockNotifyGet = vi.mocked(notifyGetPreviewEnabled);
const mockNotifySet = vi.mocked(notifySetPreviewEnabled);
const mockLaunchGet = vi.mocked(launchAtLoginGet);
const mockMenuBarGet = vi.mocked(menuBarPresenceGet);
const mockPermissionState = vi.mocked(notificationPermissionState);
const mockOpenAppSettings = vi.mocked(iosOpenAppSettings);
const mockBadgeModeSet = vi.mocked(dockBadgeModeSet);
const mockSyncProfiles = vi.mocked(syncProfiles);
const mockGitStatus = vi.mocked(syncGitStatus);
const mockVoiceAvailability = vi.mocked(voiceAvailability);
const mockVoiceHotkeyGet = vi.mocked(voiceHotkeyGet);
const mockVoiceHotkeySet = vi.mocked(voiceHotkeySet);
const mockVoiceHotkeyClear = vi.mocked(voiceHotkeyClear);

const DEFAULT_HOTKEY_VM: HotkeyVm = {
  accelerator: "Control+Alt+Space",
  isDefault: true,
  active: true,
  conflict: null,
};

/** The recording hotkey's shipped default: unset (Story 20.4) — nothing is
 * registered, and `active: false` is the honest expected state, not an error. */
const UNSET_RECORDING_HOTKEY_VM: HotkeyVm = {
  accelerator: "",
  isDefault: true,
  active: false,
  conflict: null,
};

/** The desktop tier (every desktop surface renders). `recording` is `false` here so
 * the existing desktop assertions are unaffected; the recording-gating cases opt in
 * explicitly by hydrating a snapshot with `recording: true`. */
const DESKTOP_CAPABILITIES = {
  trayIcon: true,
  globalHotkey: true,
  launchAtLogin: true,
  inAppUpdater: true,
  nativeMenuBar: true,
  bridgeSidecar: true,
  revealInFileManager: true,
  // Story 66.3: the phone's reveal; false on every desktop fixture.
  shareOut: false,
  recording: false,
  sync: false,
  notes: false,
  sessions: false,
  overlayTitleBar: false,
  transcription: false,
};

/**
 * Open one category of the dialog the way a person does: back to the list if a
 * category is showing, then tap the category (Story 102.8).
 */
function showCategory(title: string) {
  const back = screen.queryByRole("button", { name: SETTINGS_BACK_LABEL });
  if (back) fireEvent.click(back);
  const list = screen.getByRole("navigation", { name: SETTINGS_CATEGORIES_LABEL });
  fireEvent.click(within(list).getByRole("button", { name: title }));
}

function account(id: string): AccountVm {
  return {
    accountId: id,
    userId: `@${id}:example.org`,
    homeserverUrl: "https://matrix.example.org/",
    hueIndex: 0,
    provider: "password",
  };
}

/**
 * File-scoped rather than nested inside `describe("SettingsDialog")`, so that a
 * sibling `describe` in this file is self-sufficient instead of luck-sufficient.
 *
 * The placement describe at the bottom inherited none of this and leaned on the
 * `vi.mock` factory defaults surviving every test above it — which held only
 * because `vitest.config.ts` sets no `mockReset`, and because no test above it
 * happened to leave a resolved value behind. `vi.clearAllMocks()` clears calls,
 * not implementations, so a `mockResolvedValue` set in one of these tests leaks
 * into every test after it, in every describe.
 */
beforeEach(() => {
  mockPosture.mockClear();
  mockHonorGet.mockClear();
  mockHonorSet.mockClear();
  mockHonorGet.mockResolvedValue(false);
  mockHonorSet.mockResolvedValue(undefined);
  mockUndoGet.mockClear();
  mockUndoSet.mockClear();
  mockUndoGet.mockResolvedValue(10);
  mockUndoSet.mockResolvedValue(undefined);
  mockAgentUndoGet.mockClear();
  mockAgentUndoSet.mockClear();
  mockAgentUndoGet.mockResolvedValue(0);
  mockAgentUndoSet.mockResolvedValue(undefined);
  mockHotkeyGet.mockClear();
  mockHotkeySet.mockClear();
  mockHotkeyGet.mockResolvedValue(DEFAULT_HOTKEY_VM);
  mockHotkeySet.mockResolvedValue(DEFAULT_HOTKEY_VM);
  mockRecordingHotkeyGet.mockClear();
  mockRecordingHotkeySet.mockClear();
  mockRecordingHotkeyClear.mockClear();
  mockRecordingHotkeyGet.mockResolvedValue(UNSET_RECORDING_HOTKEY_VM);
  mockRecordingHotkeySet.mockResolvedValue({
    accelerator: "Control+Alt+R",
    isDefault: false,
    active: true,
    conflict: null,
  });
  mockRecordingHotkeyClear.mockResolvedValue(UNSET_RECORDING_HOTKEY_VM);
  mockNotifyGet.mockClear();
  mockNotifySet.mockClear();
  mockNotifyGet.mockResolvedValue(true);
  mockNotifySet.mockResolvedValue(undefined);
  mockPermissionState.mockClear();
  mockPermissionState.mockResolvedValue("granted");
  mockOpenAppSettings.mockClear();
  mockOpenAppSettings.mockResolvedValue(undefined);
  mockBadgeModeSet.mockClear();
  mockBadgeModeSet.mockResolvedValue(undefined);
  mockGitStatus.mockClear();
  // Pinned here rather than left to the `vi.mock` factory: `unsupported` is the
  // one state the git row renders nothing for, which is what keeps every
  // assertion in `describe("SettingsDialog")` untouched by it. The placement
  // describe overrides this, and overriding a default that is re-established
  // every test is a decision; overriding one that merely survived is a guess.
  mockGitStatus.mockResolvedValue({
    state: "unsupported",
    summary: null,
    problem: null,
    engine: "git",
    configuredPath: null,
  });
  // Unanswered (the project's ES2020 lib has no Promise.withResolvers): the
  // line draws nothing, so no other assertion meets it.
  accountsStore.getState().clear();
  encryptionStatusStore.getState().reset();
  keyBackupStore.getState().reset();
  verificationStore.setState({ flow: null, modalOpen: false, activeAccountId: null });
  wizardStore.setState({ active: false, dismissed: false, step: "welcome", accountId: null });
  // Default the mirror to the desktop tier so the capability-gated surfaces (the
  // Shortcuts section, the Launch-at-login / Keep-in-menu-bar rows) render for the
  // existing assertions; the reduced-platform cases opt in explicitly.
  capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
  mockVoiceAvailability.mockClear();
  mockVoiceAvailability.mockResolvedValue({
    kind: "unsupported",
    message: "voice is not available in this build",
  });
  mockVoiceHotkeyGet.mockClear();
  mockVoiceHotkeySet.mockClear();
  mockVoiceHotkeyClear.mockClear();
  mockVoiceHotkeyGet.mockResolvedValue(UNSET_RECORDING_HOTKEY_VM);
  mockVoiceHotkeySet.mockResolvedValue({
    accelerator: "Control+Alt+V",
    isDefault: false,
    active: true,
    conflict: null,
  });
  mockVoiceHotkeyClear.mockResolvedValue(UNSET_RECORDING_HOTKEY_VM);
  voiceStore.setState({ state: null, unavailable: undefined, wake: null });
});

afterEach(() => {
  vi.clearAllMocks();
  accountsStore.getState().clear();
  encryptionStatusStore.getState().reset();
  keyBackupStore.getState().reset();
  verificationStore.setState({ flow: null, modalOpen: false, activeAccountId: null });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  resetSyncStoreForTest();
  voiceStore.setState({ state: null, unavailable: undefined, wake: null });
});

describe("SettingsDialog", () => {
  it("shows the honest archive.db/keeper.db + FileVault copy when open", async () => {
    mockPosture.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Privacy & diagnostics");

    expect(await screen.findByText(STORAGE_HONESTY_SENTENCE)).toBeInTheDocument();
    // Section heading present.
    expect(screen.getByText(ARCHIVE_STORAGE_TITLE)).toBeVisible();
  });

  it("caps the dialog height and scrolls inside so lower sections stay reachable", async () => {
    mockPosture.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    // The tall Settings body must scroll within the dialog rather than overflow
    // off-screen (regression: Encryption/Verify/Restore were clipped and unreachable).
    // The dialog itself is height-capped; the sections live in a dedicated
    // vertical-scroll region (a flex-col block so paragraph copy wraps and is never
    // clipped on the right — putting overflow on the grid DialogContent did that).
    const dialog = await screen.findByRole("dialog");
    // The dialog is a height-capped flex column that clips; the body row grows into
    // the remaining space and scrolls there (not the dialog itself).
    expect(dialog.className).toContain("max-h-[85vh]");
    expect(dialog.className).toContain("overflow-hidden");
    expect(dialog.className).toContain("flex");
    expect(dialog.className).toContain("flex-col");
    const scrollRegion = dialog.querySelector(".overflow-y-auto");
    expect(scrollRegion).not.toBeNull();
    // flex-1 + min-h-0 is the canonical "scroll inside a flex column" pattern;
    // min-w-0 lets copy wrap instead of clipping on the right.
    expect(scrollRegion?.className).toContain("flex-1");
    expect(scrollRegion?.className).toContain("min-h-0");
    expect(scrollRegion?.className).toContain("min-w-0");
    expect(dialog.className).not.toContain("overflow-y-auto");
  });

  it("reflects the encrypted SDK-store status when posture is on", async () => {
    mockPosture.mockResolvedValue(true);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(SDK_STORE_ENCRYPTED_STATUS)).toBeInTheDocument();
    expect(screen.queryByText(SDK_STORE_UNENCRYPTED_STATUS)).not.toBeInTheDocument();
  });

  it("reflects the FileVault-only SDK-store status when posture is off", async () => {
    mockPosture.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    await waitFor(() => expect(screen.getByText(SDK_STORE_UNENCRYPTED_STATUS)).toBeInTheDocument());
    expect(screen.queryByText(SDK_STORE_ENCRYPTED_STATUS)).not.toBeInTheDocument();
  });

  it("shows a Verify button only for an unverified account and opens the modal for it", () => {
    mockPosture.mockResolvedValue(null);
    accountsStore.getState().hydrateAll([account("alice"), account("bob")]);
    encryptionStatusStore.getState().setStatus("alice", "unverified");
    encryptionStatusStore.getState().setStatus("bob", "verified");
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Account & device");

    const verifyButtons = screen.getAllByRole("button", { name: "Verify" });
    expect(verifyButtons).toHaveLength(1);

    fireEvent.click(verifyButtons[0]);
    expect(verificationStore.getState().modalOpen).toBe(true);
    expect(verificationStore.getState().activeAccountId).toBe("alice");
  });

  it("shows no Verify button when accounts are verified or checking", () => {
    mockPosture.mockResolvedValue(null);
    accountsStore.getState().hydrateAll([account("alice"), account("bob")]);
    encryptionStatusStore.getState().setStatus("alice", "verified");
    // bob left as pending/unknown (no status set).
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Account & device");

    expect(screen.queryByRole("button", { name: "Verify" })).not.toBeInTheDocument();
  });

  it("shows a 'Set up backup' button for a disabled backup and opens enable", () => {
    mockPosture.mockResolvedValue(null);
    accountsStore.getState().hydrateAll([account("alice")]);
    keyBackupStore.getState().setStatus("alice", "disabled");
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Account & device");

    expect(screen.getByText("Not set up")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set up backup" }));
    expect(keyBackupStore.getState().modalOpen).toBe(true);
    expect(keyBackupStore.getState().mode).toBe("enable");
    expect(keyBackupStore.getState().accountId).toBe("alice");
  });

  it("shows a 'Restore' button for an incomplete backup and opens restore", () => {
    mockPosture.mockResolvedValue(null);
    accountsStore.getState().hydrateAll([account("alice")]);
    keyBackupStore.getState().setStatus("alice", "incomplete");
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Account & device");

    expect(screen.getByText("Needs your recovery key")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    expect(keyBackupStore.getState().modalOpen).toBe(true);
    expect(keyBackupStore.getState().mode).toBe("restore");
    expect(keyBackupStore.getState().accountId).toBe("alice");
  });

  it("shows 'Backup on' with no button for an enabled backup", () => {
    mockPosture.mockResolvedValue(null);
    accountsStore.getState().hydrateAll([account("alice")]);
    keyBackupStore.getState().setStatus("alice", "enabled");
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Account & device");

    expect(screen.getByText("Backup on")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Set up backup" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Restore" })).not.toBeInTheDocument();
  });

  it("shows 'Checking…' for a pending backup status", () => {
    mockPosture.mockResolvedValue(null);
    accountsStore.getState().hydrateAll([account("alice")]);
    // No backup status set → pending.
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(screen.getAllByText("Checking…").length).toBeGreaterThan(0);
  });

  it("renders the honor-remote-deletions toggle and reads its initial state", async () => {
    mockPosture.mockResolvedValue(false);
    mockHonorGet.mockResolvedValue(true);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Privacy & diagnostics");

    const toggle = await screen.findByRole("switch", {
      name: "Honor remote deletions locally",
    });
    await waitFor(() => expect(toggle).toBeChecked());
    expect(mockHonorGet).toHaveBeenCalled();
  });

  it("persists the honor-remote-deletions toggle on change", async () => {
    mockPosture.mockResolvedValue(false);
    mockHonorGet.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Privacy & diagnostics");

    const toggle = await screen.findByRole("switch", {
      name: "Honor remote deletions locally",
    });
    await waitFor(() => expect(toggle).not.toBeChecked());
    fireEvent.click(toggle);
    await waitFor(() => expect(mockHonorSet).toHaveBeenCalledWith(true));
    expect(toggle).toBeChecked();
  });

  // ── Notifications section (Story 10.1) ─────────────────────────────────────
  it("renders the message-previews toggle and reads its initial state", async () => {
    mockPosture.mockResolvedValue(false);
    mockNotifyGet.mockResolvedValue(true);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const toggle = await screen.findByRole("switch", { name: "Show message previews" });
    await waitFor(() => expect(toggle).toBeChecked());
    expect(mockNotifyGet).toHaveBeenCalled();
  });

  it("reflects previews-off in the toggle", async () => {
    mockPosture.mockResolvedValue(false);
    mockNotifyGet.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const toggle = await screen.findByRole("switch", { name: "Show message previews" });
    await waitFor(() => expect(toggle).not.toBeChecked());
  });

  it("persists the message-previews toggle on change", async () => {
    mockPosture.mockResolvedValue(false);
    mockNotifyGet.mockResolvedValue(true);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const toggle = await screen.findByRole("switch", { name: "Show message previews" });
    await waitFor(() => expect(toggle).toBeChecked());
    fireEvent.click(toggle);
    await waitFor(() => expect(mockNotifySet).toHaveBeenCalledWith(false));
    expect(toggle).not.toBeChecked();
  });

  it("reverts the message-previews toggle when the persist fails", async () => {
    mockPosture.mockResolvedValue(false);
    mockNotifyGet.mockResolvedValue(true);
    mockNotifySet.mockRejectedValue({
      code: "internal",
      message: "boom",
      accountId: null,
      retriable: false,
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const toggle = await screen.findByRole("switch", { name: "Show message previews" });
    await waitFor(() => expect(toggle).toBeChecked());
    fireEvent.click(toggle);
    // Optimistic flip, then revert on the failed persist.
    await waitFor(() => expect(mockNotifySet).toHaveBeenCalledWith(false));
    await waitFor(() => expect(toggle).toBeChecked());
  });

  it("renders the Undo-Send window control and reads its initial value", async () => {
    mockPosture.mockResolvedValue(false);
    mockUndoGet.mockResolvedValue(15);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    const input = await screen.findByLabelText("Undo-Send window (seconds)");
    await waitFor(() => expect(input).toHaveValue(15));
    expect(mockUndoGet).toHaveBeenCalled();
  });

  it("persists a changed Undo-Send window (clamping out-of-range input)", async () => {
    mockPosture.mockResolvedValue(false);
    mockUndoGet.mockResolvedValue(10);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    const input = await screen.findByLabelText("Undo-Send window (seconds)");
    await waitFor(() => expect(input).toHaveValue(10));
    // An in-range value persists verbatim.
    fireEvent.change(input, { target: { value: "5" } });
    await waitFor(() => expect(mockUndoSet).toHaveBeenCalledWith(5));
    // An out-of-range value clamps to 60 before persisting.
    fireEvent.change(input, { target: { value: "99" } });
    await waitFor(() => expect(mockUndoSet).toHaveBeenCalledWith(60));
    expect(input).toHaveValue(60);
  });

  it("keeps the agent rooms' Undo-Send window apart from the chats' (Story 101.3)", async () => {
    mockPosture.mockResolvedValue(false);
    mockUndoGet.mockResolvedValue(2);
    mockAgentUndoGet.mockResolvedValue(0);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    const agents = await screen.findByLabelText("Undo-Send window for agents (seconds)");
    await waitFor(() => expect(agents).toHaveValue(0));
    fireEvent.change(agents, { target: { value: "4" } });
    await waitFor(() => expect(mockAgentUndoSet).toHaveBeenCalledWith(4));
    expect(mockUndoSet).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Undo-Send window (seconds)")).toHaveValue(2);
  });

  it("says when an Undo-Send window could not be read or saved, never showing a default (R381)", async () => {
    mockPosture.mockResolvedValue(false);
    mockAgentUndoGet.mockRejectedValue({ code: "internal", message: "database is locked" });
    mockUndoSet.mockRejectedValue({ code: "internal", message: "database is locked" });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    const agents = await screen.findByLabelText("Undo-Send window for agents (seconds)");
    expect(await screen.findByText(UNDO_SEND_UNREAD)).toBeInTheDocument();
    expect(agents).toHaveValue(null);
    expect(agents).toBeEnabled();

    const chats = screen.getByLabelText("Undo-Send window (seconds)");
    await waitFor(() => expect(chats).toHaveValue(10));
    fireEvent.change(chats, { target: { value: "5" } });
    expect(await screen.findByText(undoSendUnsaved(10))).toBeInTheDocument();
    expect(chats).toHaveValue(10);
  });

  it("'Run setup again' starts the wizard and closes Settings", async () => {
    mockPosture.mockResolvedValue(false);
    const onOpenChange = vi.fn();
    render(<SettingsDialog open onOpenChange={onOpenChange} />);
    showCategory("Account & device");

    const runAgain = await screen.findByRole("button", { name: "Run setup again" });
    fireEvent.click(runAgain);

    expect(wizardStore.getState().active).toBe(true);
    expect(wizardStore.getState().step).toBe("welcome");
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  // ── Shortcuts section (Story 9.4) ──────────────────────────────────────────
  it("renders the current summon hotkey binding as glyph chips", async () => {
    mockPosture.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Shortcuts");

    expect(await screen.findByText("Summon keeper")).toBeVisible();
    // The default Control+Alt+Space renders as the macOS glyph string ⌃⌥Space.
    expect(await screen.findByText("⌃⌥Space")).toBeInTheDocument();
    expect(mockHotkeyGet).toHaveBeenCalled();
  });

  it("captures a new chord and reassigns via hotkeySet", async () => {
    mockPosture.mockResolvedValue(false);
    mockHotkeySet.mockResolvedValue({
      accelerator: "Control+Shift+K",
      isDefault: false,
      active: true,
      conflict: null,
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Shortcuts");

    const change = await screen.findByRole("button", { name: "Change…" });
    fireEvent.click(change);
    const capture = await screen.findByText(/Press a shortcut/);
    // Fire the captured chord ⌃⇧K.
    fireEvent.keyDown(capture, { code: "KeyK", key: "k", ctrlKey: true, shiftKey: true });

    await waitFor(() => {
      expect(mockHotkeySet).toHaveBeenCalledWith("Control+Shift+K");
    });
    // The new binding renders.
    expect(await screen.findByText("⌃⇧K")).toBeInTheDocument();
  });

  it("shows the soft conflict warning returned by the backend", async () => {
    mockPosture.mockResolvedValue(false);
    mockHotkeyGet.mockResolvedValue({
      accelerator: "Super+Space",
      isDefault: false,
      active: true,
      conflict: "May conflict with Spotlight (⌘Space).",
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(/May conflict with Spotlight/)).toBeInTheDocument();
  });

  it("explains what to enable when the hotkey is not registered (active=false)", async () => {
    mockPosture.mockResolvedValue(false);
    mockHotkeyGet.mockResolvedValue({
      accelerator: "Control+Alt+Space",
      isDefault: true,
      active: false,
      conflict: null,
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(/Privacy & Security/)).toBeInTheDocument();
  });

  it("resets to the default via hotkeySet", async () => {
    mockPosture.mockResolvedValue(false);
    // Start on a non-default binding so the Reset button is enabled.
    mockHotkeyGet.mockResolvedValue({
      accelerator: "Control+Shift+K",
      isDefault: false,
      active: true,
      conflict: null,
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Shortcuts");

    const reset = await screen.findByRole("button", { name: "Reset to default" });
    fireEvent.click(reset);

    await waitFor(() => {
      expect(mockHotkeySet).toHaveBeenCalledWith("Control+Alt+Space");
    });
  });

  // ── Recording hotkey row (Story 20.4) ──────────────────────────────────────
  it("hides the Start / stop recording row when the recording capability is off", async () => {
    mockPosture.mockResolvedValue(false);
    // The default desktop tier ships recording: false — the row must be absent
    // (not disabled), while the summon row still renders.
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText("Summon keeper")).toBeInTheDocument();
    expect(screen.queryByText("Start / stop recording")).not.toBeInTheDocument();
    expect(mockRecordingHotkeyGet).not.toHaveBeenCalled();
  });

  it("shows the unset recording hotkey as 'Not set' and assigns a captured chord", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, recording: true });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Shortcuts");

    // Unset by default: the row renders with "Not set" and a disabled Clear.
    expect(await screen.findByText("Start / stop recording")).toBeInTheDocument();
    expect(await screen.findByText("Not set")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Clear recording shortcut" })).toBeDisabled();

    // Capture ⌃⌥R and assign it via recordingHotkeySet.
    fireEvent.click(screen.getByRole("button", { name: "Change recording shortcut" }));
    const capture = await screen.findByRole("button", {
      name: "Press a shortcut for Start / stop recording (Esc to cancel)",
    });
    fireEvent.keyDown(capture, { code: "KeyR", key: "r", ctrlKey: true, altKey: true });

    await waitFor(() => {
      expect(mockRecordingHotkeySet).toHaveBeenCalledWith("Control+Alt+R");
    });
    // The new binding renders as glyphs and Clear becomes available.
    expect(await screen.findByText("⌃⌥R")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Clear recording shortcut" })).toBeEnabled();
  });

  it("clears the recording hotkey back to 'Not set' via recordingHotkeyClear", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, recording: true });
    mockRecordingHotkeyGet.mockResolvedValue({
      accelerator: "Control+Alt+R",
      isDefault: false,
      active: true,
      conflict: null,
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Shortcuts");

    expect(await screen.findByText("⌃⌥R")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Clear recording shortcut" }));

    await waitFor(() => {
      expect(mockRecordingHotkeyClear).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText("Not set")).toBeInTheDocument();
  });

  it("surfaces the cross-summon conflict warning on the recording row", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, recording: true });
    mockRecordingHotkeyGet.mockResolvedValue({
      accelerator: "Control+Alt+Space",
      isDefault: false,
      active: false,
      conflict: "Conflicts with the Summon keeper hotkey.",
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText("Conflicts with the Summon keeper hotkey.")).toBeInTheDocument();
  });

  // ── Voice hotkey row (Story 63.5, AD-179) ──────────────────────────────────
  it("renders no voice row while voice_availability answers unsupported, and never asks for the chord", async () => {
    mockPosture.mockResolvedValue(false);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText("Summon keeper")).toBeInTheDocument();
    await waitFor(() => expect(mockVoiceAvailability).toHaveBeenCalled());
    // Absent, not disabled (AD-27): no label, no note, no read of a binding
    // nothing could press.
    expect(screen.queryByText(VOICE_SHORTCUT_LABEL)).not.toBeInTheDocument();
    expect(screen.queryByText(VOICE_SHORTCUT_NOTE)).not.toBeInTheDocument();
    expect(mockVoiceHotkeyGet).not.toHaveBeenCalled();
  });

  it("renders the voice row on a real availability — with no capability flag consulted — and assigns a chord", async () => {
    mockPosture.mockResolvedValue(false);
    mockVoiceAvailability.mockResolvedValue(null);
    // The desktop tier from beforeEach carries no voice field at all: the
    // row's presence is the runtime answer's (AD-179).
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Shortcuts");

    expect(await screen.findByText(VOICE_SHORTCUT_LABEL)).toBeInTheDocument();
    expect(screen.getByText(VOICE_SHORTCUT_NOTE)).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Clear voice shortcut" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Change voice shortcut" }));
    const capture = await screen.findByRole("button", {
      name: `Press a shortcut for ${VOICE_SHORTCUT_LABEL} (Esc to cancel)`,
    });
    fireEvent.keyDown(capture, { code: "KeyV", key: "v", ctrlKey: true, altKey: true });

    await waitFor(() => {
      expect(mockVoiceHotkeySet).toHaveBeenCalledWith("Control+Alt+V");
    });
    expect(await screen.findByText("⌃⌥V")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Clear voice shortcut" })).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: "Clear voice shortcut" }));
    await waitFor(() => expect(mockVoiceHotkeyClear).toHaveBeenCalledTimes(1));
  });

  it("keeps the voice row for a refusal that is a state, not absence", async () => {
    mockPosture.mockResolvedValue(false);
    mockVoiceAvailability.mockResolvedValue({ kind: "notAuthorized", message: "allow it" });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(VOICE_SHORTCUT_LABEL)).toBeInTheDocument();
  });

  // ── Capability gating (Story 13.7) ─────────────────────────────────────────
  it("desktop: renders the Shortcuts section, both background rows, and no reduced-platform disclosure", async () => {
    mockPosture.mockResolvedValue(false);
    // beforeEach already hydrated the desktop tier.
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByRole("button", { name: "Shortcuts" })).toBeVisible();
    showCategory("Notifications & dock");
    expect(await screen.findByRole("switch", { name: "Launch at login" })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Keep in menu bar" })).toBeInTheDocument();
    // No phone-tier Archive backup line on desktop.
    expect(screen.queryByText(/excluded from device backup/)).not.toBeInTheDocument();
    // Story 10.3's "Background & dock" section and its ⌘W/⌘Q copy stay exactly as-is.
    expect(screen.getByText("Background & dock")).toBeInTheDocument();
    expect(screen.getByText(/keeps keeper running in the background/)).toBeInTheDocument();
    // No iOS lifecycle-honesty copy on desktop (Story 14.2).
    expect(screen.queryByText(NO_BACKGROUND_SYNC_SENTENCE)).not.toBeInTheDocument();
    expect(screen.queryByText(BADGE_NOT_LIVE_SENTENCE)).not.toBeInTheDocument();
    // The push gateway is a phone's setting (98.1): no field on the Mac.
    expect(screen.queryByLabelText(PUSH_GATEWAY_LABEL)).not.toBeInTheDocument();
  });

  it("iOS: hides the Shortcuts section and the whole Background & dock section, and shows the Archive backup line", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    // The Archive backup-exclusion line renders (reduced platform, hydrated).
    expect(await screen.findByText(/excluded from device backup/)).toBeInTheDocument();
    // The gated surfaces are absent — no dead affordances.
    expect(screen.queryByText("Shortcuts")).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Launch at login" })).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Keep in menu bar" })).not.toBeInTheDocument();
    // The whole "Background & dock" section is gone on the phone tier (Story 14.2) —
    // no ⌘W-keeps-syncing background-delivery claim, no desktop Dock-badge control.
    expect(screen.queryByText("Background & dock")).not.toBeInTheDocument();
    expect(screen.queryByText(/keeps keeper running in the background/)).not.toBeInTheDocument();
    expect(screen.queryByRole("radiogroup", { name: "Dock badge mode" })).not.toBeInTheDocument();
    // The hidden rows never probe their desktop-only backends (no dead Unsupported IPC).
    expect(mockLaunchGet).not.toHaveBeenCalled();
    expect(mockMenuBarGet).not.toHaveBeenCalled();
  });

  it("iOS: the Notifications section shows the canonical only-while-open sentence and the badge note (Story 14.2)", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(NO_BACKGROUND_SYNC_SENTENCE)).toBeInTheDocument();
    expect(screen.getByText(BADGE_NOT_LIVE_SENTENCE)).toBeInTheDocument();
    // 98.1: the phone takes the push gateway's address here.
    expect(await screen.findByLabelText(PUSH_GATEWAY_LABEL)).toBeInTheDocument();
  });

  it("Android: push is Rust's UnifiedPush status and note, with no gateway field and no iPhone sentence (98.4)", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    vi.mocked(unifiedpushStatus).mockResolvedValueOnce({
      status: "Push reaches this tablet through ntfy.example.org.",
      note: "What push brings on this tablet.",
      offers: [],
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const push = await screen.findByRole("region", { name: UNIFIEDPUSH_LABEL });
    expect(push).toHaveTextContent("Push reaches this tablet through ntfy.example.org.");
    expect(push).toHaveTextContent("What push brings on this tablet.");
    expect(screen.queryByLabelText(PUSH_GATEWAY_LABEL)).not.toBeInTheDocument();
    expect(screen.queryByText(NO_BACKGROUND_SYNC_SENTENCE)).not.toBeInTheDocument();
    // The badge note is about the app icon, on every reduced build.
    expect(screen.getByText(BADGE_NOT_LIVE_SENTENCE)).toBeInTheDocument();
  });

  it("Android: a distributor registers only once the person confirms it, by package (98.4, R98UP1-02)", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    const asking = {
      status: "Which distributor?",
      note: "What push brings on this tablet.",
      offers: [
        { package: "io.heckel.ntfy", confirm: "Use ntfy (io.heckel.ntfy) for push" },
        { package: "org.example.other", confirm: "Use Other (org.example.other) for push" },
      ],
    };
    vi.mocked(unifiedpushStatus).mockResolvedValueOnce(asking);
    vi.mocked(unifiedpushConfirm).mockResolvedValueOnce({
      status: "Waiting for ntfy.",
      note: asking.note,
      offers: [],
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const push = await screen.findByRole("region", { name: UNIFIEDPUSH_LABEL });
    expect(unifiedpushConfirm).not.toHaveBeenCalled();
    fireEvent.click(
      await screen.findByRole("button", { name: "Use ntfy (io.heckel.ntfy) for push" }),
    );

    await waitFor(() => expect(push).toHaveTextContent("Waiting for ntfy."));
    expect(unifiedpushConfirm).toHaveBeenCalledTimes(1);
    expect(unifiedpushConfirm).toHaveBeenCalledWith("io.heckel.ntfy");
    expect(screen.queryByRole("button", { name: /for push$/ })).not.toBeInTheDocument();
  });

  it("Android: push status is read again when keeper comes back to the front (98.4)", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    vi.mocked(unifiedpushStatus)
      .mockResolvedValueOnce({ status: "Waiting.", note: "Note.", offers: [] })
      .mockResolvedValueOnce({ status: "Registered.", note: "Note.", offers: [] });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    const push = await screen.findByRole("region", { name: UNIFIEDPUSH_LABEL });
    expect(push).toHaveTextContent("Waiting.");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => expect(push).toHaveTextContent("Registered."));
  });

  // ── Story 14.3: iOS app-icon badge radio + permission-denied surface ─────────
  it("iOS: renders the App icon badge mode radio in the Notifications section (Story 14.3)", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    expect(
      await screen.findByRole("radiogroup", { name: "App icon badge mode" }),
    ).toBeInTheDocument();
  });

  it("iOS: permission denied shows the inline state and Open-Settings calls iosOpenAppSettings (Story 14.3)", async () => {
    mockPosture.mockResolvedValue(false);
    mockPermissionState.mockResolvedValue("denied");
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    // The fixed permission-denied sentence and the badge-needs-permission note render.
    expect(
      await screen.findByText("Notifications are off for keeper in iOS Settings."),
    ).toBeInTheDocument();
    expect(screen.getByText(/app icon badge needs the same permission/i)).toBeInTheDocument();

    // Tapping Open Settings routes through the Rust deep link (no re-prompt).
    fireEvent.click(screen.getByRole("button", { name: "Open Settings" }));
    expect(mockOpenAppSettings).toHaveBeenCalledTimes(1);
  });

  it("iOS: granted permission hides the inline permission state (Story 14.3)", async () => {
    mockPosture.mockResolvedValue(false);
    mockPermissionState.mockResolvedValue("granted");
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    // Wait for the badge radio to confirm the reduced-tier section has resolved.
    await screen.findByRole("radiogroup", { name: "App icon badge mode" });
    expect(
      screen.queryByText("Notifications are off for keeper in iOS Settings."),
    ).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open Settings" })).not.toBeInTheDocument();
  });

  it("iOS: unknown permission hides the inline permission state (Story 14.3)", async () => {
    mockPosture.mockResolvedValue(false);
    mockPermissionState.mockResolvedValue("unknown");
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    await screen.findByRole("radiogroup", { name: "App icon badge mode" });
    expect(
      screen.queryByText("Notifications are off for keeper in iOS Settings."),
    ).not.toBeInTheDocument();
  });

  it("desktop: shows neither the App icon badge radio nor the permission state (Story 14.3)", async () => {
    mockPosture.mockResolvedValue(false);
    // beforeEach hydrated the desktop tier.
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Notifications & dock");

    // The desktop Dock badge radio (Background & dock) is present, but not the iOS one.
    await screen.findByRole("radiogroup", { name: "Dock badge mode" });
    expect(
      screen.queryByRole("radiogroup", { name: "App icon badge mode" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText("Notifications are off for keeper in iOS Settings."),
    ).not.toBeInTheDocument();
    // No permission probe on desktop (reduced-tier only).
    expect(mockPermissionState).not.toHaveBeenCalled();
  });

  it("pre-hydration: hides the desktop-only surfaces by the safe default but does NOT flash the Archive backup line", async () => {
    mockPosture.mockResolvedValue(false);
    // All-false default AND not hydrated.
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    await screen.findByText(STORAGE_HONESTY_SENTENCE);
    // Desktop-only surfaces hidden by the safe default…
    expect(screen.queryByText("Shortcuts")).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Launch at login" })).not.toBeInTheDocument();
    // …but the iOS-only disclosure must NOT flash before the mirror resolves.
    expect(screen.queryByText(/excluded from device backup/)).not.toBeInTheDocument();
  });

  // ── Recording section (Story 16.3) ─────────────────────────────────────────
  it("shows the Recording section only when the recording capability is on", async () => {
    mockPosture.mockResolvedValue(false);
    // beforeEach hydrated the desktop tier with recording: false → section absent.
    render(<SettingsDialog open onOpenChange={() => {}} />);
    await screen.findByText(STORAGE_HONESTY_SENTENCE);
    expect(screen.queryByText("Recording")).not.toBeInTheDocument();
    expect(screen.queryByText(/Screen recording saves to a folder/)).not.toBeInTheDocument();
  });

  it("renders the Recording section with honest local-only copy when recording is on", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, recording: true });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText("Recording")).toBeInTheDocument();
    // Honest local-only framing (19.5 copy: the folder is user-visible now) —
    // nothing uploads. Both the section line and the Destination chooser's own
    // disclosure carry the no-upload sentence.
    expect(screen.getByText(/Screen recording saves to the folder below/)).toBeInTheDocument();
    expect(screen.getAllByText(/Nothing uploads/).length).toBeGreaterThanOrEqual(1);
    // The Destination + Advanced controls are mounted in the section (19.5).
    expect(screen.getByTestId("recording-destination-path")).toHaveTextContent(
      "/Users/alice/Movies/keeper",
    );
    expect(screen.getByTestId("recording-advanced-toggle")).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });

  // ── Sync section (Epic 29, Story 29.4) ─────────────────────────────────────
  it("does not render the Sync section at all when the sync capability is off", async () => {
    mockPosture.mockResolvedValue(false);
    // beforeEach hydrated the desktop tier with sync: false — a machine with no
    // usable git gets no sync UI, not a disabled one.
    render(<SettingsDialog open onOpenChange={() => {}} />);
    await screen.findByText(STORAGE_HONESTY_SENTENCE);

    expect(screen.queryByText(SYNC_SECTION_TITLE)).not.toBeInTheDocument();
    expect(screen.queryByText(SYNC_SECTION_SENTENCE)).not.toBeInTheDocument();
    expect(mockSyncProfiles).not.toHaveBeenCalled();
  });

  it("renders the Sync section when the sync capability is on", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, sync: true });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(SYNC_SECTION_TITLE)).toBeInTheDocument();
    expect(screen.getByText(SYNC_SECTION_SENTENCE)).toBeInTheDocument();
    await waitFor(() => expect(mockSyncProfiles).toHaveBeenCalled());
  });

  it.each([
    "save",
    "reset",
  ] as const)("refreshes the authoritative commit label after %s without reopening Settings", async (operation) => {
    const original = {
      name: "iPhone",
      source: "system",
      system: "iPhone",
      sentence: "System.",
    } as const;
    const changed = {
      name: "kalypso",
      source: "you",
      system: "iPhone",
      sentence: "Override.",
    } as const;
    vi.mocked(deviceNameGet).mockResolvedValueOnce(operation === "save" ? original : changed);
    vi.mocked(deviceNameSet).mockResolvedValueOnce(changed);
    vi.mocked(deviceNameReset).mockResolvedValueOnce(original);
    // A distinct answer proves we re-read native state rather than copying the name field.
    vi.mocked(syncDevice)
      .mockReset()
      .mockResolvedValue({ id: "01DEVICE", label: "iPhone" })
      .mockResolvedValueOnce({ id: "01DEVICE", label: "old-native-label" })
      .mockResolvedValueOnce({ id: "01DEVICE", label: "new-native-label" });
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, sync: true });
    render(<SettingsDialog open onOpenChange={() => {}} />);
    showCategory("Account & device");
    expect(await screen.findByText("old-native-label")).toBeInTheDocument();
    const input = await screen.findByRole("textbox", { name: DEVICE_NAME_TITLE });
    if (operation === "save") {
      fireEvent.change(input, { target: { value: "kalypso" } });
    }
    fireEvent.click(
      screen.getByRole("button", {
        name: operation === "save" ? DEVICE_NAME_SAVE : DEVICE_NAME_RESET,
      }),
    );
    expect(await screen.findByText("new-native-label")).toBeInTheDocument();
    expect(screen.queryByText("old-native-label")).toBeNull();
  });

  it("shows the old agent rooms the accounts are still in, on every tier, and leaves them (108.2)", async () => {
    vi.mocked(oldAgentRoomsGet).mockResolvedValueOnce({ remaining: 2, left: 0, failure: null });
    vi.mocked(oldAgentRoomsLeave).mockResolvedValueOnce({ remaining: 0, left: 2, failure: null });
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(oldAgentRoomsSentence(2))).toBeInTheDocument();
    showCategory("Agents & voice");
    fireEvent.click(screen.getByRole("button", { name: OLD_AGENT_ROOMS_LEAVE }));
    expect(await screen.findByText(oldAgentRoomsLeftSentence(2))).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: OLD_AGENT_ROOMS_LEAVE })).toBeNull();
  });
});

/**
 * The placement, which is the whole decision in DW-122 and the one thing a unit
 * test of the component in isolation cannot check.
 *
 * `capabilities.sync` IS "a usable git was found", so the Sync section is absent
 * on exactly the machines the report exists for. Putting the report inside that
 * section would make it unreachable precisely when it is the only thing worth
 * reading, and nothing else in this suite would notice.
 *
 * A sibling of `describe("SettingsDialog")` rather than a case inside it,
 * because it asserts what that describe's own tests take for granted. That is
 * why the mock and store hooks above are file-scoped: this block inherits the
 * same baseline every other test gets, and its `beforeEach` below overrides one
 * pinned value rather than depending on which value happened to survive.
 */
describe("SettingsDialog git report placement", () => {
  beforeEach(() => {
    // Overrides the file-scoped `unsupported`, which renders nothing: a report
    // that renders nothing cannot demonstrate where it renders.
    mockGitStatus.mockResolvedValue({
      state: "tooOld",
      summary: null,
      problem: "/usr/local/bin/git is 2.23, below the 2.42 floor",
      engine: "git",
      configuredPath: null,
    });
  });

  it("renders the git report with the sync capability OFF, where the Sync section is not", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(SYNC_GIT_TITLE)).toBeInTheDocument();
    expect(
      screen.getByText("/usr/local/bin/git is 2.23, below the 2.42 floor"),
    ).toBeInTheDocument();
    // The section it explains the absence of is genuinely absent.
    expect(screen.queryByText(SYNC_SECTION_TITLE)).not.toBeInTheDocument();
  });

  it("renders it with the capability ON too, so a pinned path can still be cleared", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot({ ...DESKTOP_CAPABILITIES, sync: true });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(SYNC_GIT_TITLE)).toBeInTheDocument();
    expect(screen.getByText(SYNC_SECTION_TITLE)).toBeInTheDocument();
  });
});

/**
 * Settings is the only door a person reaches the quick-capture settings
 * through, so the section's own suite proves what it does and this proves it is
 * there at all (Story 45.16, FR-193).
 */
describe("SettingsDialog quick capture", () => {
  afterEach(() => {
    resetNotesVaultsStoreForTest();
  });

  it("renders the section once the vault mirror has one", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    notesVaultsStore.setState({
      vaults: [
        {
          id: "v1",
          profileId: "v1",
          name: "Second Brain",
          subfolder: "notes",
          spacesSubfolder: "spaces",
          root: "/Users/t/Sync/notes",
          indexed: true,
          noteCount: 3,
          unreadCount: 0,
          captureTemplate: null,
          captureTag: null,
          cadence: { commitIdleMs: 2000, pushIntervalMs: 30000, pushOnBlur: true },
        },
      ],
      activeVaultId: "v1",
      hydrated: true,
    });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(await screen.findByText(CAPTURE_SECTION_TITLE)).toBeInTheDocument();
    expect(screen.getByLabelText("Tag every capture with")).toBeInTheDocument();
  });

  /** No vault, nothing to configure — absent, never a dead affordance. */
  it("renders no section at all when no folder is flagged as a vault", async () => {
    mockPosture.mockResolvedValue(false);
    capabilitiesStore.getState().applySnapshot(DESKTOP_CAPABILITIES);
    notesVaultsStore.setState({ vaults: [], activeVaultId: null, hydrated: true });
    render(<SettingsDialog open onOpenChange={() => {}} />);

    await screen.findByText(STORAGE_HONESTY_SENTENCE);
    expect(screen.queryByText(CAPTURE_SECTION_TITLE)).not.toBeInTheDocument();
  });
});

/**
 * What still opens Settings at a section names it (Story 102.8): the dialog
 * opens on that section's category, not on the category list.
 */
describe("SettingsDialog deep links", () => {
  afterEach(() => {
    settingsUiStore.setState({ reveal: null });
  });

  it("opens on the named section's category", async () => {
    mockPosture.mockResolvedValue(false);
    accountsStore.getState().hydrateAll([account("alice")]);
    encryptionStatusStore.getState().setStatus("alice", "unverified");
    settingsUiStore.getState().revealSection("encryption");
    render(<SettingsDialog open onOpenChange={() => {}} />);

    expect(screen.getByRole("button", { name: "Verify" })).toBeVisible();
    expect(screen.getByRole("heading", { name: "Account & device" })).toBeVisible();
    expect(screen.queryByRole("navigation", { name: SETTINGS_CATEGORIES_LABEL })).toBeNull();
  });
});
