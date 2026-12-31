import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { AddAccountOverlay } from "@/components/auth/add-account-overlay";
import { LoginScreen } from "@/components/auth/login-screen";
import { KeptText } from "@/components/kept-text";
import { AppShell } from "@/components/layout/app-shell";
import { AppToaster } from "@/components/layout/app-toaster";
import { LockGate } from "@/components/lock/lock-gate";
import { AtRestEncryptionChoice } from "@/components/settings/at-rest-encryption-choice";
import { FirstRunWizard } from "@/components/wizard/first-run-wizard";
import { useA2uiSurfaces } from "@/hooks/use-a2ui-surfaces";
import { useAccountMirror } from "@/hooks/use-account-mirror";
import { useActiveChatReporter } from "@/hooks/use-active-chat-reporter";
import { useAppLifecycle } from "@/hooks/use-app-lifecycle";
import { useAutoUpdate } from "@/hooks/use-auto-update";
import { useCapabilitiesHydrate } from "@/hooks/use-capabilities-hydrate";
import { useCloseReport } from "@/hooks/use-close-report";
import { useDefaultAgentFollowsSync } from "@/hooks/use-default-agent-follows-sync";
import { useHomeSubscription } from "@/hooks/use-home";
import { useHqHolderMirror } from "@/hooks/use-hq-holder-mirror";
import { useHqPairOffer } from "@/hooks/use-hq-pair-offer";
import { useKeeperLink } from "@/hooks/use-keeper-link";
import { useKeeperbookWaiting } from "@/hooks/use-keeperbook-waiting";
import { useLaunchIntoAgents } from "@/hooks/use-launch-into-agents";
import { useMeetingsByTime } from "@/hooks/use-meetings-by-time";
import { useNavStatePersistence } from "@/hooks/use-nav-state-persistence";
import { useNotesOpenNote } from "@/hooks/use-notes-open-note";
import { useNotifyNavigate } from "@/hooks/use-notify-navigate";
import { usePushOpen } from "@/hooks/use-push-open";
import { useRecordingRemoved } from "@/hooks/use-recording-removed";
import { useSessionRestore } from "@/hooks/use-session-restore";
import { useTelemetryReadiness } from "@/hooks/use-telemetry";
import { useWebviewGuard } from "@/hooks/use-webview-guard";
import { logFailure } from "@/lib/failure";
import {
  encryptionPosture,
  firstRunSetupDone,
  listenWindowLockChanged,
  lockStateGet,
  telemetryStudyStop,
  type WindowLockStateVm,
} from "@/lib/ipc/client";
import { openedLinkStore } from "@/lib/links/open-link";
import { hostReaders, readersStore } from "@/lib/people/readers";
import { useAccountStore } from "@/lib/stores/account";
import { useAccountsStore } from "@/lib/stores/accounts";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { useDiskEncryptionNotice } from "@/lib/stores/disk-encryption-notice";
import { useFailureNotices } from "@/lib/stores/failure-notices";
import { useHomeStore } from "@/lib/stores/home";
import { useHqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { shellRegistryStore, useShellRegistry } from "@/lib/stores/shell-registry";
import { followShellRegistry } from "@/lib/stores/shell-registry-follow";
import { useWizardStore, wizardStore } from "@/lib/stores/wizard";

const LazyAccountSetupSheet = lazy(() =>
  import("@/components/account/account-setup-sheet").then((module) => ({
    default: module.AccountSetupSheet,
  })),
);
const LazyHqPairOfferDialog = lazy(() =>
  import("@/components/settings/hq-pair-offer-dialog").then((module) => ({
    default: module.HqPairOfferDialog,
  })),
);
const LazyKeeperAccountDialog = lazy(() =>
  import("@/components/account/keeper-account-dialog").then((module) => ({
    default: module.KeeperAccountDialog,
  })),
);
const LazyReadersQuestion = lazy(() =>
  import("@/components/chat/room-links/readers-question").then((module) => ({
    default: module.ReadersQuestion,
  })),
);
const LazyNoBackgroundSyncDisclosure = lazy(() =>
  import("@/components/settings/no-background-sync-disclosure").then((module) => ({
    default: module.NoBackgroundSyncDisclosure,
  })),
);

/**
 * What the window says, in place of the shell, when the shell registry could
 * not be read (story 124.2, R381): never an empty or partial shell.
 */
export const SHELL_REGISTRY_FAILED_SENTENCE =
  "Keeper could not load its interface. Quit and reopen keeper; the log has the details.";

/**
 * How long the boot waits for the stored "don't open setup when keeper starts"
 * answer before treating it as unanswered (spec *Skipping setup can stick*). It
 * is one read of one row, so this is not a budget — it is a bound, so that a
 * `settings` table which never answers (a lock held by another process, a wedged
 * sqlite open) costs one needless wizard rather than an app that never opens.
 */
const SETUP_ANSWER_DEADLINE_MS = 3_000;

declare global {
  interface Window {
    /** Written synchronously by `ipc::platform_plugin` before the bundle runs. */
    __KEEPER_WINDOW_LOCKED__?: boolean;
  }
}

function initialWindowLockState(): WindowLockStateVm {
  const locked = typeof window !== "undefined" && window.__KEEPER_WINDOW_LOCKED__ === true;
  return {
    locked,
    reason: locked ? "started_locked" : null,
    unlockAvailable: false,
  };
}

/**
 * Root application gate (Story 2.5, `E02-REQ-26`): when Rust boots the window
 * locked (`window.__KEEPER_WINDOW_LOCKED__ === true`), `<LockGate />` mounts on
 * frame 0 and `UnlockedApp` never mounts — zero app stores, hooks, or IPC
 * commands fire behind the lock.
 */
function App() {
  const [lockState, setLockState] = useState<WindowLockStateVm>(initialWindowLockState);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    if (lockState.locked) {
      void lockStateGet()
        .then((next) => {
          if (active) setLockState(next);
        })
        .catch(() => {
          // Stay locked on read failure (fail closed).
          if (active) {
            setLockState((prev) => ({ ...prev, locked: true }));
          }
        });
    }
    if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
      void listenWindowLockChanged((next) => {
        if (active) setLockState(next);
      })
        .then((stop) => {
          if (active) unlisten = stop;
          else stop();
        })
        .catch(logFailure("app.windowLockListen"));
    }
    return () => {
      active = false;
      unlisten?.();
    };
  }, [lockState.locked]);

  if (lockState.locked) {
    return (
      <LockGate
        state={lockState}
        onUnlocked={() =>
          setLockState({ locked: false, reason: null, unlockAvailable: lockState.unlockAvailable })
        }
      />
    );
  }

  return <UnlockedApp />;
}

