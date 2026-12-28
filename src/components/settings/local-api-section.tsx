/**
 * Settings section for keeper's local socket (story 123.4, UX-DR-E123-1):
 * renders the enable switch, domain reach list, write mode selector, egress
 * notice, three honest-limit lines, and the list where wire-made proposals are
 * approved or rejected. Absent on the reduced-capability (phone/tablet) tier
 * and on builds where the wire IPC commands answer `unsupported` (AD-179).
 */
import { useEffect, useId, useRef, useState } from "react";
import { useStore } from "zustand";
import { Coming, NotRead } from "@/components/coming";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import type {
  WireHandInVm,
  WireNameVm,
  WireOperationVm,
  WireProposalVm,
  WireReachVm,
  WireSettingsVm,
  WireValueVm,
  WireVaultVm,
} from "@/lib/ipc/client";
import {
  wireProposalDecide,
  wireProposalsSubscribe,
  wireProposalsUnsubscribe,
  wireSettingsGet,
  wireSettingsSet,
} from "@/lib/ipc/client";
import { askedChangesStore, CHANGE_LED_TO } from "@/lib/stores/asked-changes";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { wireReachChanged } from "@/lib/stores/wire-reach";
import { cn } from "@/lib/utils";

export const WIRE_TITLE = "Local socket";
export const WIRE_SWITCH = "Let programs on this computer use keeper";
export const WIRE_SURFACES_SWITCH =
  "Let agents on this computer draw panels and show things in keeper";
export const WIRE_SURFACES_SENTENCE =
  "While the socket is on, an agent may show, change and remove its own panels, or show a file, search or read-only query in keeper's window at once, with no proposal. It changes nothing else, learns nothing from what it shows, and what you do on a panel reaches it as data, never as an approval. Switching this off refuses its next change; panels already drawn stay until you dismiss them. This device only.";
export const WIRE_WEB_SWITCH = "Let keeper's browser extension use keeper";
export const WIRE_WEB_SENTENCE =
  "keeper's browser extension reads what keeper's window shows and can only propose changes; decisions stay in keeper's window.";
export const WIRE_REACH_TITLE = "Domains it reaches";
export const WIRE_REACH_EMPTY = "No domain of yours alone is held on this device yet.";
export const WIRE_GROUPS_TITLE = "Group domains it reads";
export const WIRE_GROUPS_SENTENCE =
  "A group's domain holds what every member put there: their notes, files and agent conversations as well as yours. List one here and every program running as you can read it and may send it anywhere. None can change it, whatever you choose below. This device only.";
export const WIRE_VAULTS_TITLE = "Notes it reads";
export const WIRE_VAULTS_EMPTY = "No notes vault is held on this device.";
export const WIRE_WRITES_TITLE = "Changes through the socket";
export const WIRE_WRITE_SENTENCES: Record<
  "refuse" | "propose" | "apply",
  { label: string; sentence: string }
> = {
  refuse: {
    label: "Refuse",
    sentence: "Tools can read what you list and change nothing.",
  },
  propose: {
    label: "Ask me",
    sentence:
      "A change becomes a proposal you approve or reject here. An agent may also draft a message: it waits in Approvals, and only you send it.",
  },
  apply: {
    label: "Apply as mine",
    sentence:
      "Anything running as you can change the graph in your name, except verifying a claim and changing the graph's guidance and vocabulary. A message an agent drafts still waits for you in Approvals.",
  },
};
export const WIRE_EGRESS =
  "Everything in a listed domain becomes readable by every program running as you, and what a program reads it may send anywhere, a model provider included.";
export const WIRE_LIMITS = [
  "keeper cannot tell your shell from your agent: any program running as you on this computer can reach the socket.",
  "A program kept in a sandbox may reach keeper through the socket, and through keeper whatever you list.",
  "The MCP door never applies a change to your data; with panels allowed, an agent draws its own panels at once. An agent that can also run commands uses keeper-cli and gets what this device allows.",
] as const;
export const WIRE_LOCK_HELD = (holder: string): string =>
  `Another keeper holds this data directory (${holder}); the socket stays off here.`;
