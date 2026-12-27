import { openUrl } from "@tauri-apps/plugin-opener";
import { type FormEvent, type MouseEvent, useEffect, useRef, useState } from "react";
import { BeeperCoverageDisclosure } from "@/components/auth/beeper-coverage-disclosure";
import { SignInLink } from "@/components/auth/sign-in-link";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { ACCOUNT_OFFERS_TITLE, offerUrlHost } from "@/lib/account-offers";
import { logFailure, sayFailure } from "@/lib/failure";
import type {
  AccountVm,
  IpcError,
  IpcErrorCode,
  MatrixOfferVm,
  SignInLinkVm,
} from "@/lib/ipc/client";
import {
  beeperRequestCode,
  cancelBeeper,
  cancelOidc,
  loginBeeper,
  loginOidc,
  loginPassword,
} from "@/lib/ipc/client";
import { useAccountStore } from "@/lib/stores/account";
import { useAccountsStore } from "@/lib/stores/accounts";
import { NOTHING_TO_KEEP, SECRET } from "@/lib/typed-fields";
import { cn } from "@/lib/utils";

/** Documentation link surfaced for the non-SSS error (Design Notes). */
const SSS_DOC_URL =
  "https://github.com/matrix-org/matrix-spec-proposals/blob/main/proposals/4186-simplified-sliding-sync.md";

/** Beeper status page linked from the "unavailable" failure state (Design Notes). */
const BEEPER_STATUS_URL = "https://status.beeper.com";

/** The permanent, non-dismissible subtitle on the Beeper tab (Acceptance). */
const BEEPER_SUBTITLE = "Unofficial API — may break without notice";

/** The distinct named failure copy for a Beeper login failure (Acceptance). */
const BEEPER_FAILURE = "Beeper login unavailable — this is an unofficial API and may have changed.";

/** Error codes rendered inline: the backend `IpcErrorCode`s plus a client-side
 * "missing fields" guard (the form is `noValidate`, so blank/whitespace input
 * would otherwise reach the backend as an opaque error). */
type FormErrorCode = IpcErrorCode | "missingFields";

/**
 * Friendly, sentence-case copy per error code (no error codes shown). `detail`
 * is the backend's message, used only where it is a sentence written for the
 * person (`noAnswer` names the server that did not answer).
 */
function errorCopy(code: FormErrorCode, detail: string | null): string {
  switch (code) {
    case "missingFields":
      return "Enter your homeserver, username, and password.";
    case "slidingSyncUnsupported":
      return "This homeserver doesn't support Simplified Sliding Sync, which keeper requires.";
    case "invalidCredentials":
      return "Wrong username or password.";
    case "serverUnreachable":
      return "Couldn't reach that homeserver. Check the address and your connection.";
    case "noAnswer":
      return detail ?? "That homeserver didn't answer. Check the address and your connection.";
    case "unsupportedLoginType":
      return "This homeserver doesn't support password login.";
    case "oauthUnsupported":
      return "This homeserver doesn't offer single sign-on (OIDC).";
    case "oauthTimedOut":
      return "Single sign-on timed out before the browser answered, so its link no longer works. Sign in with single sign-on again for a fresh one.";
    case "oauthFailed":
      return "Single sign-on didn't complete. Please try again.";
    default:
      return "Something went wrong signing in. Please try again.";
  }
}

/**
 * Route an external link through the bundled opener plugin instead of letting
 * the Tauri WKWebView follow the anchor (where `target="_blank"` is unreliable).
 * The anchors keep `href` + `target="_blank"` as a safe fallback: any activation
 * that bypasses this handler (middle-click, aux-click) then attempts a new window
 * — a harmless no-op in the webview — rather than navigating the login SPA away
 * in-place. Fire-and-forget: a failed open is said and logged, never thrown.
 */
function openExternal(event: MouseEvent<HTMLAnchorElement>, url: string) {
  event.preventDefault();
  void openUrl(url).catch(sayFailure("login.openLink", "keeper couldn't open the link."));
}

/** Narrowing guard for the {@link IpcError} envelope thrown by the IPC client. */
function isIpcError(value: unknown): value is IpcError {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return typeof candidate.code === "string" && typeof candidate.message === "string";
}

