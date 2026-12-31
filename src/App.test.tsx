import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AccountVm,
  DiskEncryptionNoticeVm,
  HomeVm,
  HqStatusVm,
  ShellRegistryVm,
  StartView,
} from "@/lib/ipc/client";

// Mount `App` runs `useSessionRestore`; override just `sessionRestore` with a
// never-resolving stub so the boot hook never mutates the store (each test drives
// the gate directly). Every other wrapper (e.g. the shell's connection-status
// subscribe) keeps its real implementation.
const mockEncryptionPosture = vi.hoisted(() => vi.fn());
// The tray's open-note bridge (Story 44.6). Mocked here so the App suite can
// assert that mounting the app SUBSCRIBES to it — the hook's own suite renders
// the hook directly and therefore cannot tell a mounted listener from an
// unmounted one, which is precisely how `listenNotesOpenNote` came to be
// declared and called from nowhere for two epics.
const mockListenNotesOpenNote = vi.hoisted(() => vi.fn(async () => () => {}));
// The capability handshake (Story 12.2). Pending by default so every test
// above the no-account path sees the safe default; that path resolves a phone.
// The executor form, not `Promise.withResolvers`: the project compiles
// against `lib: ES2020`, where that constructor method does not exist.
const mockCapabilities = vi.hoisted(() => vi.fn(() => new Promise(() => {})));
// The persisted "don't open setup when keeper starts" answer (spec *Skipping
// setup can stick*). Pending is never the default here: every test above the
// first-run path needs a resolved answer, since the boot decision waits for it.
const mockFirstRunSetupDone = vi.hoisted(() => vi.fn<() => Promise<boolean>>());
// Agent surfaces' watch through the Core API (E03.1b, KD/AD-2). Pending: the app mirror starts and
// nothing arrives.
// This device's home. Pending: `src/test/setup.ts` settles it with none, and the
// tests of the wait drive it themselves.
const mockHomeSubscribe = vi.hoisted(() =>
  vi.fn<(onVm: (vm: HomeVm) => void) => Promise<string>>(() => new Promise(() => {})),
);
const mockCoreWatch = vi.hoisted(() =>
  vi.fn((..._args: unknown[]) => new Promise<number>(() => {})),
);
// The agents server's status: `offer` names the server of a pairing link that waits.
const mockHqStatusSubscribe = vi.hoisted(() => vi.fn());
const mockStartViewGet = vi.hoisted(() => vi.fn<() => Promise<StartView>>(async () => "journey"));
const mockWindowFullscreenGet = vi.hoisted(() => vi.fn(async () => false));
const mockLockStateGet = vi.hoisted(() =>
  vi.fn(async () => ({
    locked: false,
    reason: null as "started_locked" | "idle" | "manual" | null,
    unlockAvailable: false,
  })),
);
const mockLockWindowUnlock = vi.hoisted(() =>
  vi.fn(async () => ({
    unlocked: false,
    message: "System unlock is not enabled in this build." as string | null,
  })),
);
const mockListenWindowLockChanged = vi.hoisted(() => vi.fn(async () => () => {}));
const mockDiskEncryptionSubscribe = vi.hoisted(() =>
  vi.fn<(onNotice: (notice: DiskEncryptionNoticeVm | null) => void) => Promise<string>>(
    () => new Promise(() => {}),
  ),
);
const mockDiskEncryptionUnsubscribe = vi.hoisted(() => vi.fn(async () => {}));

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  const pending = () => new Promise(() => {});
  return {
    ...actual,
    // Never-resolving stubs so the boot hook and shell subscribes never mutate a
    // store or reject (each test drives the gate directly).
    sessionRestore: pending,
    subscribeInbox: pending,
    unsubscribeInbox: () => Promise.resolve(),
    subscribeConnectionStatus: pending,
    unsubscribeConnectionStatus: () => Promise.resolve(),
    // Drives the first-run at-rest-encryption gate (Story 2.6); each test sets
    // the resolved value. Defaults to "chosen off" so unrelated tests see login.
    encryptionPosture: mockEncryptionPosture,
    setEncryptionPosture: vi.fn(async () => {}),
    listenNotesOpenNote: mockListenNotesOpenNote,
    capabilities: mockCapabilities,
    telemetryStudyStop: vi.fn(async () => {}),
    firstRunSetupDone: mockFirstRunSetupDone,
    firstRunSetupSkippedSet: vi.fn(async () => {}),
    listenHqPairOffer: vi.fn(async () => () => {}),
    hqStatusSubscribe: mockHqStatusSubscribe,
    hqStatusUnsubscribe: vi.fn(async () => {}),
    hqPairOfferAccept: vi.fn(async () => ({ ...NO_SERVER, phase: "paired" })),
    hqPairOfferDismiss: vi.fn(async () => {}),
    coreWatch: mockCoreWatch,
    homeSubscribe: mockHomeSubscribe,
    uiStartViewGet: mockStartViewGet,
    windowFullscreenGet: mockWindowFullscreenGet,
    lockStateGet: mockLockStateGet,
    lockWindowUnlock: mockLockWindowUnlock,
    listenWindowLockChanged: mockListenWindowLockChanged,
    diskEncryptionSubscribe: mockDiskEncryptionSubscribe,
    diskEncryptionUnsubscribe: mockDiskEncryptionUnsubscribe,
  };
});

