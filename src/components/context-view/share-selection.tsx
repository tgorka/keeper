import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Button } from "@/components/ui/button";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import {
  MAX_SELECTION,
  PairedView,
  type Ref,
  type Target,
  validRef,
  validTarget,
} from "@/lib/context-view/paired-view";
import { cn } from "@/lib/utils";

export type ViewPort = Pick<PairedView, "read" | "present" | "disconnect">;
export type ViewPairing = {
  target: Target;
  domainLabel: string;
  recipient: string;
  deviceLabel: string;
  expires_at_ms: number;
  clock?: () => number;
  /** Approved, synchronized references keyed by the adapter's local row identity. */
  refs: ReadonlyMap<string, Ref>;
  onPort: (port: ViewPort | null) => void;
  online?: boolean;
};
export type SelectionRow = { id: string; label: string };
export type ShareSelectionProps = {
  surface: Target["surface"];
  pairing: ViewPairing;
  rows: readonly SelectionRow[];
  onHighlight?: (localId: string | null) => void;
};

const names = { atlas: "Atlas", journey: "Journey", notes: "Notes" };
const ended = {
  closed: "Sharing stopped.",
  offline: "Device offline. Sharing stopped.",
  expired: "Pairing expired.",
  declined: "Selection sharing unavailable.",
};
type End = keyof typeof ended;

function provision(pairing: ViewPairing) {
  const labels = [pairing.domainLabel, pairing.recipient, pairing.deviceLabel];
  if (
    !validTarget(pairing.target) ||
    labels.some((label) => typeof label !== "string" || !label.trim()) ||
    !Number.isSafeInteger(pairing.expires_at_ms) ||
    !Number.isFinite(new Date(pairing.expires_at_ms).getTime())
  )
    return null;
  const refs = new Map<string, Ref>();
  const local = new Map<string, string>();
  for (const [id, ref] of pairing.refs) {
    if (!id || !validRef(ref) || local.has(ref.entry_id)) return null;
    refs.set(id, { ...ref });
    local.set(ref.entry_id, id);
  }
  // Consent can come after a clock rollback. Keep the same time floor from mount
  // for the timer and for synchronous port calls before the timer gets to run.
  const clock = pairing.clock ?? Date.now;
  const start = performance.now();
  const wall = clock();
  return {
    ...pairing,
    target: { ...pairing.target },
    refs,
    local,
    references: (pins: string[]) => pins.flatMap((id) => refs.get(id) ?? []),
    clock: () => Math.max(clock(), wall + (performance.now() - start)),
  };
}

/** The host supplies a fresh pair for a new consent session. Never retarget an existing port. */
export function ShareSelection(props: ShareSelectionProps) {
  return <Session key={props.pairing.target.pair} {...props} />;
}