export const WIRE_DIR_UNSAFE = (reason: string): string =>
  `This data directory is not private (${reason}); the socket stays off until it is.`;
export const WIRE_LOCK_UNAVAILABLE = (reason: string): string =>
  `This data directory cannot be locked here (${reason}); the socket stays off.`;
export const WIRE_LOCK_PENDING =
  "keeper is still asking for this data directory's lock; these settings wait until it has it.";
/** Daemon mode, but keeper's background service did not answer (E02-REQ-19). */
export const WIRE_EMBEDDED_FALLBACK = "keeper is running without its background service.";
/** Daemon mode: the socket answers with keeper's window closed (KD/AD-16). */
export const WIRE_DAEMON_ANSWERS =
  "keeper keeps answering on this computer while its window is closed.";
/** Daemon mode with a sync target set: panels stay here for now (E02-REQ-32). */
export const WIRE_PANELS_LOCAL =
  "Agent panels sync again when keeper's background service opens your domains.";

/**
 * The sentence for why the socket cannot be used here, from the lock's
 * answer: its stable code prefix tells an unsafe directory, a lock that
 * cannot be asked for and a start still asking from another keeper holding it.
 */
export function wireLockSentence(lockHolder: string): string {
  const [code, ...rest] = lockHolder.split(": ");
  const detail = rest.join(": ");
  switch (code) {
    case "data_dir_unsafe":
      return WIRE_DIR_UNSAFE(detail);
    case "lock_unsupported":
    case "lock_io":
      return WIRE_LOCK_UNAVAILABLE(detail);
    case "lock_pending":
      return WIRE_LOCK_PENDING;
    default:
      return WIRE_LOCK_HELD(lockHolder);
  }
}
export const WIRE_PROPOSALS_TITLE = "Proposals made through the socket";
export const WIRE_PROPOSALS_EMPTY = "No proposal is waiting.";
export const WIRE_PROPOSALS_READING = "Reading what waits…";
/** To whoever was led to changes that are open no more. */
export const wireDecidedMeanwhile = (count: number): string =>
  `${count === 1 ? "This change was" : "These changes were"} decided meanwhile.`;
export const WIRE_NOT_SHOWN = "What waits is not shown while programs may not use keeper.";
export const WIRE_UNRESOLVED = "unresolved";
export const WIRE_GATED =
  "Sent under apply and kept as a proposal: it changes the graph's guidance or vocabulary, or names something this device does not hold.";
/** The same of a file: only what replaces one in the inbox is kept as a proposal (D-80). */
export const WIRE_GATED_FILE =
  "Sent under apply and kept as a proposal: it replaces a file that waits in the inbox.";
/** The badge of a file put through the socket and kept as a proposal (123.7). */
export const WIRE_FILE_KIND = "file";
/** The badge of a result a program handed in, and what approving it does (D-80). */
export const WIRE_HAND_IN_KIND = "result";
export const WIRE_HAND_IN =
  "A program hands in this result. Approved, it is a new file in the inbox, under To review.";
export const WIRE_NO_PLACE = "It names no place: you choose one when you file it.";
/** A proposed file change whose file changed after it was proposed (123.7). */
export const WIRE_CHANGED_SINCE_PROPOSED =
  "This file changed after it was proposed; what is shown is what was proposed, and approving it would be refused.";
/** A proposed delete that recorded no revision of its file (123.7). */
export const WIRE_NO_PROPOSED_REVISION =
  "This delete recorded no revision of the file, so what it would delete cannot be shown, and it cannot be approved.";

const WRITE_MODES = ["refuse", "propose", "apply"] as const;
const VALUE_PREVIEW_LIMIT = 512;

function errorCode(error: unknown): string | null {
  if (typeof error === "object" && error !== null && "code" in error) {
    const code = (error as { code?: unknown }).code;
    if (typeof code === "string") {
      return code;
    }
  }
  return null;
}