import { CHOICE_TITLE } from "@/components/settings/at-rest-encryption-choice";
import { JOURNEY_LOADING_SENTENCE } from "@/lib/contributions/journey-view";
import { firstRunSetupSkippedSet } from "@/lib/ipc/client";
import { openedLinkStore, openLinkTarget } from "@/lib/links/open-link";
import { readersStore } from "@/lib/people/readers";
import { resetA2uiAppForTest } from "@/lib/stores/a2ui-app";
import { accountStore } from "@/lib/stores/account";
import { accountsStore } from "@/lib/stores/accounts";
import { addAccountStore } from "@/lib/stores/add-account";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetDiskEncryptionNoticeForTest } from "@/lib/stores/disk-encryption-notice";
import { homeStore } from "@/lib/stores/home";
import { hqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { LONG_WAIT_MS, MAP_COMES_MS, sideMenuStore } from "@/lib/stores/side-menu";
import { wizardStore } from "@/lib/stores/wizard";
import { homeVm } from "@/test/home-vm";
import App from "./App";

const account: AccountVm = {
  accountId: "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  userId: "@alice:example.org",
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
};

const originalMatchMedia = window.matchMedia;

const NO_SERVER: HqStatusVm = {
  server: null,
  phase: "noServer",
  sentence: "No server is set. What you write to your agents waits on this device.",
  device: null,
  databases: [],
  waitingHere: 0,
  devices: [],
  offer: null,
  signIn: { state: "unavailable", sentence: null, namePending: false },
};

/** What the agents server's status says when it is first asked. */
function hqOffers(offer: string | null) {
  mockHqStatusSubscribe.mockReset();
  mockHqStatusSubscribe.mockImplementation(async (heard: (status: HqStatusVm) => void) => {
    heard({ ...NO_SERVER, offer });
    return "hq-status";
  });
}

describe("App", () => {
  beforeEach(() => {
    delete window.__KEEPER_WINDOW_LOCKED__;
    mockLockStateGet.mockReset();
    mockLockStateGet.mockResolvedValue({ locked: false, reason: null, unlockAvailable: false });
    mockLockWindowUnlock.mockReset();
    mockLockWindowUnlock.mockResolvedValue({
      unlocked: false,
      message: "System unlock is not enabled in this build.",
    });
    mockListenWindowLockChanged.mockReset();
    mockListenWindowLockChanged.mockResolvedValue(() => {});
    mockDiskEncryptionSubscribe.mockReset().mockImplementation(() => new Promise(() => {}));
    mockDiskEncryptionUnsubscribe.mockReset().mockResolvedValue(undefined);
    resetDiskEncryptionNoticeForTest();
    accountsStore.getState().clear();
    accountsStore.setState({ hydrated: false });
    hqPairOfferStore.getState().close();
    wizardStore.setState({ active: false, dismissed: false, step: "welcome", accountId: null });
    // Default: posture chosen (off) so the login screen shows past the gate.
    mockEncryptionPosture.mockReset();
    mockEncryptionPosture.mockResolvedValue(false);
    mockListenNotesOpenNote.mockClear();
    mockCapabilities.mockReset();
    mockCapabilities.mockImplementation(() => new Promise(() => {}));
    mockFirstRunSetupDone.mockReset();
    // Default: nobody has silenced setup, so first run still opens the wizard.
    mockFirstRunSetupDone.mockResolvedValue(false);
    hqOffers(null);
    hqPairOfferStore.getState().close();
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
    primaryViewStore.getState().setView("inbox");
    leadingDrawerStore.getState().close();
    // The shell is told by its menu here.
    sideMenuStore.setState({ shown: true });
  });

  afterEach(() => {
    delete window.__KEEPER_WINDOW_LOCKED__;
    resetDiskEncryptionNoticeForTest();
    accountsStore.getState().clear();
    accountsStore.setState({ hydrated: false });
    hqPairOfferStore.getState().close();
    wizardStore.setState({ active: false, dismissed: false, step: "welcome", accountId: null });
    window.matchMedia = originalMatchMedia;
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
    primaryViewStore.getState().setView("inbox");
  });

  it("renders a splash while the boot restore is in flight (not hydrated)", () => {
    render(<App />);
    expect(screen.getByRole("status", { name: "Loading keeper" })).toBeInTheDocument();
    // Neither the login screen nor the shell shows behind the splash.
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
  });

  it("auto-starts the first-run wizard (not the bare login screen) when hydrated, unauthenticated, and the posture is chosen", async () => {
    // First run (zero accounts, posture resolved) now opens the wizard full-frame
    // in place of the bare login screen (Story 6.8). The login screen still lives
    // *inside* the wizard's Add-Account step, but the frame is the wizard.
    mockEncryptionPosture.mockResolvedValue(false);
    accountsStore.getState().markHydrated();
    render(<App />);
    expect(await screen.findByRole("region", { name: "First-run setup" })).toBeInTheDocument();
    expect(screen.queryByText(CHOICE_TITLE)).not.toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
  });

  it("renders the first-run encryption choice when the posture is unchosen (null)", async () => {
    mockEncryptionPosture.mockResolvedValue(null);
    accountsStore.getState().markHydrated();
    render(<App />);
    expect(await screen.findByText(CHOICE_TITLE)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
  });

  it("renders the app shell landmarks once hydrated with an account set", async () => {
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    render(<App />);
    expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(await screen.findByRole("main", {}, { timeout: 3_000 })).toBeInTheDocument();
    // The room-list subscribe has not delivered a batch yet, so the chat list
    // sits in its loading state.
    expect(screen.getByLabelText("Loading conversations")).toBeInTheDocument();
  });

  // --- The first home (makidrive home, E01-REQ-04) ------------------------

  describe("before the first home", () => {
    beforeEach(() => {
      vi.useFakeTimers();
      homeStore.getState().reset();
      mockHomeSubscribe.mockReset().mockReturnValue(new Promise(() => {}));
      accountsStore.getState().addAccount(account);
      accountsStore.getState().markHydrated();
    });
    afterEach(() => {
      vi.useRealTimers();
    });
    const splash = () => screen.queryByRole("status", { name: "Loading keeper" });
    const nav = () => screen.queryByRole("navigation", { name: "Views" });

    it("holds the splash, so a hidden view is never drawn", async () => {
      render(<App />);
      await act(async () => vi.advanceTimersByTime(2_900));
      expect(splash()).toBeInTheDocument();
      expect(nav()).toBeNull();
      const send = mockHomeSubscribe.mock.calls[0]?.[0];
      act(() => send?.(homeVm({ hiddenViews: ["bridges"] })));
      expect(splash()).toBeNull();
      expect(nav()).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Home" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Bridges" })).toBeNull();
    });

    it("opens without one that never comes, and applies one that comes late", async () => {
      render(<App />);
      await act(async () => vi.advanceTimersByTime(3_000));
      expect(splash()).toBeNull();
      expect(screen.getByRole("button", { name: "Bridges" })).toBeInTheDocument();
      const send = mockHomeSubscribe.mock.calls[0]?.[0];
      act(() => send?.(homeVm({ hiddenViews: ["bridges"] })));
      expect(screen.queryByRole("button", { name: "Bridges" })).toBeNull();
    });

    it("opens at once when the stream is refused", async () => {
      mockHomeSubscribe.mockRejectedValue(new Error("Command home_subscribe not found"));
      render(<App />);
      await act(async () => {});
      expect(nav()).toBeInTheDocument();
    });
  });

  // --- First-run wizard (Story 6.8) ---------------------------------------

  it("renders the wizard full-frame when it is active (takes precedence over the login gate)", () => {
    wizardStore.getState().start();
    accountsStore.getState().markHydrated();
    render(<App />);
    expect(screen.getByRole("region", { name: "First-run setup" })).toBeInTheDocument();
    // The bare login screen is NOT shown behind the wizard.
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
  });

  it("auto-starts the wizard once on first run (hydrated, zero accounts, posture resolved)", async () => {
    mockEncryptionPosture.mockResolvedValue(false);
    accountsStore.getState().markHydrated();
    render(<App />);
    // Posture resolves async → the boot effect starts the wizard.
    await waitFor(() => expect(wizardStore.getState().active).toBe(true));
    expect(await screen.findByRole("region", { name: "First-run setup" })).toBeInTheDocument();
  });

  it("does NOT auto-start the wizard while the posture is still loading (undefined)", async () => {
    // A never-resolving posture keeps it undefined; the boot effect must not fire.
    mockEncryptionPosture.mockReturnValue(new Promise(() => {}));
    accountsStore.getState().markHydrated();
    render(<App />);
    // Give the effects a tick; the wizard stays inactive and the splash holds.
    await Promise.resolve();
    expect(wizardStore.getState().active).toBe(false);
  });

  it("renders the empty-inbox shell (not the login screen) when the wizard is dismissed with zero accounts", async () => {
    mockEncryptionPosture.mockResolvedValue(false);
    accountsStore.getState().markHydrated();
    render(<App />);
    // First run auto-starts the wizard; the boot decision is now locked out.
    await waitFor(() => expect(wizardStore.getState().active).toBe(true));
    // Skipping with zero accounts finishes it as dismissed → App lands in the shell,
    // NOT the bare login screen.
    wizardStore.getState().finish();
    expect(wizardStore.getState().dismissed).toBe(true);
    expect(await screen.findByRole("main")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
  });

  /**
   * Spec *Skipping setup can stick*: the dismissal used to live only in this
   * webview's memory, so an install with no Account met onboarding on every
   * relaunch — and an update is a relaunch, which is how the field report came
   * in. A stored answer now decides the boot, and it has to land where the skip
   * that wrote it landed: the shell, not the bare login screen.
   */
  it("does NOT open setup at startup once the device answered that it should not", async () => {
    mockEncryptionPosture.mockResolvedValue(false);
    mockFirstRunSetupDone.mockResolvedValue(true);
    accountsStore.getState().markHydrated();
    render(<App />);

    expect(await screen.findByRole("main")).toBeInTheDocument();
    expect(wizardStore.getState().active).toBe(false);
    expect(screen.queryByRole("region", { name: "First-run setup" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
  });

  describe("a link to a view while setup is open", () => {
    const shelf = { kind: "view", view: "keeperbook" } as const;
    beforeEach(() => openedLinkStore.setState({ latest: null, count: 0, held: null }));

    async function openSetup() {
      mockEncryptionPosture.mockResolvedValue(false);
      accountsStore.getState().markHydrated();
      render(<App />);
      await waitFor(() => expect(wizardStore.getState().active).toBe(true));
    }

    it("opens the view once this device is set up", async () => {
      await openSetup();
      // The person signed in to their organisation in the setup, and pressed the Keeperbook icon.
      act(() => wizardStore.getState().goTo("orgAccount"));
      mockFirstRunSetupDone.mockResolvedValue(true);
      act(() => void openLinkTarget(shelf));
      await waitFor(() => expect(wizardStore.getState().active).toBe(false));
      expect(await screen.findByRole("main")).toBeInTheDocument();
    });

    it("leaves the setup of a device that holds nothing yet", async () => {
      await openSetup();
      const asked = mockFirstRunSetupDone.mock.calls.length;
      act(() => void openLinkTarget(shelf));
      await waitFor(() => expect(mockFirstRunSetupDone.mock.calls.length).toBe(asked + 1));
      await act(async () => {});
      expect(wizardStore.getState().active).toBe(true);
    });

    it("does not take a person out of connecting their bridges", async () => {
      await openSetup();
      act(() => wizardStore.getState().goTo("discovery"));
      mockFirstRunSetupDone.mockResolvedValue(true);
      act(() => void openLinkTarget(shelf));
      await act(async () => {});
      expect(wizardStore.getState().active).toBe(true);
    });
  });

  describe("a pairing link that started keeper", () => {
    const setup = () => screen.queryByRole("region", { name: "First-run setup" });
    beforeEach(() => {
      hqPairOfferStore.getState().close();
      settingsUiStore.getState().clearReveal();
      mockEncryptionPosture.mockResolvedValue(false);
      hqOffers("https://hq.example.org");
    });

    function start() {
      accountsStore.getState().markHydrated();
      return render(<App />).unmount;
    }

    async function expectTheQuestion() {
      const dialog = await screen.findByRole("dialog", { name: "Pair this device" });
      expect(dialog).toHaveTextContent("https://hq.example.org");
      expect(within(dialog).getByRole("button", { name: "Pair this device" })).toBeInTheDocument();
      // E01-REQ-12: pairing opens as a dialog over whatever is on screen without switching to Settings.
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(setup()).toBeNull();
      return dialog;
    }

    it("ends at its question once this device is set up", async () => {
      mockFirstRunSetupDone.mockResolvedValue(true);
      start();
      await expectTheQuestion();
    });

    it("ends at its question before the setup, which it does not count as done", async () => {
      start();
      await expectTheQuestion();
      expect(firstRunSetupSkippedSet).not.toHaveBeenCalled();
    });

    it("opens over the encryption choice, and the setup does not cover the shell after", async () => {
      mockEncryptionPosture.mockResolvedValue(null);
      accountsStore.getState().markHydrated();
      render(<App />);
      expect(await screen.findByText(CHOICE_TITLE)).toBeInTheDocument();
      const dialog = await expectTheQuestion();
      fireEvent.click(within(dialog).getByRole("button", { name: "Not now" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      fireEvent.click(screen.getByRole("button", { name: "Continue" }));
      expect(await screen.findByRole("main")).toBeInTheDocument();
      expect(setup()).toBeNull();
    });

    it("is not asked about again after a no and a restart: the setup is back", async () => {
      const close = start();
      const dialog = await expectTheQuestion();
      fireEvent.click(within(dialog).getByRole("button", { name: "Not now" }));
      await waitFor(() => expect(hqPairOfferStore.getState().open).toBe(false));
      close();
      // Rust forgot the link with the "Not now", and holds it in memory alone.
      hqOffers(null);
      primaryViewStore.getState().setView("inbox");
      wizardStore.setState({ active: false, dismissed: false, step: "welcome", accountId: null });
      render(<App />);
      await waitFor(() => expect(setup()).toBeInTheDocument());
      expect(primaryViewStore.getState().view).toBe("inbox");
    });
  });

  it("says of the form that adds an account that it covers what lies over the shell (D-120)", async () => {
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    render(<App />);
    await screen.findByRole("main");
    act(() => addAccountStore.setState({ open: true }));
    const over = await screen.findByRole("dialog", { name: "Add account" });
    expect(over).toHaveAttribute("data-over-view");
    act(() => addAccountStore.setState({ open: false }));
    expect(screen.queryByRole("dialog", { name: "Add account" })).toBeNull();
  });

  it("renders the shell on a suppressed boot even if nothing records the dismissal", async () => {
    // The landing must be decided in render, not by the effect that calls
    // `finish()`: an effect commits after a paint, and the frame in between
    // would be the login screen the stored answer exists to avoid. Neutering
    // `finish` is how this test can tell the two apart.
    mockEncryptionPosture.mockResolvedValue(false);
    mockFirstRunSetupDone.mockResolvedValue(true);
    const realFinish = wizardStore.getState().finish;
    wizardStore.setState({ finish: () => {} });
    try {
      accountsStore.getState().markHydrated();
      render(<App />);

      expect(await screen.findByRole("main")).toBeInTheDocument();
      expect(wizardStore.getState().dismissed).toBe(false);
      expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    } finally {
      wizardStore.setState({ finish: realFinish });
    }
  });

  it("treats an unreadable answer as an answer, without waiting out the deadline", async () => {
    // A refusal is information: onboarding must open at once, not after the
    // deadline that exists for reads which never answer at all. Fake timers that
    // are never advanced are what tells those two apart.
    vi.useFakeTimers();
    try {
      mockEncryptionPosture.mockResolvedValue(false);
      mockFirstRunSetupDone.mockRejectedValue(new Error("settings unreadable"));
      accountsStore.getState().markHydrated();
      render(<App />);
      await act(async () => {});

      expect(wizardStore.getState().active).toBe(true);
      expect(screen.getByRole("region", { name: "First-run setup" })).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a sign-out while the POSTURE answer is still in flight does not open setup", async () => {
    // The same claim as the test below, over the other of the two boot reads —
    // and the one that was broken until Epic 72. The latch used to wait for
    // hydration AND a chosen posture, then read `hasAccount`; a sign-out inside
    // the posture window therefore latched "this was a first run" and started
    // full-frame onboarding over somebody who had just signed out. It flaked at
    // 2-in-8 in the test above, depending on whether the posture promise
    // happened to resolve before the removal; here the ordering is the fixture,
    // so the assertion is a fact rather than a coin toss.
    let posture: (value: boolean | null) => void = () => {};
    mockEncryptionPosture.mockReturnValue(
      new Promise<boolean | null>((resolve) => {
        posture = resolve;
      }),
    );
    mockFirstRunSetupDone.mockResolvedValue(false);
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    const { rerender } = render(<App />);
    expect(await screen.findByRole("main")).toBeInTheDocument();

    accountsStore.getState().removeAccount(account.accountId);
    rerender(<App />);
    await act(async () => {
      posture(false);
    });

    expect(wizardStore.getState().active).toBe(false);
    expect(screen.queryByRole("region", { name: "First-run setup" })).not.toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Sign in" })).toBeInTheDocument();
  });

  it("a sign-out while the stored answer is still in flight does not open setup", async () => {
    // The boot decision now waits on a second IPC answer, and `hasAccount` can
    // change inside that window. What the boot WAS is latched when the boot
    // state resolves, so a sign-out of the last Account cannot be mistaken for a
    // first run and throw somebody into full-frame onboarding.
    let answer: (value: boolean) => void = () => {};
    mockEncryptionPosture.mockResolvedValue(false);
    mockFirstRunSetupDone.mockReturnValue(
      new Promise<boolean>((resolve) => {
        answer = resolve;
      }),
    );
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    const { rerender } = render(<App />);
    expect(await screen.findByRole("main")).toBeInTheDocument();

    accountsStore.getState().removeAccount(account.accountId);
    rerender(<App />);
    await act(async () => {
      answer(false);
    });

    expect(wizardStore.getState().active).toBe(false);
    expect(screen.queryByRole("region", { name: "First-run setup" })).not.toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Sign in" })).toBeInTheDocument();
  });

  it("gives up on an answer that never arrives and opens setup rather than the splash", async () => {
    // A `settings` read that hangs (a lock another process holds) used to leave
    // the whole app on an unlabelled splash with no way forward.
    vi.useFakeTimers();
    try {
      mockEncryptionPosture.mockResolvedValue(false);
      mockFirstRunSetupDone.mockReturnValue(new Promise(() => {}));
      accountsStore.getState().markHydrated();
      render(<App />);
      await act(async () => {});
      expect(screen.getByRole("status", { name: "Loading keeper" })).toBeInTheDocument();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(3_000);
      });
      expect(wizardStore.getState().active).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("holds the splash while the stored answer is still unread (no wizard, no login screen)", async () => {
    mockEncryptionPosture.mockResolvedValue(false);
    // Never resolves: the boot decision must wait rather than open a wizard the
    // answer is about to suppress.
    mockFirstRunSetupDone.mockReturnValue(new Promise(() => {}));
    accountsStore.getState().markHydrated();
    render(<App />);
    // Flush the resolved posture and every effect it wakes, so this asserts the
    // state after the boot decision had its chance — not merely before it.
    await act(async () => {});

    expect(screen.getByRole("status", { name: "Loading keeper" })).toBeInTheDocument();
    expect(wizardStore.getState().active).toBe(false);
    expect(screen.queryByRole("button", { name: "Sign in" })).not.toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
  });

  it("still renders the login screen after a sign-out of the last account (wizard does NOT auto-start)", async () => {
    mockEncryptionPosture.mockResolvedValue(false);
    // Boot WITH an account so the one-shot boot decision locks out (not first-run),
    // then sign that last account out — the wizard must not auto-start, and App
    // falls back to the bare login screen (not the dismissed empty-inbox shell).
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    const { rerender } = render(<App />);
    // Let the boot posture resolve and lock the first-run decision.
    await waitFor(() => expect(screen.getByRole("main")).toBeInTheDocument());

    accountsStore.getState().removeAccount(account.accountId);
    rerender(<App />);

    expect(await screen.findByRole("button", { name: "Sign in" })).toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
    expect(wizardStore.getState().active).toBe(false);
  });

  /**
   * Story 44.6, FR-160/FR-102. The tray creates a note, raises the window and
   * emits `keeper://notes-open-note`; if nothing in the webview subscribed, the
   * note exists and the user is never shown it. That is not a wrong behaviour
   * with a failing assertion somewhere — it is an ABSENT one, which is why it
   * survived two epics, and why the assertion has to live here rather than in
   * the hook's own suite: `renderHook(() => useNotesOpenNote())` proves the hook
   * works, never that anything mounts it.
   *
   * Asserted at the splash, before any account exists, because the tray is
   * meant to work whatever is on screen (FR-102).
   */
  it("subscribes to the tray's open-note bridge as soon as the app mounts", async () => {
    render(<App />);

    await waitFor(() => expect(mockListenNotesOpenNote).toHaveBeenCalledTimes(1));
  });

  it("subscribes to the startup disk-encryption notice without blocking the shell (E08-REQ-02)", async () => {
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    render(<App />);

    // Even while `mockDiskEncryptionSubscribe` never resolves, the shell renders immediately.
    expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(await screen.findByRole("main", {}, { timeout: 3_000 })).toBeInTheDocument();
    await waitFor(() => expect(mockDiskEncryptionSubscribe).toHaveBeenCalledTimes(1));
  });

  /**
   * E03.1b: agent surfaces are mirrored from the app root, wherever the person is, as soon as the
   * registry lists the `a2ui` kind (the setup's committed desktop registry does). Asserted here for
   * the same reason as the open-note bridge: the hook's own suite cannot tell that `App` mounts it.
   */
  it("subscribes to agent surfaces as soon as the app mounts", async () => {
    resetA2uiAppForTest();
    mockCoreWatch.mockClear();
    render(<App />);

    await waitFor(() => expect(mockCoreWatch).toHaveBeenCalledTimes(1));
    expect(mockCoreWatch.mock.calls[0]?.[0]).toBe("a2ui.state_watch");
    resetA2uiAppForTest();
  });

  it.each([
    ["beside the side menu", true],
    ["and without the side menu, as nobody has asked for it", false],
  ])("lands on the river on a first desktop start (C1-REQ-08, C1-REQ-10), %s", async (_, shown) => {
    sideMenuStore.setState({ shown });
    mockCapabilities.mockResolvedValue({ ...DEFAULT_CAPABILITIES, trayIcon: true });
    mockStartViewGet.mockResolvedValue("journey");
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    render(<App />);

    await waitFor(() => expect(primaryViewStore.getState().view).toBe("journey"));
    if (shown)
      expect(screen.getByRole("button", { name: "River" })).toHaveAttribute("aria-current", "page");
    else expect(screen.queryByRole("navigation", { name: "Views" })).toBeNull();
    expect(document.querySelector("[data-river-state]")).not.toBeNull();
  });

  describe("while the River has not joined the registry yet", () => {
    let whole: ShellRegistryVm;
    beforeEach(() => {
      whole = shellRegistryStore.getState().registry as ShellRegistryVm;
      // Rust's first answer, from before the drives are bound.
      shellRegistryStore
        .getState()
        .applyRegistry({ ...whole, views: whole.views.filter(({ id }) => id !== RIVER_VIEW) });
      sideMenuStore.setState({ shown: false, said: "" });
      mockCapabilities.mockResolvedValue({ ...DEFAULT_CAPABILITIES, trayIcon: true });
      mockStartViewGet.mockResolvedValue("journey");
      accountsStore.getState().addAccount(account);
      accountsStore.getState().markHydrated();
    });
    afterEach(() => {
      vi.useRealTimers();
      homeStore.getState().reset();
      act(() => shellRegistryStore.getState().applyRegistry(whole));
    });
    const opening = () => screen.queryByText(JOURNEY_LOADING_SENTENCE);
    const chats = () => screen.queryByLabelText("Loading conversations");
    const nav = () => screen.queryByRole("navigation", { name: "Views" });
    const joins = () => act(() => shellRegistryStore.getState().applyRegistry(whole));
    const answered = () => act(async () => {});

    it("says from the first moment what it opens, and draws no Chats on the way", async () => {
      const drawn: string[] = [];
      const watch = new MutationObserver(() => {
        if (chats() !== null) drawn.push("chats");
      });
      watch.observe(document.body, { childList: true, subtree: true });
      render(<App />);
      await waitFor(() => expect(opening()).toBeInTheDocument());
      expect(nav()).toBeNull();
      joins();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      await answered();
      watch.disconnect();
      expect(drawn).toEqual([]);
    });

    const keys = () => document.querySelector("[data-slot='menu-meanwhile']");
    /** What whoever hears the screen is told of the keys, of all that is told. */
    const told = () =>
      screen
        .getAllByRole("status")
        .map(({ textContent }) => textContent)
        .filter((text) => text === "⌘⇧B shows the menu");

    it("says after two seconds which keys show the menu, once, and moves nothing for it", async () => {
      vi.useFakeTimers();
      render(<App />);
      await answered();
      const sentence = opening();
      act(() => void vi.advanceTimersByTime(LONG_WAIT_MS - 1));
      expect(keys()).toBeNull();
      expect(told()).toEqual([]);
      act(() => void vi.advanceTimersByTime(1));
      expect(keys()).toHaveTextContent("⌘⇧B shows the menu");
      // It hangs under the sentence, which is the same one and in the same place.
      expect(opening()).toBe(sentence);
      expect(sentence).toContainElement(keys() as HTMLElement);
      expect(keys()).toHaveClass("absolute", "top-full");
      expect(keys()?.closest("[role=status], [aria-live]")).toBeNull();
      expect(told()).toHaveLength(1);
      // The River has joined, and its map is still loading: the line is drawn anew, and not said again.
      const voice = screen.getAllByRole("status").find((one) => one.textContent === told()[0]);
      const changes = vi.fn();
      const heard = new MutationObserver(changes);
      heard.observe(voice as HTMLElement, { childList: true, characterData: true, subtree: true });
      joins();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(voice).toBeInTheDocument();
      // A map that was loaded already has its bar by now, and there is nothing to say any more.
      if (voice?.textContent !== "") expect(heard.takeRecords()).toEqual([]);
      expect(changes).not.toHaveBeenCalled();
      heard.disconnect();
    });

    it("shows the menu by its chord at any moment of the wait, and goes on waiting beside it", async () => {
      vi.useFakeTimers();
      render(<App />);
      await answered();
      act(() => void vi.advanceTimersByTime(LONG_WAIT_MS));
      expect(keys()).not.toBeNull();
      fireEvent.keyDown(document.body, { key: "B", code: "KeyB", metaKey: true, shiftKey: true });
      expect(nav()).toBeInTheDocument();
      expect(opening()).toBeInTheDocument();
      expect(chats()).toBeNull();
      // What it said is done.
      expect(keys()).toBeNull();
      expect(told()).toEqual([]);
      joins();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(nav()).toBeInTheDocument();
    });

    it("draws neither Chats nor the menu before a River that joins after three seconds", async () => {
      vi.useFakeTimers();
      render(<App />);
      await answered();
      act(() => void vi.advanceTimersByTime(3_200));
      expect(opening()).toBeInTheDocument();
      expect([chats(), nav()]).toEqual([null, null]);
      joins();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(nav()).toBeNull();
    });

    it("shows Chats and the menu once the wait is over, and the River whenever it comes", async () => {
      vi.useFakeTimers();
      render(<App />);
      await answered();
      act(() => void vi.advanceTimersByTime(MAP_COMES_MS - 1));
      expect(opening()).toBeInTheDocument();
      expect(nav()).toBeNull();
      act(() => void vi.advanceTimersByTime(1));
      expect(opening()).toBeNull();
      expect(chats()).toBeInTheDocument();
      expect(nav()).toBeInTheDocument();
      joins();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(chats()).toBeNull();
    });

    it("says the keys to everybody also while it is not known yet what the device starts on", async () => {
      vi.useFakeTimers();
      mockStartViewGet.mockReturnValue(new Promise(() => {}));
      render(<App />);
      await answered();
      act(() => void vi.advanceTimersByTime(LONG_WAIT_MS));
      expect(keys()).toHaveTextContent("⌘⇧B shows the menu");
      expect(told()).toHaveLength(1);
      expect(opening()).toBeNull();
      expect(screen.queryByRole("region", { name: "River" })).toBeNull();
    });

    it("shows Chats at once to whoever asks for them meanwhile, and leaves them there", async () => {
      render(<App />);
      await waitFor(() => expect(opening()).toBeInTheDocument());
      act(() => primaryViewStore.getState().setView("inbox"));
      expect(opening()).toBeNull();
      expect(chats()).toBeInTheDocument();
      joins();
      await answered();
      expect(primaryViewStore.getState().view).toBe("inbox");
    });

    it("shows Chats at once to whoever starts there, and nothing before that is known", async () => {
      let answer: (view: StartView) => void = () => {};
      mockStartViewGet.mockReturnValue(new Promise((done) => (answer = done)));
      render(<App />);
      await waitFor(() => expect(document.querySelector("[data-river-state]")).not.toBeNull());
      expect(opening()).toBeNull();
      expect(chats()).toBeNull();
      await act(async () => answer("inbox"));
      expect(opening()).toBeNull();
      expect(chats()).toBeInTheDocument();
    });

    it("shows Chats at once where this device's home hides the River", async () => {
      render(<App />);
      await waitFor(() => expect(opening()).toBeInTheDocument());
      act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] })));
      expect(opening()).toBeNull();
      expect(chats()).toBeInTheDocument();
    });

    it("goes where a link or a notice leads meanwhile, and stays there", async () => {
      render(<App />);
      await waitFor(() => expect(opening()).toBeInTheDocument());
      act(() => primaryViewStore.getState().setView("settings"));
      expect(opening()).toBeNull();
      expect(await screen.findByRole("region", { name: "Settings" })).toBeInTheDocument();
      joins();
      await answered();
      expect(primaryViewStore.getState().view).toBe("settings");
    });
  });

  it("keeps closed-at-boot dialogs unmounted until opened and lazy-mounts them on demand", async () => {
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    render(<App />);

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    act(() => {
      accountStore.getState().openEntry();
    });
    expect(await screen.findByRole("dialog", { name: /keeper account/i })).toBeInTheDocument();
    act(() => {
      accountStore.getState().closeEntry();
    });

    act(() => {
      readersStore.setState({
        question: {
          drive: "harbor",
          domain: "harbor",
          session: "Harbor plan",
          key: "rooms",
          entry: "matrix:roomid/pier:h",
          readers: [],
          moved: false,
          answer: () => {
            readersStore.setState({ question: null });
          },
        },
      });
    });
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    act(() => {
      readersStore.setState({ question: null });
    });

    hqOffers("https://hq.example.org");
    act(() => {
      hqPairOfferStore.getState().openOffer("https://hq.example.org");
    });
    expect(await screen.findByRole("dialog", { name: "Pair this device" })).toBeInTheDocument();
    act(() => {
      hqPairOfferStore.getState().close();
    });
  });

  it("mounts LockGate on frame 0 and runs zero app boot hooks when booted locked (E02-REQ-26)", async () => {
    mockHomeSubscribe.mockClear();
    mockCoreWatch.mockClear();
    window.__KEEPER_WINDOW_LOCKED__ = true;
    mockLockStateGet.mockResolvedValue({
      locked: true,
      reason: "started_locked",
      unlockAvailable: false,
    });
    accountsStore.getState().addAccount(account);
    accountsStore.getState().markHydrated();
    const { container } = render(<App />);

    // Frame 0: Screen 09 is shown, shell never mounts, zero password inputs.
    expect(screen.getByRole("heading", { level: 1, name: "Window locked" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Unlock window" })).toBeInTheDocument();
    expect(container.querySelectorAll("input, textarea")).toHaveLength(0);
    expect(screen.queryByRole("main", { name: "Views" })).not.toBeInTheDocument();

    await act(async () => {});
    expect(mockLockStateGet).toHaveBeenCalledTimes(1);
    expect(mockEncryptionPosture).not.toHaveBeenCalled();
    expect(mockFirstRunSetupDone).not.toHaveBeenCalled();
    expect(mockCapabilities).not.toHaveBeenCalled();
    expect(mockHomeSubscribe).not.toHaveBeenCalled();
    expect(mockCoreWatch).not.toHaveBeenCalled();
    expect(mockListenNotesOpenNote).not.toHaveBeenCalled();
    expect(mockDiskEncryptionSubscribe).not.toHaveBeenCalled();

    // Clicking Unlock window hits the honest Story 2.5 refusal and keeps UnlockedApp unmounted.
    fireEvent.click(screen.getByRole("button", { name: "Unlock window" }));
    expect(
      await screen.findByText("System unlock is not enabled in this build."),
    ).toBeInTheDocument();
    expect(mockEncryptionPosture).not.toHaveBeenCalled();

    // When the unlock seam returns unlocked: true (Story 2.6), UnlockedApp mounts cleanly.
    mockLockWindowUnlock.mockResolvedValueOnce({ unlocked: true, message: null });
    fireEvent.click(screen.getByRole("button", { name: "Unlock window" }));
    expect(await screen.findByRole("navigation", { name: "Views" })).toBeInTheDocument();
    await waitFor(() => expect(mockDiskEncryptionSubscribe).toHaveBeenCalledTimes(1));
  });
});