interface LoginScreenProps {
  /**
   * When `true`, this login adds another account to a signed-in session
   * (Story 2.1) rather than being the first sign-in. Renders a Cancel control
   * and calls {@link LoginScreenProps.onDone} on success or cancel.
   */
  addMode?: boolean;
  /** Within the first-run setup, whose step scrolls and whose edges are kept off the system's bars. */
  inSetup?: boolean;
  /** Called after a successful add, or when the user cancels (add mode only). */
  onDone?: () => void;
}

/**
 * What a Matrix offer puts into the Password tab (Epic 84): the homeserver and
 * the user id it signed in with — the full id, which a homeserver accepts as
 * the username and which is the same text as the button that was pressed. A
 * fresh object per click, so choosing the same offer twice fills the fields
 * again after they were edited.
 */
interface PasswordPrefill {
  homeserver: string;
  username: string;
  /** A password account: its one missing field gets the focus. SSO needs none. */
  askPassword: boolean;
}

/**
 * A single-sign-on offer's click (Epic 85, AD-331): start the SSO flow at this
 * homeserver. Kept apart from {@link PasswordPrefill} and handed back once
 * taken, so the Password tab remounting (a trip to Beeper and back) refills
 * the fields but never starts a second browser round trip nobody asked for.
 */
interface SsoStart {
  homeserver: string;
}

/**
 * Login surface (FR-1, FR-3, FR-5, AD-17).
 *
 * Two tabs: "Password" wraps the existing password + single-sign-on (OIDC) form
 * unchanged; "Beeper" drives the unofficial email-code flow. On success either
 * tab records the returned non-secret {@link AccountVm} in the accounts store
 * (`addAccount`, which gates/extends the shell) and, in `addMode`, calls
 * `onDone`. No token or session material lives in any store.
 */
export function LoginScreen({ addMode = false, inSetup = false, onDone }: LoginScreenProps = {}) {
  const addAccount = useAccountsStore((s) => s.addAccount);
  // The Matrix accounts the person uses on their other devices (Epic 84,
  // UX-DR118). Offered only when adding — which is also the first-run step —
  // and absent while there are none. A password or Beeper choice fills this
  // screen in and nothing more; a single-sign-on choice also starts the SSO
  // flow (Epic 85), which the person still finishes in the browser. Nothing is
  // persisted.
  const matrixOffers = useAccountStore((s) => s.vm.offers.matrix);
  const [tab, setTab] = useState("password");
  const [prefill, setPrefill] = useState<PasswordPrefill | null>(null);
  const [ssoStart, setSsoStart] = useState<SsoStart | null>(null);

  const chooseOffer = (offer: MatrixOfferVm) => {
    // Beeper signs in by email code; there is nothing of the offer to put in
    // that form, so the choice is the tab itself.
    if (offer.kind === "beeper") {
      setTab("beeper");
      return;
    }
    setTab("password");
    setPrefill({
      homeserver: offer.homeserverUrl,
      username: offer.userId,
      askPassword: offer.kind === "password",
    });
    // Single sign-on needs nothing more than the homeserver, so the click
    // that chose the account is the click that signs in.
    if (offer.kind === "oidc") {
      setSsoStart({ homeserver: offer.homeserverUrl });
    }
  };

  return (
    <div
      className={cn(
        "flex items-center justify-center bg-background p-6 text-foreground",
        inSetup
          ? "shrink-0 grow"
          : "h-dvh pt-[calc(1.5rem+var(--safe-top))] pb-[calc(1.5rem+var(--safe-bottom))]",
      )}
    >
      <Card className="w-full max-w-sm">
        <CardHeader>
          <CardTitle>{addMode ? "Add an account" : "Sign in to keeper"}</CardTitle>
          <CardDescription>
            {addMode
              ? "Connect another Matrix account. Your other accounts keep syncing."
              : "Connect your Matrix account to start chatting."}
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {addMode && matrixOffers.length > 0 && (
            <section aria-labelledby="login-offers-title" className="flex flex-col gap-2">
              <p id="login-offers-title" className="font-medium text-sm">
                {ACCOUNT_OFFERS_TITLE}
              </p>
              <ul className="flex flex-col gap-1">
                {matrixOffers.map((offer) => (
                  <li key={offer.key}>
                    <Button
                      type="button"
                      variant="outline"
                      className="h-auto w-full min-w-0 justify-start gap-2 py-1.5"
                      onClick={() => chooseOffer(offer)}
                    >
                      <span className="truncate">{offer.userId}</span>{" "}
                      <span className="truncate text-muted-foreground">
                        {offerUrlHost(offer.homeserverUrl)}
                      </span>
                    </Button>
                  </li>
                ))}
              </ul>
            </section>
          )}
          <Tabs value={tab} onValueChange={setTab}>
            <TabsList className="w-full">
              {/* Trigger text avoids the exact string "Password"/"Email" so a
                  tab panel's `aria-labelledby` name never collides with a field
                  label under Testing Library's `getByLabelText`. */}
              <TabsTrigger value="password">Password &amp; SSO</TabsTrigger>
              <TabsTrigger value="beeper">Beeper</TabsTrigger>
            </TabsList>
            <TabsContent value="password">
              <PasswordTab
                addMode={addMode}
                addAccount={addAccount}
                onDone={onDone}
                prefill={prefill}
                ssoStart={ssoStart}
                onSsoTaken={() => setSsoStart(null)}
              />
            </TabsContent>
            <TabsContent value="beeper">
              <BeeperTab addMode={addMode} addAccount={addAccount} onDone={onDone} />
            </TabsContent>
          </Tabs>
        </CardContent>
      </Card>
    </div>
  );
}

