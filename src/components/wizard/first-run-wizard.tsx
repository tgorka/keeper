/**
 * First-Run Wizard (Story 6.8).
 *
 * A full-frame guided path (Welcome → Add Account → Bridge discovery + per-Bridge
 * login → Done) that **composes existing surfaces** rather than reimplementing any
 * of them: {@link LoginScreen} in `addMode`, the {@link BridgeCard} (which owns its
 * own risk-ack {@link AlertDialog} + {@link import("@/components/bridges/bridge-login-sheet").BridgeLoginSheet}),
 * and the `useBridgeCatalog`/`useBridgeDiscovery` hooks. It is driven by the
 * session-scoped {@link wizardStore} and is a *path, not a gate*: every step has a
 * Skip control and Esc asks once before leaving. Nothing here performs Matrix I/O
 * or reimplements login/discovery/QR/ack — Rust and the reused components own that.
 */
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { SetupLinkField } from "@/components/account/account-setup-sheet";
import { LoginScreen } from "@/components/auth/login-screen";
import { BridgeCard } from "@/components/bridges/bridge-card";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { useBridgeCatalog } from "@/hooks/use-bridge-catalog";
import { useBridgeDiscovery } from "@/hooks/use-bridge-discovery";
import { COMPANION_STACK_DOCS_URL } from "@/lib/bridges";
import { logFailure } from "@/lib/failure";
import {
  type BridgeNetworkVm,
  firstRunSetupSkippedGet,
  firstRunSetupSkippedSet,
} from "@/lib/ipc/client";
import { useAccountStore } from "@/lib/stores/account";
import { accountsStore, useAccountsStore } from "@/lib/stores/accounts";
import { useWizardStore, type WizardStep } from "@/lib/stores/wizard";

/** The ordered steps rendered as progress dots. */
const STEPS: readonly WizardStep[] = ["welcome", "addAccount", "discovery", "done"];

/** Welcome's secondary action, and the optional step's own words (UX-DR116 (6)). */
export const ORG_ACCOUNT_STEP_LABEL = "Sign in with an organisation account";
export const ORG_ACCOUNT_STEP_NOTE =
  "If your organisation gave you a setup link or a QR code, paste the link here. keeper then brings your settings to this device. This step is optional: keeper works fully without it.";
export const ORG_ACCOUNT_SKIP_LABEL = "Skip this step";
export const ORG_ACCOUNT_NEXT_LABEL = "Continue";

/** The human label for each step, shown under the progress dots. */
const STEP_LABEL: Record<WizardStep, string> = {
  welcome: "Welcome",
  orgAccount: ORG_ACCOUNT_STEP_LABEL,
  addAccount: "Add account",
  discovery: "Connect bridges",
  done: "Done",
};

/**
 * The skip-confirm's checkbox label (spec *Skipping setup can stick*). It names
 * startup rather than "again", because Settings → "Run setup again" still opens
 * the wizard afterwards — which the dialog's own description says. Sentence case,
 * no exclamation mark (UX-DR10).
 */
export const SKIP_AT_STARTUP_LABEL = "Don't open setup when keeper starts";

/**
 * The full-frame first-run wizard. Renders the current `step` from
 * {@link wizardStore}; a single Esc-confirm {@link AlertDialog} guards leaving.
 */