function errorMessage(error: unknown): string {
  if (typeof error === "object" && error !== null && "message" in error) {
    const message = (error as { message?: unknown }).message;
    if (typeof message === "string" && message.length > 0) {
      return message;
    }
  }
  return "Request failed.";
}

function keyedItems<T>(
  items: ReadonlyArray<T>,
  baseKey: (item: T) => string,
): Array<{ key: string; item: T }> {
  const counts = new Map<string, number>();
  return items.map((item) => {
    const base = baseKey(item);
    const seen = counts.get(base) ?? 0;
    counts.set(base, seen + 1);
    return { key: `${base}#${seen}`, item };
  });
}

function QuotedData({ text }: { text: string }) {
  return (
    <q>
      <bdi>{text}</bdi>
    </q>
  );
}

function OperationValue({ kind, value }: { kind: string; value: WireValueVm }) {
  const [expanded, setExpanded] = useState(false);
  const isGeneratedSummary = value.generated && value.field === "description_source";
  // A text somebody asks to put on a node stands there whole: approved, it may be a rule that agents
  // follow (D-92).
  const isText = /^(create|update)_content$/.test(kind) && !value.generated;
  const foldable = !isGeneratedSummary && !isText;
  const truncated = foldable && value.new.length > VALUE_PREVIEW_LIMIT && !expanded;
  const shownNew = truncated ? value.new.slice(0, VALUE_PREVIEW_LIMIT) : value.new;

  return (
    <li className="flex flex-wrap items-baseline gap-x-1.5 gap-y-1">
      <span className="text-muted-foreground">{value.field}:</span>
      {value.generated && !isGeneratedSummary ? (
        <span className="rounded bg-muted px-1 text-meta text-muted-foreground">generated</span>
      ) : null}
      {value.old !== null ? (
        <>
          <QuotedData text={value.old} />
          <span>→</span>
        </>
      ) : null}
      {isGeneratedSummary ? <span>generated summary</span> : <QuotedData text={shownNew} />}
      {truncated ? (
        <Button
          type="button"
          onClick={() => setExpanded(true)}
          className="h-auto px-1.5 py-0.5 text-xs"
        >
          Show all
        </Button>
      ) : null}
    </li>
  );
}

function OperationItem({ operation }: { operation: WireOperationVm }) {
  const names = keyedItems(operation.names, (name) => `${name.id}:${name.title ?? ""}`);
  const values = keyedItems(
    operation.values,
    (value) => `${value.field}:${value.old ?? ""}:${value.new}`,
  );

  return (
    <li data-testid="wire-op" className="space-y-1 rounded border border-border/60 p-2">
      <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
        <span className="font-medium">{operation.kind}</span>
        {names.map(({ key, item: name }) => (
          <span key={key}>
            {name.title !== null ? (
              <QuotedData text={name.title} />
            ) : (
              <>
                <QuotedData text={name.id} /> ({WIRE_UNRESOLVED})
              </>
            )}
          </span>
        ))}
      </div>
      {values.length > 0 ? (
        <ul className="space-y-1 pl-3 text-xs">
          {values.map(({ key, item: value }) => (
            <OperationValue kind={operation.kind} key={key} value={value} />
          ))}
        </ul>
      ) : null}
      {operation.changedSinceProposed ? (
        <p className="text-xs text-held">
          {operation.values.some((value) => value.field === "revision")
            ? WIRE_CHANGED_SINCE_PROPOSED
            : WIRE_NO_PROPOSED_REVISION}
        </p>
      ) : null}
    </li>
  );
}

function HandInNames({ label, names }: { label: string; names: ReadonlyArray<WireNameVm> }) {
  return (
    <div className="flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
      <dt className="text-muted-foreground">{label}</dt>
      {names.map((name) => (
        <dd key={name.id}>
          <QuotedData text={name.title ?? name.id} />
          {name.title === null ? ` (${WIRE_UNRESOLVED})` : null}
        </dd>
      ))}
    </div>
  );
}