function Session({ surface, pairing, rows, onHighlight }: ShareSelectionProps) {
  const [grant] = useState(() => provision(pairing));
  const [phase, setPhase] = useState<"idle" | "sharing" | End>("idle");
  const [pins, setPins] = useState<string[]>([]);
  const [allow, setAllow] = useState(false);
  const [highlight, setHighlight] = useState<string | null>(null);
  const marker = useRef<HTMLElement>(null);
  const panel = useRef<HTMLElement>(null);
  const active = useRef<PairedView | null>(null);
  const previous = useRef<string[]>([]);
  const terminal = phase !== "idle" && phase !== "sharing";

  const close = useCallback(() => {
    const view = active.current;
    if (!view) return;
    active.current = null;
    view.close();
    grant?.onPort(null);
  }, [grant]);

  const finish = useCallback(
    (reason: End) => {
      if (reason === "offline") active.current?.disconnect();
      if (reason === "expired") active.current?.expire();
      close();
      setHighlight(null);
      setPhase((current) => (current === "idle" || current === "sharing" ? reason : current));
    },
    [close],
  );

  useLayoutEffect(() => {
    if (terminal) return;
    const owner = panel.current?.ownerDocument.defaultView;
    const offline = () => finish("offline");
    const hide = () => finish("closed");
    owner?.addEventListener("offline", offline);
    owner?.addEventListener("pagehide", hide);
    return () => {
      owner?.removeEventListener("offline", offline);
      owner?.removeEventListener("pagehide", hide);
      close();
    };
  }, [close, finish, terminal]);

  useLayoutEffect(() => {
    if (terminal || !grant) return;
    let timer: ReturnType<typeof setTimeout>;
    const checkExpiry = () => {
      const remaining = grant.expires_at_ms - grant.clock();
      if (!(remaining > 0)) finish("expired");
      else timer = setTimeout(checkExpiry, Math.min(Math.ceil(remaining), 2_147_483_647));
    };
    checkExpiry();
    return () => clearTimeout(timer);
  }, [grant, finish, terminal]);

  const eligible = new Map<string, string>();
  for (const { id, label } of rows) {
    const ref = grant?.refs.get(id);
    const current = pairing.refs.get(id);
    if (
      ref &&
      current &&
      validRef(current) &&
      ref.entry_id === current.entry_id &&
      ref.revision === current.revision
    ) {
      eligible.set(id, label.trim() || "Untitled");
    }
  }
  const selected = pins.filter((id) => eligible.has(id));
  const ids = Array.from(eligible.keys()).sort();

  // Commit eligibility with the visible rows, even if only an unpinned row changed.
  useLayoutEffect(() => {
    if (terminal) return;
    const target = pairing.target;
    if (
      !grant ||
      !validTarget(target) ||
      target.surface !== surface ||
      target.surface !== grant.target.surface ||
      target.window !== grant.target.window ||
      target.device !== grant.target.device ||
      pairing.domainLabel !== grant.domainLabel ||
      pairing.recipient !== grant.recipient ||
      pairing.deviceLabel !== grant.deviceLabel ||
      pairing.expires_at_ms !== grant.expires_at_ms
    ) {
      finish("declined");
      return;
    }
    if (pairing.online === false) {
      finish("offline");
      return;
    }
    if (grant.clock() >= grant.expires_at_ms) {
      finish("expired");
      return;
    }
    const changed =
      ids.length !== previous.current.length || ids.some((id, i) => id !== previous.current[i]);
    previous.current = ids;
    if (selected.length !== pins.length) setPins(selected);
    if (changed && active.current) {
      active.current.update(grant.references(selected));
      setHighlight(null);
    }
  });

  useLayoutEffect(() => {
    if (highlight === null) return;
    onHighlight?.(highlight);
    return () => onHighlight?.(null);
  }, [highlight, onHighlight]);

  if (terminal || !grant) {
    return (
      <p role="status" className="border-border border-b px-3 py-2 text-muted-foreground text-xs">
        {terminal ? ended[phase] : ended.declined} Pair again to share.
      </p>
    );
  }

  const toggle = (id: string) => {
    const next = selected.includes(id) ? selected.filter((pin) => pin !== id) : [...selected, id];
    active.current?.update(grant.references(next));
    setPins(next);
    setHighlight(null);
  };

  const share = () => {
    if (
      active.current ||
      !panel.current?.isConnected ||
      !panel.current.ownerDocument.defaultView ||
      panel.current.closest("[hidden],[inert],[aria-hidden=true]")
    )
      return;
    const view = new PairedView({
      target: grant.target,
      allowed: Array.from(grant.refs.values()),
      expires_at_ms: grant.expires_at_ms,
      clock: grant.clock,
      highlight: (ref) => {
        const id = grant.local.get(ref.entry_id);
        if (
          !id ||
          !panel.current?.isConnected ||
          panel.current.closest("[hidden],[inert],[aria-hidden=true]")
        )
          return false;
        flushSync(() => setHighlight(id));
        return marker.current?.isConnected === true;
      },
    });
    view.share(grant.references(selected), allow);
    const result = view.read(null);
    if (result.status !== "ready") {
      finish(result.status === "expired" ? "expired" : "declined");
      return;
    }
    active.current = view;
    flushSync(() => setPhase("sharing"));
    if (active.current !== view) return;
    // Give the host no methods for granting permission or choosing the pins.
    grant.onPort({
      read: (expected) => {
        const reply = view.read(expected);
        if (active.current === view && reply.status === "expired") finish("expired");
        return reply;
      },
      present: (target, intent) => {
        const reply = view.present(target, intent);
        if (
          active.current === view &&
          reply.status === "expired" &&
          view.read(null).status === "expired"
        )
          finish("expired");
        return reply;
      },
      disconnect: () => {
        if (active.current === view) finish("offline");
      },
    });
  };

  const sharing = phase === "sharing";
  return (
    <section
      ref={panel}
      aria-label={`${names[surface]} selection sharing`}
      className="max-h-[40vh] min-w-0 shrink-0 space-y-1 overflow-auto border-border border-b bg-card px-3 py-2 text-card-foreground text-xs [overflow-wrap:anywhere]"
    >
      <div className="sticky top-0 flex flex-wrap items-center justify-between gap-1 bg-card">
        <p role="status" aria-live="polite" aria-atomic="true">
          <strong>
            {sharing ? "Sharing" : "Share"} {names[surface]} selection
          </strong>{" "}
          · {selected.length} pinned
          {highlight !== null && eligible.has(highlight) && (
            <mark ref={marker} className="ml-2 rounded bg-primary px-1 text-primary-foreground">
              Highlighted {eligible.get(highlight)}
            </mark>
          )}
        </p>
        {sharing && (
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => {
              active.current?.stop();
              finish("closed");
            }}
          >
            Stop sharing
          </Button>
        )}
      </div>
      <p>
        Domain <bdi>{grant.domainLabel}</bdi> · Recipient <bdi>{grant.recipient}</bdi> · Device{" "}
        <bdi>{grant.deviceLabel}</bdi> · Expires {new Date(grant.expires_at_ms).toLocaleString()}
      </p>
      <p className="text-muted-foreground">
        Sharing sends stable file IDs, synchronized revisions, the selection revision, expiry and
        target (pair, device, window and view). An authorized comparison can retrieve and cite
        approved synchronized content and approved memories. Drafts and desktop contents stay
        private. While sharing, each change to your pins takes effect immediately.
      </p>
      <fieldset className="min-w-0">
        <legend className="font-medium">Pin files to compare (up to {MAX_SELECTION})</legend>
        {eligible.size === 0 && <p>No synchronized files available in this view.</p>}
        <div className="flex max-h-28 flex-wrap gap-x-3 overflow-auto p-1">
          {Array.from(eligible, ([id, label]) => (
            <label
              key={id}
              className={cn(
                "flex min-h-6 min-w-0 items-center gap-2 rounded px-1",
                highlight === id && "bg-primary text-primary-foreground",
              )}
            >
              <input
                className={FOCUS_RING}
                type="checkbox"
                checked={selected.includes(id)}
                disabled={selected.length >= MAX_SELECTION && !selected.includes(id)}
                onChange={() => toggle(id)}
              />
              <bdi>{label}</bdi>
            </label>
          ))}
        </div>
      </fieldset>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label className="flex min-h-6 items-center gap-2">
          <input
            type="checkbox"
            className={FOCUS_RING}
            disabled={sharing}
            checked={allow}
            onChange={(event) => setAllow(event.target.checked)}
          />
          Allow highlighting
        </label>
        <p className="text-muted-foreground">
          The recipient can highlight a pinned file here only with your permission. They cannot open
          or edit it.
        </p>
        {!sharing && (
          <Button type="button" size="sm" onClick={share}>
            Share selection
          </Button>
        )}
      </div>
    </section>
  );
}