export function FirstRunWizard() {
  const step = useWizardStore((s) => s.step);
  const goTo = useWizardStore((s) => s.goTo);
  const finish = useWizardStore((s) => s.finish);
  // A setup link that arrives while Welcome is up — including the one that
  // started keeper — lands on the optional account step, with the sheet over
  // it, so what is behind the sheet is the step the link is about.
  const setupLink = useAccountStore((s) => s.setupLink);
  useEffect(() => {
    if (setupLink !== null && step === "welcome") {
      goTo("orgAccount");
    }
  }, [setupLink, step, goTo]);
  // Whether the "Skip setup?" confirm is open. Esc opens it (asks once) rather
  // than exiting the wizard immediately.
  const [confirmOpen, setConfirmOpen] = useState(false);
  // The persisted answer to "don't open setup when keeper starts" (spec
  // *Skipping setup can stick*), mirrored so the box opens showing what this
  // device already answered. Three facts, because a confirm can land before the
  // read does and each of them decides something different:
  //   `skipAtStartup` — what the box shows now;
  //   `storedRef`     — the last answer known to be on disk, which closing the
  //                     dialog without confirming restores (the box is an input
  //                     for the pending skip, never a claim about disk it did
  //                     not write);
  //   `answeredRef` / `touchedRef` — whether anybody, the read or the person,
  //                     has actually answered. With neither, a confirm writes
  //                     NOTHING: an unreadable settings table must not let the
  //                     default `false` overwrite a `true` somebody set months
  //                     ago and re-open onboarding at every launch — the exact
  //                     bug this change exists to fix.
  const [skipAtStartup, setSkipAtStartup] = useState(false);
  const storedRef = useRef(false);
  const answeredRef = useRef(false);
  const touchedRef = useRef(false);
  useEffect(() => {
    let cancelled = false;
    void firstRunSetupSkippedGet()
      .then((value) => {
        if (cancelled) {
          return;
        }
        answeredRef.current = true;
        storedRef.current = value;
        // A person who has already ticked or cleared the box while the read was
        // in flight has answered the question themselves; the late answer must
        // not move the control under them.
        if (!touchedRef.current) {
          setSkipAtStartup(value);
        }
      })
      // Unreadable ⇒ the box stays unchecked and a confirm writes nothing
      // unless the person touches it (the honest default; skipping still works).
      .catch(logFailure("wizard.readSkipSetup"));
    return () => {
      cancelled = true;
    };
  }, []);

  // Esc opens the confirm rather than leaving. Once the confirm is open, its own
  // AlertDialog owns Escape (closing the confirm), so this handler only fires for
  // the first press. It also stands down while a nested overlay is open — the
  // discovery step composes BridgeCard, which self-drives a bridge-login Sheet
  // (`role="dialog"`) and a risk-ack AlertDialog (`role="alertdialog"`); an Escape
  // meant to close one of those must reach it, not pop the wizard's skip-confirm.
  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key !== "Escape" || confirmOpen) {
        return;
      }
      // Let an open nested Radix overlay handle Escape first (it unmounts its
      // portal — with the roles below — while open).
      if (document.querySelector('[role="dialog"],[role="alertdialog"]') !== null) {
        return;
      }
      event.preventDefault();
      setConfirmOpen(true);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [confirmOpen]);

  const skip = () => setConfirmOpen(true);

  /**
   * Confirming the skip: persist the box's answer, then leave. The write is
   * best-effort and never blocks the exit — a settings table that cannot be
   * written must not trap somebody in onboarding — but it says so out loud
   * rather than silently reproducing the bug the answer was meant to fix. Both
   * values are written when they are known, including `false`: clearing the box
   * is how setup comes back at startup.
   */
  const confirmSkip = () => {
    if (answeredRef.current || touchedRef.current) {
      void firstRunSetupSkippedSet(skipAtStartup).catch(() => {
        toast.error("Couldn't remember that. Setup may open again next time keeper starts.");
      });
    }
    finish();
  };

  return (
    <section
      className="fixed inset-0 z-50 flex flex-col overflow-y-auto bg-background text-foreground"
      aria-label="First-run setup"
    >
      <ProgressDots step={step} />

      <div className="flex min-h-0 flex-1 flex-col">
        {step === "welcome" && <WelcomeStep />}
        {step === "orgAccount" && <OrgAccountStep />}
        {step === "addAccount" && <AddAccountStep />}
        {step === "discovery" && <DiscoveryStep />}
        {step === "done" && <DoneStep onFinish={finish} />}
      </div>

      {/* Persistent Skip control in the wizard chrome (not per-step): the
          Add-Account step composes LoginScreen, which owns a full-viewport
          `h-screen` layout, so an in-flow Skip would sit below the fold. A
          footer keeps Skip reachable on every non-terminal step. */}
      {step !== "done" && (
        <footer className="flex shrink-0 justify-center border-border border-t px-6 py-3">
          <Button type="button" variant="ghost" size="sm" onClick={skip}>
            Skip setup
          </Button>
        </footer>
      )}

      <AlertDialog
        open={confirmOpen}
        onOpenChange={(open) => {
          setConfirmOpen(open);
          if (!open) {
            // Closing without confirming ("Keep setting up", Esc, the overlay)
            // writes nothing, so the box must not keep showing an answer this
            // device does not hold: it reopens on the stored one.
            touchedRef.current = false;
            setSkipAtStartup(storedRef.current);
          }
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Skip setup?</AlertDialogTitle>
            <AlertDialogDescription>You can run it again from Settings.</AlertDialogDescription>
          </AlertDialogHeader>
          {/* The one control over whether startup opens this again (spec
              *Skipping setup can stick*). Pre-filled from the persisted answer,
              so the same box that silenced onboarding is the box that brings it
              back — and only confirming the skip writes it. */}
          <Label className="flex items-center gap-2 text-sm">
            <Checkbox
              checked={skipAtStartup}
              onCheckedChange={(next) => {
                touchedRef.current = true;
                setSkipAtStartup(next === true);
              }}
            />
            {SKIP_AT_STARTUP_LABEL}
          </Label>
          <AlertDialogFooter>
            <AlertDialogCancel>Keep setting up</AlertDialogCancel>
            <AlertDialogAction onClick={confirmSkip}>Skip setup</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

/** The step progress indicator: a dot per step plus the current step label. */
function ProgressDots({ step }: { step: WizardStep }) {
  // The optional step is outside the numbered path: no dot is lit and the
  // line says it is optional rather than claiming a "Step 0 of 4".
  const activeIndex = STEPS.indexOf(step);
  return (
    <header className="flex shrink-0 flex-col items-center gap-2 border-border border-b px-6 py-4">
      <div className="flex items-center gap-2" aria-hidden="true">
        {STEPS.map((s, i) => (
          <span
            key={s}
            data-slot="wizard-progress-dot"
            className={
              i <= activeIndex ? "size-2 rounded-full bg-primary" : "size-2 rounded-full bg-muted"
            }
          />
        ))}
      </div>
      <p className="text-muted-foreground text-sm">
        {activeIndex === -1
          ? `Optional: ${STEP_LABEL[step]}`
          : `Step ${activeIndex + 1} of ${STEPS.length}: ${STEP_LABEL[step]}`}
      </p>
    </header>
  );
}

/** Welcome: intro copy + Get started (Skip lives in the persistent wizard footer). */
function WelcomeStep() {
  const goTo = useWizardStore((s) => s.goTo);
  return (
    <div className="mx-auto flex w-full max-w-md flex-1 flex-col justify-center gap-6 p-6">
      <div className="flex flex-col gap-2 text-center">
        <h1 className="font-heading text-display">Welcome to keeper</h1>
        <p className="text-muted-foreground text-sm">
          Let's get you connected. First sign in to a Matrix account, then bring your other chat
          networks in through bridges. You can skip any step and finish later.
        </p>
      </div>
      <div className="flex flex-col gap-2">
        <Button type="button" onClick={() => goTo("addAccount")}>
          Get started
        </Button>
        <Button type="button" variant="ghost" onClick={() => goTo("orgAccount")}>
          {ORG_ACCOUNT_STEP_LABEL}
        </Button>
      </div>
    </div>
  );
}

/**
 * The optional account step (Epic 82): the same paste field Settings › Account
 * mounts, handing the link to the same sheet. Once an account is signed in the
 * step shows Rust's sentence and moves on; skipping it is today's flow.
 */
function OrgAccountStep() {
  const goTo = useWizardStore((s) => s.goTo);
  const signedIn = useAccountStore((s) => s.vm.identity !== null);
  const sentence = useAccountStore((s) => s.vm.sentence);
  return (
    <div className="mx-auto flex w-full max-w-md flex-1 flex-col justify-center gap-6 p-6">
      <div className="flex flex-col gap-2 text-center">
        <h1 className="font-heading text-display">{ORG_ACCOUNT_STEP_LABEL}</h1>
        <p className="text-muted-foreground text-sm">{ORG_ACCOUNT_STEP_NOTE}</p>
      </div>
      {signedIn ? (
        sentence !== null && (
          <p role="status" className="text-center text-sm">
            {sentence}
          </p>
        )
      ) : (
        <SetupLinkField id="wizard-account-setup-link" />
      )}
      <Button
        type="button"
        variant={signedIn ? "default" : "ghost"}
        onClick={() => goTo("addAccount")}
      >
        {signedIn ? ORG_ACCOUNT_NEXT_LABEL : ORG_ACCOUNT_SKIP_LABEL}
      </Button>
    </div>
  );
}

/**
 * Add Account: mounts {@link LoginScreen} in `addMode`. On done we disambiguate
 * success from cancel by account-count growth against the baseline captured on
 * entry — in `addMode` `LoginScreen` calls `onDone` on *both* success (after a
 * synchronous `addAccount`) and cancel. Below it, an honest no-homeserver fork.
 */
function AddAccountStep() {
  const goTo = useWizardStore((s) => s.goTo);
  const setAccountId = useWizardStore((s) => s.setAccountId);
  // The account count on entry; growth ⇒ a real add, unchanged ⇒ a cancel.
  const baselineRef = useRef(accountsStore.getState().accounts.length);

  const handleAddDone = () => {
    const accounts = accountsStore.getState().accounts;
    if (accounts.length > baselineRef.current) {
      // Success: `addAccount` appends, so the newest account is last.
      const newest = accounts[accounts.length - 1];
      setAccountId(newest.accountId);
      goTo("discovery");
    } else {
      // Cancel: return to Welcome without advancing.
      goTo("welcome");
    }
  };

  // The no-homeserver fork renders as a slim banner ABOVE the login card: the
  // composed LoginScreen owns a full-viewport `h-screen` centered layout, so
  // anything placed after it would fall below the fold. A compact banner on top
  // stays visible without scrolling.
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <NoHomeserverFork />
      <LoginScreen addMode onDone={handleAddDone} />
    </div>
  );
}

/**
 * The honest no-homeserver fork — a slim banner at the top of the Add-Account
 * step. Links to the real companion-stack docs and points at the in-step Beeper
 * tab (rendered in the LoginScreen just below); no fabricated hosted sign-up
 * destination exists, so none is invented.
 */
function NoHomeserverFork() {
  return (
    <div className="mx-auto w-full max-w-md px-6 pt-6 text-sm">
      <div className="rounded-md border border-border p-3">
        <span className="font-medium">No homeserver yet? </span>
        <span className="text-muted-foreground">
          Sign in with the Beeper tab below to get started without running your own server, or{" "}
          <a
            href={COMPANION_STACK_DOCS_URL}
            target="_blank"
            rel="noreferrer"
            className="underline underline-offset-2"
          >
            set up a companion stack
          </a>{" "}
          to self-host.
        </span>
      </div>
    </div>
  );
}

/**
 * Discovery: reuse `useBridgeCatalog` + `useBridgeDiscovery` and render a
 * {@link BridgeCard} per discovered network (catalog-joined, same defensive skip
 * as `AccountBridges`). The card self-drives the ack gate + login Sheet. Resolves
 * the account to probe from the wizard's `accountId`, falling back to the first
 * signed-in account.
 */
function DiscoveryStep() {
  const goTo = useWizardStore((s) => s.goTo);
  const accountId = useWizardStore((s) => s.accountId);
  const accounts = useAccountsStore((s) => s.accounts);
  const resolvedAccountId = accountId ?? accounts[0]?.accountId ?? null;

  return (
    <div className="mx-auto flex w-full max-w-lg flex-1 flex-col gap-6 p-6">
      <div className="flex flex-col gap-2 text-center">
        <h1 className="font-heading text-display">Connect your networks</h1>
        <p className="text-muted-foreground text-sm">
          Connect a network to bring its chats into keeper. You can set these up later from the
          Bridges surface too.
        </p>
      </div>

      {resolvedAccountId === null ? (
        <p className="text-muted-foreground text-sm">Add an account first to set up bridges.</p>
      ) : (
        <DiscoveryList accountId={resolvedAccountId} />
      )}

      <div className="flex flex-col gap-2">
        <Button type="button" onClick={() => goTo("done")}>
          Continue
        </Button>
      </div>
    </div>
  );
}

/** The catalog entry for a network id, or `undefined` when uncatalogued. */
function catalogFor(catalog: BridgeNetworkVm[], networkId: string): BridgeNetworkVm | undefined {
  return catalog.find((n) => n.networkId === networkId);
}

/**
 * The discovered-bridges list for one account. Mirrors `AccountBridges` in
 * `bridges-pane.tsx`: catalog + discovery join, per-account loading, retriable
 * error, and the "No bridges found" empty state — all sourced from the reused
 * hooks so nothing is duplicated here.
 */
function DiscoveryList({ accountId }: { accountId: string }) {
  const { catalog, loading: catalogLoading, error: catalogError } = useBridgeCatalog();
  const { discovery, loading, error, retriable, retry } = useBridgeDiscovery(accountId);

  if (catalogError !== null) {
    return (
      <p role="alert" className="text-destructive text-sm">
        Bridges are unavailable right now: {catalogError}
      </p>
    );
  }
  if (error !== null) {
    return (
      <div role="alert" className="flex flex-col items-start gap-2 text-sm">
        <p className="text-destructive">Could not discover bridges: {error}</p>
        {retriable && (
          <Button type="button" size="sm" variant="outline" onClick={retry}>
            Retry
          </Button>
        )}
      </div>
    );
  }
  if (catalogLoading || catalog === null || loading || discovery === null) {
    return <p className="text-muted-foreground text-sm">Discovering bridges…</p>;
  }
  if (discovery.networks.length === 0) {
    return (
      <p className="text-muted-foreground text-sm">
        No bridges found on {discovery.homeserver}.{" "}
        <a
          href={COMPANION_STACK_DOCS_URL}
          target="_blank"
          rel="noreferrer"
          className="underline underline-offset-2"
        >
          Set up a companion stack
        </a>
        .
      </p>
    );
  }

  return (
    <div className="flex flex-col gap-2">
      {discovery.networks.map((discovered) => {
        const network = catalogFor(catalog, discovered.networkId);
        // Catalog-gated in the backend, but guard defensively: skip any network
        // the frontend catalog can't present.
        if (network === undefined) {
          return null;
        }
        return (
          <BridgeCard
            key={`${accountId}:${discovered.networkId}:${discovered.bot}`}
            network={network}
            accountId={accountId}
            bot={discovered.bot}
            status={discovered.status}
          />
        );
      })}
    </div>
  );
}

/** Done: success copy + Enter keeper → `finish()`. */
function DoneStep({ onFinish }: { onFinish: () => void }) {
  return (
    <div className="mx-auto flex w-full max-w-md flex-1 flex-col justify-center gap-6 p-6 text-center">
      <div className="flex flex-col gap-2">
        <h1 className="font-heading text-display">You're all set</h1>
        <p className="text-muted-foreground text-sm">
          Your inbox is ready. You can add more accounts or set up more bridges any time from
          Settings.
        </p>
      </div>
      <Button type="button" onClick={onFinish}>
        Enter keeper
      </Button>
    </div>
  );
}