interface TabProps {
  addMode: boolean;
  addAccount: (account: AccountVm) => void;
  onDone?: () => void;
}

/**
 * Password + single-sign-on (OIDC) tab (FR-1, FR-5, Story 2.2). Collects
 * homeserver + username + password, calls `login_password`, or drives the OIDC
 * browser round-trip. The password field is cleared after every submit and never
 * lives in any store.
 */
function PasswordTab({
  addMode,
  addAccount,
  onDone,
  prefill,
  ssoStart,
  onSsoTaken,
}: TabProps & {
  prefill: PasswordPrefill | null;
  ssoStart: SsoStart | null;
  onSsoTaken: () => void;
}) {
  const [homeserver, setHomeserver] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [errorCode, setErrorCode] = useState<FormErrorCode | null>(null);
  // The backend's message beside `errorCode`, for the codes whose message is a sentence.
  const [errorDetail, setErrorDetail] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  // `true` while an OIDC flow is pending (the browser round-trip). The form is
  // replaced with a "complete sign-in in your browser" state + Cancel.
  const [oidcPending, setOidcPending] = useState(false);
  // The authorization page the pending flow is on, once Rust has sent it;
  // emptied when that flow settles.
  const [oidcLink, setOidcLink] = useState<SignInLinkVm | null>(null);
  // Which flow may still draw a link: bumped when one starts and when it settles.
  const oidcFlow = useRef(0);
  const passwordField = useRef<HTMLInputElement>(null);
  // An offer chosen above fills the two fields it knows. A password typed for
  // another account is not this one's, so it goes; and an account that signs
  // in with a password is handed straight to the one field left to fill.
  useEffect(() => {
    if (prefill === null) {
      return;
    }
    setHomeserver(prefill.homeserver);
    setUsername(prefill.username);
    setPassword("");
    setErrorCode(null);
    if (prefill.askPassword) {
      passwordField.current?.focus();
    }
  }, [prefill]);

  // Mirror `oidcPending` into a ref so the unmount cleanup can read the latest
  // value without re-subscribing.
  const oidcPendingRef = useRef(false);
  useEffect(() => {
    oidcPendingRef.current = oidcPending;
  }, [oidcPending]);
  // On unmount (e.g. the add-account overlay is dismissed mid-flow), abort any
  // still-pending OIDC flow so no orphaned backend flow lingers until timeout.
  useEffect(
    () => () => {
      if (oidcPendingRef.current) {
        // Best-effort: the backend flow also times out on its own.
        void cancelOidc().catch(logFailure("login.cancelOidc"));
      }
    },
    [],
  );

  // A single-sign-on offer's click, taken once. A flow already in the browser
  // is left alone: it is the one the person is finishing.
  // biome-ignore lint/correctness/useExhaustiveDependencies: keyed on `ssoStart` only — each offer click is one start request; `handleOidc`/`onSsoTaken` are fresh every render and re-running on them would start nothing new but read as if it could.
  useEffect(() => {
    if (ssoStart === null) {
      return;
    }
    onSsoTaken();
    if (!oidcPendingRef.current) {
      void handleOidc(ssoStart.homeserver);
    }
  }, [ssoStart]);

  async function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setErrorCode(null);
    // The form is `noValidate`; guard blank/whitespace-only input here so it
    // never reaches the backend as an opaque connection error.
    const trimmedHomeserver = homeserver.trim();
    const trimmedUsername = username.trim();
    if (trimmedHomeserver === "" || trimmedUsername === "" || password === "") {
      setErrorCode("missingFields");
      return;
    }
    setSubmitting(true);
    const submittedPassword = password;
    // Clear the password field immediately on submit — it never lingers in UI.
    setPassword("");
    try {
      const account: AccountVm = await loginPassword(
        trimmedHomeserver,
        trimmedUsername,
        submittedPassword,
      );
      addAccount(account);
      onDone?.();
    } catch (err) {
      logFailure("login.password")(err);
      setErrorCode(isIpcError(err) ? err.code : "internal");
      setErrorDetail(isIpcError(err) ? err.message : null);
    } finally {
      setSubmitting(false);
    }
  }

  async function handleOidc(target: string) {
    setErrorCode(null);
    // The homeserver is the only field OIDC needs; guard blank input.
    const trimmedHomeserver = target.trim();
    if (trimmedHomeserver === "") {
      setErrorCode("missingFields");
      return;
    }
    // This sign-in's own number: a link that arrives for an earlier one, or
    // after this one ended, is never drawn (R480/03).
    oidcFlow.current += 1;
    const flow = oidcFlow.current;
    setOidcPending(true);
    try {
      // The authorization page, as Rust sends it while the flow waits: drawn
      // for copying by hand, and taken away with the flow (R470).
      const account: AccountVm = await loginOidc(trimmedHomeserver, (link) => {
        if (oidcFlow.current === flow) {
          setOidcLink(link);
        }
      });
      addAccount(account);
      onDone?.();
    } catch (err) {
      // A user cancel returns quietly to the form (no scary error); every other
      // named failure renders inline with Retry.
      if (isIpcError(err) && err.code === "oauthCancelled") {
        // no-op: fall through to the form
      } else {
        logFailure("login.oidc")(err);
        setErrorCode(isIpcError(err) ? err.code : "internal");
        setErrorDetail(isIpcError(err) ? err.message : null);
      }
    } finally {
      // Settled: the link is spent, and anything still in flight for this
      // flow is ignored.
      if (oidcFlow.current === flow) {
        oidcFlow.current += 1;
      }
      setOidcLink(null);
      setOidcPending(false);
    }
  }

  async function handleCancelOidc() {
    // Ask the backend to abort the pending flow; the pending `loginOidc` above
    // then rejects with `oauthCancelled` and we return to the form.
    try {
      await cancelOidc();
    } catch (error) {
      // Even if the cancel command fails, the flow will time out.
      sayFailure("login.cancelOidc", "keeper couldn't cancel the sign-in.")(error);
    }
  }

  if (oidcPending) {
    return (
      <div className="flex flex-col gap-4">
        <p className="text-sm text-muted-foreground">Complete sign-in in your browser…</p>
        {oidcLink !== null && <SignInLink link={oidcLink} />}
        <Button type="button" variant="outline" onClick={handleCancelOidc}>
          Cancel
        </Button>
      </div>
    );
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit} noValidate>
      <div className="flex flex-col gap-2">
        <Label htmlFor="homeserver">Homeserver</Label>
        <Input
          {...NOTHING_TO_KEEP}
          id="homeserver"
          name="homeserver"
          type="text"
          autoComplete="url"
          placeholder="example.org"
          value={homeserver}
          onChange={(e) => setHomeserver(e.target.value)}
          required
        />
      </div>
      <div className="flex flex-col gap-2">
        <Label htmlFor="username">Username</Label>
        <Input
          {...NOTHING_TO_KEEP}
          id="username"
          name="username"
          type="text"
          autoComplete="username"
          placeholder="alice"
          value={username}
          onChange={(e) => setUsername(e.target.value)}
          required
        />
      </div>
      <div className="flex flex-col gap-2">
        <Label htmlFor="password">Password</Label>
        <Input
          {...SECRET}
          ref={passwordField}
          id="password"
          name="password"
          type="password"
          autoComplete="current-password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          required
        />
      </div>

      {errorCode && (
        <Alert variant="destructive" className="bg-destructive/10">
          <AlertTitle>Couldn't sign in</AlertTitle>
          <AlertDescription>
            {errorCopy(errorCode, errorDetail)}
            {errorCode === "slidingSyncUnsupported" && (
              <>
                {" "}
                <a
                  href={SSS_DOC_URL}
                  target="_blank"
                  rel="noreferrer"
                  onClick={(e) => openExternal(e, SSS_DOC_URL)}
                >
                  Learn more about Simplified Sliding Sync
                </a>
                .
              </>
            )}
          </AlertDescription>
        </Alert>
      )}

      <div className="flex flex-col gap-2">
        <Button type="submit" disabled={submitting}>
          {submitting ? "Signing in…" : addMode ? "Add account" : "Sign in"}
        </Button>
        <Button
          type="button"
          variant="outline"
          disabled={submitting}
          onClick={() => void handleOidc(homeserver)}
        >
          Sign in with single sign-on
        </Button>
        {addMode && (
          <Button type="button" variant="outline" disabled={submitting} onClick={() => onDone?.()}>
            Cancel
          </Button>
        )}
      </div>
    </form>
  );
}

