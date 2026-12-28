/**
 * Settings section for keeper's local socket (story 123.4, UX-DR-E123-1):
 * renders the enable switch, domain reach list, write mode selector, egress
 * notice, three honest-limit lines, and the list where wire-made proposals are
 * approved or rejected. Absent on the reduced-capability (phone/tablet) tier
 * and on builds where the wire IPC commands answer `unsupported` (AD-179).
 */
import { useEffect, useId, useRef, useState } from "react";
import { HandIn, NotShown, OperationsRecord } from "@/components/settings/change-record";
import { DecideChange } from "@/components/settings/decide-change";
import { Button } from "@/components/ui/button";
import { TOO_LARGE, whyKept } from "@/lib/changes/words";
import { logFailure } from "@/lib/failure";
import type { WireProposalVm, WireReachVm, WireSettingsVm, WireVaultVm } from "@/lib/ipc/client";
import {
  wireProposalsSubscribe,
  wireProposalsUnsubscribe,
  wireSettingsGet,
  wireSettingsSet,
} from "@/lib/ipc/client";
import { openChange } from "@/lib/open-change";
import { canLandOnRiverNow } from "@/lib/places/requested-place";
import { useRiverState } from "@/lib/room/river-state";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { keyOf } from "@/lib/stores/proposed-changes";
import { wireReachChanged } from "@/lib/stores/wire-reach";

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
export const WIRE_PROPOSALS_NOT_READ =
  "The proposals could not be read just now, and what stands here may be old. keeper goes on trying.";
/** The way to the stone where each is said in plain words. */
export const WIRE_ON_THE_MAP = "Decide them on the map";
/** The badge of a file put through the socket and kept as a proposal (123.7). */
export const WIRE_FILE_KIND = "file";
/** The badge of a result a program handed in, and what approving it does (D-80). */
export const WIRE_HAND_IN_KIND = "result";
const WRITE_MODES = ["refuse", "propose", "apply"] as const;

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

function ProposalCard({ proposal }: { proposal: WireProposalVm }) {
  const card = useRef<HTMLElement>(null);
  const isFile = proposal.module === "files";
  const isOpen = proposal.status === "open";
  const kept = isOpen ? whyKept(proposal) : null;

  return (
    <article
      ref={card}
      aria-label={`${isFile ? "File proposal" : "Proposal"} ${proposal.proposalId}`}
      className="space-y-2 rounded-md border border-border p-3"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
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
      {kept !== null ? <p className="text-xs text-held">{kept}</p> : null}
      {proposal.handIn === undefined ? null : <HandIn handIn={proposal.handIn} />}
      <OperationsRecord proposal={proposal} />
      <NotShown proposal={proposal} />
      {isOpen && proposal.leftOut ? <p className="text-held text-sm">{TOO_LARGE}</p> : null}
      <DecideChange key={keyOf(proposal)} proposal={proposal} card={card} />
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
  const onMap = useRiverState() === "there" && canLandOnRiverNow();
  const isReduced = useIsReducedCapabilityPlatform();
  const headingId = useId();
  const groupsHeadingId = useId();
  const writesHeadingId = useId();
  const surfacesSentenceId = useId();
  const webSentenceId = useId();
  const [settings, setSettings] = useState<WireSettingsVm | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [proposals, setProposals] = useState<Array<WireProposalVm>>([]);
  /** Why the list may not be how things are now. */
  const [listFailed, setListFailed] = useState<string | null>(null);
  /** How often the person asked for the list again. */
  const [turn, setTurn] = useState(0);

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
  }, [isReduced, open]);

  const enabled = settings?.enabled ?? false;
  // Not this keeper's lock: its proposals and switches are the holder's.
  const locked = (settings?.lockHolder ?? null) !== null;

  // biome-ignore lint/correctness/useExhaustiveDependencies: `turn` listens anew.
  useEffect(() => {
    if (isReduced || !open || !enabled || locked) {
      setProposals([]);
      setListFailed(null);
      return;
    }
    let active = true;
    let subscriptionId: string | null = null;
    wireProposalsSubscribe((list) => {
      if (active) {
        setProposals(list.entries);
        setListFailed(list.failed ?? null);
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
          setError(errorMessage(err));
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
  }, [isReduced, open, enabled, locked, turn]);

  if (isReduced || !open || unsupported || (settings === null && error === null)) {
    return null;
  }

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

  const ownDomains = settings?.domains.filter((entry) => !entry.group) ?? [];
  const groupDomains = settings?.domains.filter((entry) => entry.group) ?? [];

  return (
    <section aria-labelledby={headingId} className="space-y-4">
      <h3 id={headingId} className="text-sm font-semibold">
        {WIRE_TITLE}
      </h3>
      {error !== null ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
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
              {listFailed !== null ? (
                <p role="alert" className="text-destructive text-sm">
                  {WIRE_PROPOSALS_NOT_READ} {listFailed}{" "}
                  <Button type="button" variant="outline" onClick={() => setTurn((at) => at + 1)}>
                    Try again
                  </Button>
                </p>
              ) : null}
              {proposals.length === 0 ? (
                listFailed !== null ? null : (
                  <p className="text-sm text-muted-foreground">{WIRE_PROPOSALS_EMPTY}</p>
                )
              ) : (
                <div className="space-y-3">
                  {/* Without a map it would lead back here. */}
                  {onMap && (
                    <Button type="button" variant="outline" onClick={() => openChange(null)}>
                      {WIRE_ON_THE_MAP}
                    </Button>
                  )}
                  {proposals.map((proposal) => (
                    <ProposalCard key={proposal.proposalId} proposal={proposal} />
                  ))}
                </div>
              )}
            </div>
          ) : null}
        </>
      ) : null}
    </section>
  );
}