/** What the file of a hand-in is tied to: the person approves it with the file. */
function HandIn({ handIn }: { handIn: WireHandInVm }) {
  return (
    <div className="space-y-1 text-sm">
      <p>{WIRE_HAND_IN}</p>
      {handIn.place === null ? <p className="text-muted-foreground">{WIRE_NO_PLACE}</p> : null}
      <dl className="space-y-1">
        {handIn.place === null ? null : <HandInNames label="Meant for" names={[handIn.place]} />}
        {handIn.sources.length === 0 ? null : (
          <HandInNames label="Made from" names={handIn.sources} />
        )}
      </dl>
    </div>
  );
}

/** What a person was led to takes the focus and no press: the first key pressed on it approves nothing. */
const LED_TO = { id: CHANGE_LED_TO, tabIndex: -1 } as const;
const LED_RING = "rounded outline-none focus-visible:ring-2 focus-visible:ring-ring";

function ProposalCard({ proposal, ledTo }: { proposal: WireProposalVm; ledTo: boolean }) {
  const [deciding, setDeciding] = useState<"approve" | "reject" | null>(null);
  const [decisionError, setDecisionError] = useState<string | null>(null);
  const [decisionNote, setDecisionNote] = useState<string | null>(null);

  const canApprove = proposal.approvable && proposal.status === "open";
  const canReject = proposal.status === "open" || proposal.status === "expired";
  const operations = keyedItems(
    proposal.operations,
    (op) =>
      `${op.kind}:${op.names.map((n) => n.id).join(",")}:${op.values.map((v) => v.field).join(",")}`,
  );

  async function decide(decision: "approve" | "reject") {
    setDeciding(decision);
    setDecisionError(null);
    setDecisionNote(null);
    try {
      const result = await wireProposalDecide(proposal.proposalId, proposal.revision, decision);
      if (!result.ok) {
        setDecisionError(result.sentence ?? "Decision could not be applied.");
      } else if (result.sentence !== null) {
        setDecisionNote(result.sentence);
      }
    } catch (err: unknown) {
      setDecisionError(errorMessage(err));
    } finally {
      setDeciding(null);
    }
  }

  const isFile = proposal.module === "files";

  return (
    <article
      aria-label={`${isFile ? "File proposal" : "Proposal"} ${proposal.proposalId}`}
      className="space-y-2 rounded-md border border-border p-3"
    >
      <div
        {...(ledTo ? LED_TO : {})}
        className={cn("flex flex-wrap items-baseline justify-between gap-2 text-sm", LED_RING)}
      >
        <span className="font-medium">
          {proposal.domain} — {proposal.server}
        </span>
        {isFile ? (
          <span className="rounded bg-muted px-1.5 py-0.5 text-xs">
            {proposal.handIn === undefined ? WIRE_FILE_KIND : WIRE_HAND_IN_KIND}
          </span>
        ) : null}
        <span className="text-xs text-muted-foreground">via {proposal.door}</span>
        <span className="text-xs text-muted-foreground">
          {new Date(proposal.madeAtMs).toLocaleString()}
        </span>
        <span className="rounded bg-muted px-1.5 py-0.5 text-xs">{proposal.status}</span>
      </div>
      {proposal.eventTimeMs !== null ? (
        <p className="text-xs text-muted-foreground">
          states the time {new Date(proposal.eventTimeMs).toLocaleString()}
        </p>
      ) : null}
      {proposal.gated ? (
        <p className="text-xs text-held">{isFile ? WIRE_GATED_FILE : WIRE_GATED}</p>
      ) : null}
      {proposal.handIn === undefined ? null : <HandIn handIn={proposal.handIn} />}
      {proposal.counts.length > 0 ? (
        <ul className="flex flex-wrap gap-2 text-xs text-muted-foreground">
          {proposal.counts.map((entry) => (
            <li key={entry.kind}>
              {entry.count} × {entry.kind}
            </li>
          ))}
        </ul>
      ) : null}
      {operations.length > 0 ? (
        <ul className="space-y-1 text-sm">
          {operations.map(({ key, item: op }) => (
            <OperationItem key={key} operation={op} />
          ))}
        </ul>
      ) : null}
      <div className="flex items-center gap-2 pt-1">
        <Button
          type="button"
          disabled={!canApprove || deciding !== null}
          onClick={(event) => {
            if (event.detail > 1) return;
            void decide("approve");
          }}
        >
          Approve
        </Button>
        <Button
          type="button"
          disabled={!canReject || deciding !== null}
          onClick={(event) => {
            if (event.detail > 1) return;
            void decide("reject");
          }}
        >
          Reject
        </Button>
      </div>
      {decisionError !== null ? (
        <p role="alert" className="text-sm text-destructive">
          {decisionError}
        </p>
      ) : null}
      {decisionNote !== null ? (
        <p role="status" className="text-sm text-muted-foreground">
          {decisionNote}
        </p>
      ) : null}
    </article>
  );
}