/** The two-step state of the Beeper email-code flow. */
type BeeperStep = "email" | "code";

/**
 * Beeper unofficial email-code tab (FR-3, Story 2.3, AD-17). A permanent,
 * non-dismissible subtitle marks the API as unofficial. Step "email" asks only
 * for an email (no homeserver — it is fixed to `matrix.beeper.com`) and requests
 * a code; step "code" submits the emailed code. Every Beeper failure renders the
 * distinct named "unavailable" state with a Retry (returns to the email step) and
 * a status link. On unmount mid-flow the pending flow is cancelled.
 */
function BeeperTab({ addMode, addAccount, onDone }: TabProps) {
  const [step, setStep] = useState<BeeperStep>("email");
  const [email, setEmail] = useState("");
  const [code, setCode] = useState("");
  // `true` once a code has been requested / verification submitted and the login
  // has not yet resolved — mirrors the OIDC pending ref for the unmount cleanup.
  const [pending, setPending] = useState(false);
  // Client-side blank-input guard shown inline (mirrors the password tab).
  const [missingFields, setMissingFields] = useState(false);
  // `true` once a Beeper call has failed; renders the distinct named state.
  const [failed, setFailed] = useState(false);
  // Set to the returned account once `loginBeeper` succeeds; gates completion
  // behind the coverage disclosure (FR-7). While non-null the disclosure +
  // "I understand" acknowledgment is rendered instead of the form, and
  // `addAccount`/`onDone` run only on acknowledgment.
  const [pendingAccount, setPendingAccount] = useState<AccountVm | null>(null);

  // Mirror `pending` into a ref so the unmount cleanup reads the latest value.
  const pendingRef = useRef(false);
  useEffect(() => {
    pendingRef.current = pending;
  }, [pending]);
  // `true` once `beeper_request_code` has stored a request id in the backend
  // registry (we advanced to the code step) and the login has not yet completed.
  // The registry entry survives past `pending` going false (the code step sits
  // idle with `pending === false`), so the unmount cleanup must key off this, not
  // `pending`, or an abandoned code step would leak a registry entry.
  const flowStartedRef = useRef(false);
  // Guards the disclosure acknowledgment so a rapid double-click can't fire
  // `addAccount`/`onDone` twice before the surrounding UI tears down.
  const acknowledgedRef = useRef(false);
  // The exact email whose flow the backend registry holds. Kept in a ref because
  // the input can be edited after the code was requested, and the cancel must
  // name the flow that was actually started, not whatever is typed at unmount.
  const flowEmailRef = useRef("");
  // On unmount mid-flow (overlay dismissed, tab switched away), clear this tab's
  // own pending Beeper request id in the backend registry so no residue lingers.
  // Scoped to `flowEmailRef` so a concurrent add-account flow for another email
  // keeps its stored request id.
  useEffect(
    () => () => {
      if (pendingRef.current || flowStartedRef.current) {
        // Best-effort: an abandoned flow leaves only an in-memory entry.
        void cancelBeeper(flowEmailRef.current).catch(logFailure("login.cancelBeeper"));
      }
    },
    [],
  );

  async function handleSendCode() {
    setMissingFields(false);
    setFailed(false);
    const trimmedEmail = email.trim();
    if (trimmedEmail === "") {
      setMissingFields(true);
      return;
    }
    flowEmailRef.current = trimmedEmail;
    setPending(true);
    try {
      await beeperRequestCode(trimmedEmail);
      // A request id now lives in the backend registry — mark the flow active so
      // an unmount before verification cancels it.
      flowStartedRef.current = true;
      setStep("code");
    } catch (raw) {
      logFailure("login.beeperRequestCode")(raw);
      // Every Beeper failure collapses into the one named unavailable state.
      setFailed(true);
    } finally {
      setPending(false);
    }
  }

  async function handleVerify() {
    setMissingFields(false);
    setFailed(false);
    const trimmedEmail = email.trim();
    const trimmedCode = code.trim();
    if (trimmedCode === "") {
      setMissingFields(true);
      return;
    }
    setPending(true);
    const submittedCode = trimmedCode;
    // Clear the code field immediately on submit — it never lingers in UI.
    setCode("");
    try {
      const account: AccountVm = await loginBeeper(trimmedEmail, submittedCode);
      // The backend consumed the request id (`take`) to complete login, so there
      // is no registry residue left to cancel on unmount.
      flowStartedRef.current = false;
      // Auth succeeded — hold the account and render the coverage disclosure
      // gate. `addAccount`/`onDone` run only on explicit acknowledgment (FR-7).
      setPendingAccount(account);
    } catch (raw) {
      logFailure("login.beeper")(raw);
      setFailed(true);
    } finally {
      setPending(false);
    }
  }

  function handleRetry() {
    // Retry restarts at the email step (a fresh `beeper_request_code`), so a
    // stale/expired request id is simply replaced.
    setFailed(false);
    setCode("");
    setStep("email");
  }

  if (failed) {
    return (
      <div className="flex flex-col gap-4">
        <Alert variant="destructive" className="bg-destructive/10">
          <AlertTitle>Beeper login unavailable</AlertTitle>
          <AlertDescription>
            {BEEPER_FAILURE}{" "}
            <a
              href={BEEPER_STATUS_URL}
              target="_blank"
              rel="noreferrer"
              onClick={(e) => openExternal(e, BEEPER_STATUS_URL)}
            >
              Check Beeper status
            </a>
            .
          </AlertDescription>
        </Alert>
        <div className="flex flex-col gap-2">
          <Button type="button" onClick={handleRetry}>
            Retry
          </Button>
          {addMode && (
            <Button type="button" variant="outline" onClick={() => onDone?.()}>
              Cancel
            </Button>
          )}
        </div>
      </div>
    );
  }

  if (pendingAccount !== null) {
    // Auth already succeeded and persisted in the backend; the only forward path
    // into the inbox is an explicit acknowledgment (no Cancel at this step).
    return (
      <div className="flex flex-col gap-4">
        <BeeperCoverageDisclosure />
        <Button
          type="button"
          onClick={() => {
            if (acknowledgedRef.current) {
              return;
            }
            acknowledgedRef.current = true;
            addAccount(pendingAccount);
            onDone?.();
          }}
        >
          I understand
        </Button>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm text-muted-foreground">{BEEPER_SUBTITLE}</p>

      <div className="flex flex-col gap-2">
        <Label htmlFor="beeper-email">Email</Label>
        <Input
          {...NOTHING_TO_KEEP}
          id="beeper-email"
          name="beeper-email"
          type="email"
          autoComplete="email"
          placeholder="you@example.com"
          value={email}
          onChange={(e) => setEmail(e.target.value)}
          disabled={step === "code" || pending}
          required
        />
      </div>

      {step === "code" && (
        <div className="flex flex-col gap-2">
          <Label htmlFor="beeper-code">Login code</Label>
          <Input
            {...SECRET}
            id="beeper-code"
            name="beeper-code"
            type="text"
            inputMode="numeric"
            autoComplete="one-time-code"
            placeholder="Enter the emailed code"
            value={code}
            onChange={(e) => setCode(e.target.value)}
            disabled={pending}
            required
          />
        </div>
      )}

      {missingFields && (
        <Alert variant="destructive" className="bg-destructive/10">
          <AlertTitle>Couldn't sign in</AlertTitle>
          <AlertDescription>
            {step === "email" ? "Enter your Beeper email." : "Enter the emailed code."}
          </AlertDescription>
        </Alert>
      )}

      <div className="flex flex-col gap-2">
        {step === "email" ? (
          <Button type="button" disabled={pending} onClick={handleSendCode}>
            {pending ? "Sending…" : "Send code"}
          </Button>
        ) : (
          <Button type="button" disabled={pending} onClick={handleVerify}>
            {pending ? "Verifying…" : "Verify"}
          </Button>
        )}
        {addMode && (
          <Button type="button" variant="outline" disabled={pending} onClick={() => onDone?.()}>
            Cancel
          </Button>
        )}
      </div>
    </div>
  );
}
