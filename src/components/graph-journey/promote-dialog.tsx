/**
 * Door to the session promotion panel from the river map (story 2.6, C2-REQ-15):
 * opened lazily from a session folder's node or from a saved conversation node inside one,
 * preserving every behaviour of `PromotePanel` and the focus & Escape rules of its sibling
 * map dialogs (`BundleDialog`, `LeaveOutDialog`, `RulesDialog`).
 */
import { ArrowUpRight, Loader2, X } from "lucide-react";
import { type ComponentType, useCallback, useEffect, useId, useRef, useState } from "react";
import { GivenUp } from "@/hooks/use-kept-field";
import { logFailure } from "@/lib/failure";
import { sentenceOf } from "./core-sentence";
import type { JourneyActionDialogProps, JourneyActionRequest } from "./journey-action-dialog";
import type { JourneyPromoteShell, PromotePanelProps } from "./shell-port";
import "./promote-dialog.css";

const logPromote = logFailure("journey.promote");

/** Mounted by the map in place of its other dialogs, for a request of this kind alone. */
export function PromoteDialog({ request, promote, onClose }: JourneyActionDialogProps) {
  if (request?.kind !== "promote" || promote === undefined) return null;
  return <Opened request={request} promote={promote} onClose={onClose} />;
}

function Opened({
  request,
  promote,
  onClose,
}: {
  request: Extract<JourneyActionRequest, { kind: "promote" }>;
  promote: JourneyPromoteShell;
  onClose(): void;
}) {
  const id = useId();
  const closeRef = useRef<HTMLButtonElement>(null);
  const [Panel, setPanel] = useState<ComponentType<PromotePanelProps> | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  const isGivenUp = useRef(false);
  const close = useCallback(() => {
    isGivenUp.current = true;
    onClose();
  }, [onClose]);

  // Focus moves into the dialog on open and returns to where it was on close, matching sibling dialogs.
  useEffect(() => {
    const before = document.activeElement;
    closeRef.current?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected) {
        requestAnimationFrame(() => before.focus());
      }
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      close();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [close]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` retries loading the lazy chunk.
  useEffect(() => {
    let live = true;
    setError(null);
    void promote.panel().then(
      (loaded) => {
        if (live) setPanel(() => loaded);
      },
      (raw: unknown) => {
        logPromote(raw);
        if (live)
          setError(sentenceOf(raw, "keeper could not open the promotion panel. Try again."));
      },
    );
    return () => {
      live = false;
    };
  }, [promote, attempt]);

  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        className="journey-action-dialog journey-promote-dialog"
        data-testid="journey-promote-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="journey-action-head">
          <h2 id={`${id}-title`} className="journey-action-title">
            <ArrowUpRight className="size-4 shrink-0" aria-hidden />
            <span>Promote from “{request.sessionTitle}”</span>
          </h2>
          <button
            ref={closeRef}
            type="button"
            className="journey-action-close"
            aria-label="Close"
            onClick={close}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <div className="journey-action-body journey-promote-body">
          {Panel !== null ? (
            <GivenUp value={isGivenUp}>
              <Panel rootId={request.rootId} sessionId={request.sessionId} />
            </GivenUp>
          ) : error !== null ? (
            <div className="space-y-2">
              <p className="journey-action-error" role="alert">
                {error}
              </p>
              <button
                type="button"
                className="journey-action-btn"
                onClick={() => setAttempt((n) => n + 1)}
              >
                Try again
              </button>
            </div>
          ) : (
            <p className="journey-action-hint" role="status">
              <Loader2 className="size-3.5 journey-spin" aria-hidden />
              Loading promotion panel…
            </p>
          )}
        </div>
        <footer className="journey-action-foot">
          <button type="button" className="journey-action-btn" onClick={close}>
            Close
          </button>
        </footer>
      </div>
    </div>
  );
}