function ReachList({
  entries,
  disabled,
  onToggle,
}: {
  entries: ReadonlyArray<WireReachVm>;
  disabled: boolean;
  onToggle: (entry: WireReachVm, listed: boolean) => void;
}) {
  return (
    <ul className="space-y-2">
      {entries.map((entry) => (
        <li key={`${entry.server}\0${entry.domain}`} className="space-y-0.5 text-sm">
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              aria-label={`List ${entry.domain} on ${entry.server}`}
              checked={entry.listed}
              disabled={disabled || (entry.reason !== null && !entry.listed)}
              onChange={(event) => onToggle(entry, event.target.checked)}
            />
            <span>
              {entry.domain} — {entry.server}
            </span>
          </label>
          {entry.reason !== null ? (
            <p className="pl-6 text-xs text-muted-foreground">{entry.reason}</p>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

export function LocalApiSection({ open }: { open: boolean }) {
  const isReduced = useIsReducedCapabilityPlatform();
  const headingId = useId();
  const groupsHeadingId = useId();
  const writesHeadingId = useId();
  const surfacesSentenceId = useId();
  const webSentenceId = useId();
  const sectionRef = useRef<HTMLElement>(null);
  const [settings, setSettings] = useState<WireSettingsVm | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Goes on with every press of `Try again`. */
  const [turn, setTurn] = useState(0);
  const [saving, setSaving] = useState(false);
  /** `null` until they were read: that is no "none waits". */
  const [proposals, setProposals] = useState<Array<WireProposalVm> | null>(null);
  const [proposalsError, setProposalsError] = useState<string | null>(null);
  const [proposalsTurn, setProposalsTurn] = useState(0);
  const asked = useStore(askedChangesStore, (state) => state.ids);
  /** The changes somebody was led to, and where the focus goes for them once the list is here. */
  const [led, setLed] = useState<readonly string[] | null>(null);
  const [ledTo, setLedTo] = useState<string | null>(null);
  // With this very drawing: whoever is led here again must not meet the place of the last time.
  if (asked !== null && asked !== led) {
    setLed(asked);
    setLedTo(null);
  }
  useEffect(() => {
    if (asked !== null) askedChangesStore.setState({ ids: null });
  }, [asked]);
  const ready = settings !== null;
  // Switching to another Settings category or closing Settings clears stale "decided meanwhile" state.
  useEffect(() => {
    if (!open) {
      setLed(null);
      setLedTo(null);
      return;
    }
    if (led === null || !ready) return;
    const category = sectionRef.current?.closest<HTMLElement>("[data-settings-category]");
    if (category == null || typeof MutationObserver === "undefined") return;
    const observer = new MutationObserver(() => {
      if (category.hidden) {
        setLed(null);
        setLedTo(null);
      }
    });
    observer.observe(category, { attributes: true, attributeFilter: ["hidden"] });
    return () => observer.disconnect();
  }, [open, led, ready]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `turn` asks again.
  useEffect(() => {
    if (isReduced || !open) {
      return;
    }
    let active = true;
    setError(null);
    setUnsupported(false);
    wireSettingsGet()
      .then((vm) => {
        if (active) {
          setSettings(vm);
        }
      })
      .catch((err: unknown) => {
        if (!active) {
          return;
        }
        if (errorCode(err) === "unsupported") {
          setUnsupported(true);
        } else {
          setError(errorMessage(err));
        }
      });
    return () => {
      active = false;
    };
  }, [isReduced, open, turn]);

  const enabled = settings?.enabled ?? false;
  // Not this keeper's lock: its proposals and switches are the holder's.
  const locked = (settings?.lockHolder ?? null) !== null;

  // biome-ignore lint/correctness/useExhaustiveDependencies: `proposalsTurn` asks again.
  useEffect(() => {
    if (isReduced || !open || !enabled || locked) {
      setProposals(null);
      setProposalsError(null);
      return;
    }
    let active = true;
    let subscriptionId: string | null = null;
    setProposalsError(null);
    wireProposalsSubscribe((list) => {
      if (active) {
        setProposalsError(null);
        setProposals(list.entries);
      }
    })
      .then((id) => {
        if (!active) {
          void wireProposalsUnsubscribe(id).catch(logFailure("wire_proposals_unsubscribe"));
          return;
        }
        subscriptionId = id;
      })
      .catch((err: unknown) => {
        if (!active) {
          return;
        }
        if (errorCode(err) === "unsupported") {
          setUnsupported(true);
        } else {
          setProposalsError(errorMessage(err));
        }
      });
    return () => {
      active = false;
      if (subscriptionId !== null) {
        void wireProposalsUnsubscribe(subscriptionId).catch(
          logFailure("wire_proposals_unsubscribe"),
        );
      }
    };
  }, [isReduced, open, enabled, locked, proposalsTurn]);

  // Once: whoever decides the first is not moved on by the next.
  useEffect(() => {
    if (led === null || ledTo !== null || proposals === null) return;
    const open = proposals.filter(({ status }) => status === "open");
    const first = open.find(({ proposalId }) => led.includes(proposalId)) ?? open[0];
    setLedTo(first?.proposalId ?? "");
  }, [led, ledTo, proposals]);

  // After a Try again recovery on proposals, move focus onto the newly rendered target heading.
  useEffect(() => {
    if (proposalsTurn === 0 || ledTo === null) return;
    const target = sectionRef.current?.querySelector<HTMLElement>(`#${CHANGE_LED_TO}`);
    target?.focus();
  }, [proposalsTurn, ledTo]);

  if (isReduced || !open || unsupported) return null;
  if (settings === null && error === null) return <Coming what={WIRE_TITLE} />;

  async function applySettings(change: {
    enabled?: boolean;
    writes?: string;
    domains?: Array<{ server: string; domain: string }>;
    groupDomains?: Array<{ server: string; domain: string }>;
    vaults?: string[];
    surfaces?: boolean;
    web?: boolean;
  }) {
    setSaving(true);
    setError(null);
    try {
      const next = await wireSettingsSet(change);
      setSettings(next);
    } catch (err: unknown) {
      if (errorCode(err) === "unsupported") {
        setUnsupported(true);
      } else {
        setError(errorMessage(err));
        // The browser switch is written before its host manifests: show where
        // it now stands beside why the manifests failed.
        if (change.web !== undefined) {
          await wireSettingsGet().then(setSettings, logFailure("wire_settings_get"));
        }
      }
    } finally {
      setSaving(false);
      // A write may have changed the reach (even one that failed after the switch was written):
      // agent surfaces drop every node they resolved under the old one.
      wireReachChanged();
    }
  }

  function toggleDomain(entry: WireReachVm, listed: boolean) {
    if (settings === null) {
      return;
    }
    // The groups' list and the person's own are two settings: a tick writes its own alone.
    const pairs = settings.domains
      .filter((item) => item.group === entry.group)
      .filter((item) =>
        item.server === entry.server && item.domain === entry.domain ? listed : item.listed,
      )
      .map(({ server, domain }) => ({ server, domain }));
    void applySettings(entry.group ? { groupDomains: pairs } : { domains: pairs });
  }

  function toggleVault(entry: WireVaultVm, ticked: boolean) {
    if (settings === null) {
      return;
    }
    const vaults = settings.vaults
      .filter((item) => (item.id === entry.id ? ticked : item.ticked))
      .map((item) => item.id);
    void applySettings({ vaults });
  }

  /** None of those they were led to is open any more, as the list came. */
  const wasOpen = (id: string) =>
    proposals?.some(({ proposalId, status }) => proposalId === id && status === "open") ?? true;
  const decided = led !== null && ledTo !== null && !led.includes(ledTo) && !led.some(wasOpen);

  const ownDomains = settings?.domains.filter((entry) => !entry.group) ?? [];
  const groupDomains = settings?.domains.filter((entry) => entry.group) ?? [];

  return (
    <section ref={sectionRef} aria-labelledby={headingId} className="space-y-4">
      <h3 id={headingId} className="text-sm font-semibold">
        {WIRE_TITLE}
      </h3>
      {error !== null ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
      {settings === null && error !== null ? (
        <Button type="button" size="xs" variant="outline" onClick={() => setTurn(turn + 1)}>
          Try again
        </Button>
      ) : null}
      {settings !== null ? (
        <>
          <div className="space-y-1">
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                role="switch"
                checked={settings.enabled}
                aria-checked={settings.enabled}
                disabled={saving || settings.lockHolder !== null}
                onChange={(event) => {
                  void applySettings({ enabled: event.target.checked });
                }}
              />
              <span>{WIRE_SWITCH}</span>
            </label>
            {settings.lockHolder !== null ? (
              <p className="text-xs text-muted-foreground">
                {wireLockSentence(settings.lockHolder)}
              </p>
            ) : null}
            {settings.host === "embedded_fallback" ? (
              <p className="text-xs text-muted-foreground">{WIRE_EMBEDDED_FALLBACK}</p>
            ) : null}
            {settings.host === "daemon" ? (
              <p className="text-xs text-muted-foreground">{WIRE_DAEMON_ANSWERS}</p>
            ) : null}
          </div>

          <div className="space-y-1">
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                role="switch"
                checked={settings.surfaces}
                aria-checked={settings.surfaces}
                aria-describedby={surfacesSentenceId}
                disabled={saving || locked}
                onChange={(event) => {
                  void applySettings({ surfaces: event.target.checked });
                }}
              />
              <span>{WIRE_SURFACES_SWITCH}</span>
            </label>
            <p id={surfacesSentenceId} className="pl-6 text-xs text-muted-foreground">
              {WIRE_SURFACES_SENTENCE}
            </p>
            {settings.panelsLocal ? (
              <p className="pl-6 text-xs text-muted-foreground">{WIRE_PANELS_LOCAL}</p>
            ) : null}
          </div>

          <div className="space-y-1">
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                role="switch"
                checked={settings.web}
                aria-checked={settings.web}
                aria-describedby={webSentenceId}
                disabled={saving || locked}
                onChange={(event) => {
                  void applySettings({ web: event.target.checked });
                }}
              />
              <span>{WIRE_WEB_SWITCH}</span>
            </label>
            <p id={webSentenceId} className="pl-6 text-xs text-muted-foreground">
              {WIRE_WEB_SENTENCE}
            </p>
          </div>

          <div className="space-y-2">
            <h4 className="text-sm font-medium">{WIRE_REACH_TITLE}</h4>
            {ownDomains.length === 0 ? (
              <p className="text-sm text-muted-foreground">{WIRE_REACH_EMPTY}</p>
            ) : (
              <ReachList entries={ownDomains} disabled={saving || locked} onToggle={toggleDomain} />
            )}
          </div>

          {groupDomains.length > 0 ? (
            <section aria-labelledby={groupsHeadingId} className="space-y-2">
              <h4 id={groupsHeadingId} className="text-sm font-medium">
                {WIRE_GROUPS_TITLE}
              </h4>
              <p className="text-xs text-muted-foreground">{WIRE_GROUPS_SENTENCE}</p>
              <ReachList
                entries={groupDomains}
                disabled={saving || locked}
                onToggle={toggleDomain}
              />
            </section>
          ) : null}

          <div className="space-y-2">
            <h4 className="text-sm font-medium">{WIRE_VAULTS_TITLE}</h4>
            {settings.vaults.length === 0 ? (
              <p className="text-sm text-muted-foreground">{WIRE_VAULTS_EMPTY}</p>
            ) : (
              <ul className="space-y-2">
                {settings.vaults.map((entry) => (
                  <li key={entry.id} className="space-y-0.5 text-sm">
                    <label className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        aria-label={`Let programs read the notes of ${entry.name}`}
                        checked={entry.ticked}
                        disabled={saving || locked}
                        onChange={(event) => toggleVault(entry, event.target.checked)}
                      />
                      <span>{entry.name}</span>
                    </label>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div className="space-y-2">
            <h4 id={writesHeadingId} className="text-sm font-medium">
              {WIRE_WRITES_TITLE}
            </h4>
            <div role="radiogroup" aria-labelledby={writesHeadingId} className="space-y-2">
              {WRITE_MODES.map((mode) => {
                const inputId = `${writesHeadingId}-${mode}`;
                const descId = `${writesHeadingId}-${mode}-desc`;
                const copy = WIRE_WRITE_SENTENCES[mode];
                return (
                  <div key={mode} className="space-y-0.5 text-sm">
                    <div className="flex items-center gap-2">
                      <input
                        id={inputId}
                        type="radio"
                        name="wire-writes"
                        value={mode}
                        checked={settings.writes === mode}
                        disabled={saving || locked}
                        aria-describedby={descId}
                        onChange={() => {
                          void applySettings({ writes: mode });
                        }}
                      />
                      <label htmlFor={inputId} className="font-medium">
                        {copy.label}
                      </label>
                    </div>
                    <p id={descId} className="pl-6 text-xs text-muted-foreground">
                      {copy.sentence}
                    </p>
                  </div>
                );
              })}
            </div>
          </div>

          <p className="text-xs text-muted-foreground">{WIRE_EGRESS}</p>
          <ul className="list-disc space-y-1 pl-5 text-xs text-muted-foreground">
            {WIRE_LIMITS.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>

          {settings.enabled && !locked ? (
            <div className="space-y-2">
              <h4 className="text-sm font-medium">{WIRE_PROPOSALS_TITLE}</h4>
              {decided && led !== null ? (
                <p
                  role="status"
                  {...(ledTo === "" ? LED_TO : {})}
                  className={cn("text-sm", LED_RING)}
                >
                  {wireDecidedMeanwhile(led.length)}
                </p>
              ) : null}
              {proposalsError !== null && proposals === null ? (
                <div {...(led !== null ? LED_TO : {})} className={cn(led !== null && LED_RING)}>
                  <NotRead what="Proposals" onAgain={() => setProposalsTurn((n) => n + 1)} />
                </div>
              ) : proposals === null || proposals.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  {proposals === null ? WIRE_PROPOSALS_READING : WIRE_PROPOSALS_EMPTY}
                </p>
              ) : (
                <div className="space-y-3">
                  {proposals.map((proposal) => (
                    <ProposalCard
                      key={proposal.proposalId}
                      proposal={proposal}
                      ledTo={proposal.proposalId === ledTo}
                    />
                  ))}
                </div>
              )}
            </div>
          ) : led !== null ? (
            <p role="status" {...LED_TO} className={cn("text-sm", LED_RING)}>
              {settings.lockHolder !== null
                ? wireLockSentence(settings.lockHolder)
                : WIRE_NOT_SHOWN}
            </p>
          ) : null}
        </>
      ) : null}
    </section>
  );
}