function UnlockedApp() {
  useCloseReport();
  useEffect(() => {
    // App is a different document: any former study recorder and its transport are gone.
    // Retry stale disclosure only here, never before the study's synchronous network fence.
    // Safe overdisclosure if IPC is unavailable. The log line is a fixed sentence,
    // never the arbitrary IPC error.
    void telemetryStudyStop().catch(() => {
      logFailure("app.studyStop")("telemetry study stop failed");
    });
  }, []);
  // Background failures Rust tells (R381): a toast, and the line under the
  // surface's own switch.
  useFailureNotices();
  // One-shot notice when keeper's data directory lies on an unencrypted disk
  // (Story 8.2, E08-REQ-02): runs off the boot path in Rust, quiet on phones.
  useDiskEncryptionNotice();
  // Attempt a one-shot boot session-restore before deciding what to render.
  useSessionRestore();
  // Mirror the Rust-served per-platform capability handshake once at startup
  // (Story 12.2). Fire-and-forget: a failure keeps the safe default (every
  // optional surface absent) and never blocks boot.
  useCapabilitiesHydrate();
  // What the modules this binary composes add to the interface (story 124.2):
  // fetched once per document, beside the restore and the handshake, and the
  // shell mounts only once it has answered — behind the splash that already
  // waits on IPC — so its first frame is today's first frame. A failure is
  // logged once and said in place of the shell.
  // After it, the shell says when a binding of keeper's modules may have changed it (the graph
  // module's River view joins once the device's domains are bound), and it is read again.
  useEffect(() => {
    if (shellRegistryStore.getState().registry !== null) {
      return;
    }
    followShellRegistry();
  }, []);
  const registryAnswered = useShellRegistry((s) => s.registry !== null || s.failed);
  const registryFailed = useShellRegistry((s) => s.registry === null && s.failed);
  // This device's home, for the Home view and the views every reader of the registry leaves out.
  // The shell waits for the first one as it does for the registry, so no hidden view is drawn and
  // then taken away; the wait is bounded (`use-home.ts`).
  useHomeSubscription();
  const homeSettled = useHomeStore((s) => s.settled);
  // Subscribe once to the coarse notification-navigate seam (Story 10.4, Option B):
  // a notification click summons the app and lands it on the Inbox (message) or the
  // Bridges view (bridge alert). Coarse only — no exact-message deep landing in MVP.
  useNotifyNavigate();
  usePushOpen();
  // Open the note the tray just created (Story 44.6, FR-160). At the root and
  // not in the notes view: the tray exists so the app window is optional for a
  // whole day (FR-102), so this event routinely arrives while another view is
  // on screen. Before this hook nothing listened, and the tray's New Note
  // created a note the user was never shown.
  useNotesOpenNote();
  // A removed recording leaves every open note's buffer, whichever view the
  // note is in: Rust never edits an open note's body.
  useRecordingRemoved();
  // A recording made during a meeting is tied to it, whatever is on screen (D-69).
  useMeetingsByTime();
  // Drive the single Rust lifecycle entry from the webview `visibilitychange`
  // event on the reduced-capability (iOS) tier only (Epic 14-1): background
  // pauses each live sync loop gracefully, foreground routes through the same
  // sync-now kick as pull-to-refresh. Inert on desktop — Story 10.3 untouched.
  useAppLifecycle();
  // Report the currently-open Chat to the shared notify engine on the reduced-capability
  // (iOS) tier only (Story 14.3, AD-18): a foreground notification for the Chat already
  // on screen is suppressed. Inert on desktop — notification behavior is unchanged there.
  useActiveChatReporter();
  // Persist the last phone-stack level in Rust and restore it after a reload on the
  // reduced-capability (iOS) tier only (Story 14.4): a webview reload after a
  // content-process jettison lands the user exactly where they were, and a cold
  // launch starts fresh (at the Inbox, or in Agents by the rule below). Inert on desktop.
  useNavStatePersistence();
  // Agents at launch, on the default agent (story 100.3, R383): once the accounts
  // are hydrated and the Agents window's first rooms arrived, Rust's answer is
  // applied once — never over the person's own navigation, and on the phone only
  // when the restore above had nothing to restore.
  useLaunchIntoAgents();
  // …and the default agent's markers and menus follow a default another
  // device chose, once the setting syncs here (story 102.7, DW-1572).
  useDefaultAgentFollowsSync();
  // Reload a blank/frozen webview once (loop-guarded) on a resume that fails the
  // animation-frame liveness probe, on the reduced-capability (iOS) tier only
  // (Story 14.4, tauri#14371). Never reloads a healthy webview. Inert on desktop.
  useWebviewGuard();
  // Check for a new keeper on the cadence Rust chose, install it in the
  // background, and ask for a restart rather than performing one. Desktop only
  // (the phone tier has no in-app updater) and off if `update.auto` says so.
  useAutoUpdate();
  // The optional account (Epic 82): mirror it, open the setup sheet on a
  // `keeper://setup` link, and ask for an unforced sync whenever keeper comes
  // back into focus — Rust runs no timer, so focus is the cadence.
  useAccountMirror();
  useHqHolderMirror();
  // A scanned agents-server pairing QR: open the confirmation dialog over whatever is on screen.
  const pairingAsked = useHqPairOffer();
  // A `keeper://d/…` or `keeper://view/…` link the shell resolved (KD/AD-8): navigate to it.
  useKeeperLink();
  // Handwriting an earlier run could not send goes now, whatever view is shown (INV-1).
  useKeeperbookWaiting();
  // Agent surfaces (A2UI/AD-13): once the registry lists the `a2ui` kind, mirror every surface and
  // open a panel when an agent draws one, wherever the person is.
  useA2uiSurfaces();
  const hydrated = useAccountsStore((s) => s.hydrated);
  const hasAccount = useAccountsStore((s) => s.accounts.length > 0);
  const reducedPlatform = useIsReducedCapabilityPlatform();
  const setupLinkOpen = useAccountStore((s) => s.setupLink !== null);
  const accountEntryOpen = useAccountStore((s) => s.entryOpen);
  const pairOfferOpen = useHqPairOfferStore((s) => s.open);
  useEffect(hostReaders, []);
  const readersQuestionOpen = useStore(readersStore, (s) => s.question !== null);
  // First-run wizard (Story 6.8). `active` takes precedence over the `hasAccount`
  // gate below so adding an account mid-flow does not unmount the wizard;
  // `dismissed` lands a skipped fresh install in an empty inbox (not the login
  // screen). Both are session-scoped and never persisted.
  const wizardActive = useWizardStore((s) => s.active);
  const wizardDismissed = useWizardStore((s) => s.dismissed);
  // Whether setup has nothing left to do on this device, as Rust knows it: the
  // persisted "don't open setup when keeper starts" (spec *Skipping setup can
  // stick*), an organisation account signed in, or a paired device — a person with
  // drives and no Matrix account is no first run. Tri-state: `undefined` = still reading (hold the splash),
  // `true`/`false` = answered. Before this read the wizard's dismissal lived only
  // in this webview's memory, so an install with no Account met onboarding on
  // every relaunch — and an update is a relaunch, which is how the field report
  // arrived. A read that fails OR does not answer within
  // `SETUP_ANSWER_DEADLINE_MS` means *not skipped*: a genuine first run keeps its
  // wizard, skipping it again costs one click, and no unanswerable settings table
  // can hold the whole app on a splash forever.
  const [setupSkipped, setSetupSkipped] = useState<boolean | undefined>(undefined);
  useEffect(() => {
    let cancelled = false;
    const deadline = window.setTimeout(() => {
      if (!cancelled) {
        setSetupSkipped((current) => current ?? false);
      }
    }, SETUP_ANSWER_DEADLINE_MS);
    void firstRunSetupDone()
      .then((value) => {
        if (!cancelled) {
          setSetupSkipped(value);
        }
      })
      .catch((raw: unknown) => {
        logFailure("app.setupDoneRead")(raw);
        if (!cancelled) {
          setSetupSkipped(false);
        }
      });
    return () => {
      cancelled = true;
      window.clearTimeout(deadline);
    };
  }, []);

  // A link to one of keeper's views, the Keeperbook icon's above all, opens that view
  // and not the setup in front of it, once the setup has nothing left to do. Not
  // while bridges are being connected: any program can open a link.
  const linksOpened = useStore(openedLinkStore, (s) => s.count);
  useEffect(() => {
    if (linksOpened === 0 || !wizardActive) {
      return;
    }
    let cancelled = false;
    void firstRunSetupDone()
      .then((done) => {
        const { step, finish } = wizardStore.getState();
        const isView = openedLinkStore.getState().latest?.kind === "view";
        if (done && !cancelled && isView && step !== "discovery") {
          finish();
        }
      })
      .catch(logFailure("app.setupDoneForLink"));
    return () => {
      cancelled = true;
    };
  }, [linksOpened, wizardActive]);

  // First-run at-rest-encryption gate (Story 2.6). Loaded once for a fresh
  // install (`!hasAccount`). `undefined` = still loading (hold the splash);
  // `null` = unchosen (show the choice); `true`/`false` = chosen (show login).
  // Distinguishing "still loading" (undefined) from "unchosen" (null) is
  // load-bearing so the choice never flashes before the posture resolves.
  const [postureChosen, setPostureChosen] = useState<boolean | null | undefined>(undefined);
  // `appReady` means the first painted non-splash UI, so every gate that can
  // still be holding the splash belongs in this condition — including the
  // first-run skip answer above, which holds it on a zero-account boot.
  useTelemetryReadiness(
    hydrated &&
      registryAnswered &&
      homeSettled &&
      (hasAccount || (postureChosen !== undefined && setupSkipped !== undefined)),
  );
  useEffect(() => {
    let cancelled = false;
    void encryptionPosture()
      .then((value) => {
        if (!cancelled) {
          setPostureChosen(value);
        }
      })
      .catch((raw: unknown) => {
        logFailure("app.encryptionPosture")(raw);
        // On a read failure, treat the posture as chosen-off so the user is never
        // trapped before login (the honest default is FileVault only).
        if (!cancelled) {
          setPostureChosen(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The one-shot first-run boot decision (Story 6.8), in two halves.
  //
  // The first half latches WHAT THE BOOT WAS the moment the accounts store says
  // it has finished loading — a fresh install with zero Accounts, or not. It is
  // frozen into state rather than re-read later, because the second half waits
  // on another IPC answer and `hasAccount` can change under it — a sign-out of
  // the last Account inside that window must not read as a first run and throw
  // somebody into full-frame onboarding.
  //
  // `hydrated` alone, and NOT hydrated-plus-a-resolved-posture, which is what
  // this waited for until Epic 72 measured it: hydration is the instant the
  // stored Accounts are known, so `hasAccount` at that instant IS the boot's
  // fact, while the posture read resolves some unbounded time later. Latching on
  // the later of the two read `hasAccount` at whatever moment the slower IPC
  // answered — so a sign-out inside the posture window latched `firstRunAtBoot`
  // as true and started the wizard, which is the very thing the second half's
  // comment promises cannot happen. It reproduced as a 2-in-8 flake in
  // `App.test.tsx` as soon as an unrelated import shifted the interleaving.
  const bootLatchedRef = useRef(false);
  const [firstRunAtBoot, setFirstRunAtBoot] = useState<boolean | undefined>(undefined);
  useEffect(() => {
    if (bootLatchedRef.current || !hydrated) {
      return;
    }
    bootLatchedRef.current = true;
    setFirstRunAtBoot(!hasAccount);
  }, [hydrated, hasAccount]);

  // The second half acts on that frozen fact once the stored skip answer is in
  // and the posture has been chosen, exactly once. A later sign-out-of-last-
  // account therefore never auto-starts the wizard: the decision was made at
  // boot, when an Account was present.
  //
  // The posture gate lives HERE and not on the latch above (Epic 72): an
  // unchosen posture (`null`) is the first-run encryption choice's own screen,
  // which must not be pre-empted by the wizard, and waiting for it to become
  // non-null is therefore about when to ACT. Reading `hasAccount` that late is
  // what made a sign-out inside the posture window look like a first run.
  const bootActedRef = useRef(false);
  useEffect(() => {
    if (
      bootActedRef.current ||
      firstRunAtBoot === undefined ||
      setupSkipped === undefined ||
      postureChosen === undefined ||
      postureChosen === null
    ) {
      return;
    }
    bootActedRef.current = true;
    if (!firstRunAtBoot) {
      return;
    }
    if (setupSkipped || pairingAsked.current) {
      // A persisted skip stands in for a skip this session: `finish()` already
      // closes the wizard and sets `dismissed` iff there are zero accounts,
      // which lands this boot in the shell's empty inbox — exactly where the
      // skip that wrote the answer landed — instead of the bare login screen.
      // Reusing it rather than adding a store action keeps `dismissed` with
      // exactly one writer (`src/lib/stores/wizard.ts`). The landing does not
      // depend on this effect having run, though: `renderContent` reads
      // `setupSkipped` directly, so no frame can paint the login screen while
      // this is still pending. A pairing link that started keeper lands there too, on
      // its question, for this session.
      wizardStore.getState().finish();
    } else {
      wizardStore.getState().start();
    }
  }, [firstRunAtBoot, setupSkipped, postureChosen, pairingAsked]);

  // Decide the shell/login/splash content, then render it alongside a single
  // always-mounted <Toaster />. The Toaster lives ABOVE the hasAccount gate so a
  // toast survives the shell→login transition — e.g. when the LAST account is
  // signed out with an archive-delete that then fails, the surfacing toast must
  // outlive the unmounting shell + dialog (Story 5.7).
  const content = renderContent();

  return (
    <>
      <AppToaster />
      <KeptText />
      {/* The one-time iOS lifecycle-honesty card (Story 14.2, FR-61). Mounted above
          the content gate, like the Toaster, only when reduced-tier gates open so
          closed-at-boot dialog chunks stay unmounted on desktop and before restore. */}
      {reducedPlatform && hasAccount && !wizardActive && (
        <Suspense fallback={null}>
          <LazyNoBackgroundSyncDisclosure />
        </Suspense>
      )}
      {/* The one setup confirmation sheet (UX-DR116), above the content gate
          like the Toaster: a setup link can arrive over the wizard, the login
          screen or the shell, and it must open the same sheet on each. The
          keeper-account entry the footer's Add account opens sits beside it:
          submitting a link there hands over to the sheet. */}
      {setupLinkOpen && (
        <Suspense fallback={null}>
          <LazyAccountSetupSheet />
        </Suspense>
      )}
      {/* A scanned agents-server pairing QR confirmation (E01-REQ-12), above the content gate so
          pairing works over the River, a failed map, a room, Settings, login or first-run setup. */}
      {pairOfferOpen && (
        <Suspense fallback={null}>
          <LazyHqPairOfferDialog />
        </Suspense>
      )}
      {accountEntryOpen && (
        <Suspense fallback={null}>
          <LazyKeeperAccountDialog />
        </Suspense>
      )}
      {/* Who reads a drive, asked before a room or a person is written into a session there (D-53):
          from a chat and from the map alike. */}
      {readersQuestionOpen && (
        <Suspense fallback={null}>
          <LazyReadersQuestion />
        </Suspense>
      )}
      {content}
    </>
  );

  function renderContent() {
    const splash = (
      <div
        role="status"
        aria-label="Loading keeper"
        className="flex h-dvh items-center justify-center bg-background text-foreground"
      >
        <span className="sr-only">Loading keeper</span>
      </div>
    );
    // Hold a minimal accessible splash until the restore attempt completes, so a
    // restorable user never flashes the login screen (no login-flash).
    if (!hydrated) {
      return splash;
    }

    // The first-run wizard's `active` flag takes precedence over the `hasAccount`
    // gate: adding an account mid-flow flips `hasAccount` true, but the wizard must
    // stay mounted through its discovery/login steps (Story 6.8, Design Notes).
    if (wizardActive) {
      return <FirstRunWizard />;
    }

    // No accounts yet → gate first sign-in behind the first-run encryption choice
    // when the posture is unchosen. Otherwise mount the shell, and layer the
    // add-account login overlay on top when the footer requests it (subsequent adds
    // are never gated — the addMode path below is unchanged).
    if (!hasAccount) {
      // Still loading the posture, or still reading the stored skip answer on a
      // boot that could be a first run: keep holding the splash rather than
      // flashing the choice, the login form, or a wizard the answer is about to
      // suppress. A boot that already had an Account never waits on that answer —
      // `firstRunAtBoot === false` says so — so signing out of the last Account
      // lands on the login screen without a detour through the splash.
      if (postureChosen === undefined || (firstRunAtBoot !== false && setupSkipped === undefined)) {
        return splash;
      }
      if (postureChosen === null) {
        return <AtRestEncryptionChoice onResolved={() => setPostureChosen(false)} />;
      }
      // A resolved posture with the wizard dismissed — or with this device's
      // stored answer saying startup must not open setup — lands the user in an
      // empty inbox: the shell (with its "Add an account" footer) rather than the
      // bare login screen. Both are read here, in render, rather than left to the
      // boot effect that sets `dismissed`: an effect commits after a paint, and
      // the frame in between would be the login screen the stored answer exists
      // to avoid. A sign-out-of-last-account on a device with no stored answer
      // still shows the login screen (nothing set `dismissed`). All other
      // zero-account states render the login screen.
      if (!wizardDismissed && setupSkipped !== true) {
        return <LoginScreen />;
      }
      // Fall through to the shell path below (empty inbox + reachable add-account
      // overlay).
    }

    // The shell is drawn from the registry, less what the home hides, so it
    // waits for both behind the same splash; a registry that could not be read
    // is said, never drawn as an empty or partial shell (R381).
    if (registryFailed) {
      return (
        <div
          role="alert"
          className="flex h-dvh items-center justify-center bg-background p-6 text-center text-foreground text-sm"
        >
          {SHELL_REGISTRY_FAILED_SENTENCE}
        </div>
      );
    }
    if (!registryAnswered || !homeSettled) {
      return splash;
    }

    return (
      <>
        <AppShell />
        <AddAccountOverlay />
      </>
    );
  }
}

export default App;
