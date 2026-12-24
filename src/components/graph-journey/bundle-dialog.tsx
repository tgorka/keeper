/**
 * A place leaves as an OKF bundle (graph-modules E06 S6, D-96), from "Export as a bundle…" in its menu:
 * the person chooses a folder of this computer and presses Export. A chunk of its own, asked for by that
 * press, and only in keeper's app window: no other door has the operation.
 *
 * Which folder will do, what is in the bundle and what is not are Rust's (`keeper-graph/src/export.rs`);
 * what it says stands here as it is. An export goes on when the dialog is closed.
 */
import { FolderOpen, Loader2, Package, X } from "lucide-react";
import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphExportOutput } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { driveKey, type Place } from "./atlas";
import { sentenceOf } from "./core-sentence";
import { DriveMark } from "./drive-marks";
import type { JourneyActionDialogProps, JourneyActionRequest } from "./journey-action-dialog";
import "./bundle-dialog.css";

const logExport = logFailure("journey.export");

/** Mounted by the map in place of its other dialogs, for a request of this kind alone. */
export function BundleDialog({ request, pickFolder, ...props }: JourneyActionDialogProps) {
  if (request?.kind !== "export" || pickFolder === undefined) return null;
  return (
    <Asked
      request={request}
      pick={pickFolder}
      client={props.client}
      domain={props.domain}
      onClose={props.onClose}
    />
  );
}

function Asked({
  request,
  pick,
  client,
  domain,
  onClose,
}: {
  request: Extract<JourneyActionRequest, { kind: "export" }>;
  pick(): Promise<string | null>;
  client: CoreClient;
  /** The drive of a request that names no place. */
  domain: DomainVm;
  onClose(): void;
}) {
  const id = useId();
  const [places] = useState<readonly Place[]>(() =>
    request.places !== undefined && request.places.length > 0
      ? request.places
      : [{ drive: domain, id: request.node.id }],
  );
  const [at, setAt] = useState(0);
  const [folder, setFolder] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** How the export stands, or how it ended. */
  const [export_, setExport] = useState<GraphExportOutput | null>(null);
  const [error, setError] = useState<string | null>(null);
  const choose = useRef<HTMLButtonElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const open = useRef(true);

  // The focus goes back to where it was, as with every dialog of the map.
  useEffect(() => {
    const before = document.activeElement;
    choose.current?.focus();
    open.current = true;
    return () => {
      open.current = false;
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
      onClose();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [onClose]);

  const pickOne = async () => {
    try {
      const picked = await pick();
      if (!open.current || picked === null) return;
      setFolder(picked);
      setExport(null);
      setError(null);
    } catch (raw) {
      logExport(raw);
      setError(sentenceOf(raw, "keeper could not open the folder chooser."));
    }
  };

  const start = async (event: FormEvent) => {
    event.preventDefault();
    if (folder === null || busy) return;
    const { drive, id: collection } = places[at];
    const target = { server: drive.server, domain: drive.domain };
    setBusy(true);
    setExport(null);
    setError(null);
    try {
      let run: string | undefined;
      do {
        const answer: GraphExportOutput = await client.call("graph.export", {
          target,
          collection,
          folder,
          run,
        });
        if (!open.current) return;
        setExport(answer);
        run = answer.run ?? undefined;
      } while (run !== undefined);
    } catch (raw) {
      logExport(raw);
      if (!open.current) return;
      setError(sentenceOf(raw, "keeper could not say what became of this export."));
    }
    setBusy(false);
    close.current?.focus();
  };

  const done = export_?.ok === true;
  const left = export_?.left_out ?? [];
  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        className="journey-action-dialog journey-bundle-dialog"
        data-testid="journey-bundle-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="journey-action-head">
          <h2 id={`${id}-title`} className="journey-action-title">
            <Package className="size-4 shrink-0" aria-hidden />
            <span>Export “{request.node.title}”</span>
          </h2>
          <button
            type="button"
            className="journey-action-close"
            aria-label="Close"
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <form onSubmit={start} className="journey-action-form">
          {places.length > 1 && (
            <fieldset className="journey-action-drives" disabled={busy || done}>
              <legend className="journey-action-label">Drive</legend>
              {places.map((one, index) => (
                <label key={driveKey(one.drive)}>
                  <input
                    type="radio"
                    name={`${id}-drive`}
                    checked={index === at}
                    onChange={() => setAt(index)}
                  />
                  <DriveMark drive={one.drive} />
                  {one.drive.domain}
                </label>
              ))}
            </fieldset>
          )}
          <div className="journey-action-body">
            <p className="journey-action-hint">
              A copy for others, in a format any OKF reader knows: a page for each note, the other
              files as they are, and a listing of each folder. Rules for agents and private pages
              are in it too. Nothing in the drive changes.
            </p>
            <div className="journey-bundle-folder">
              <button
                ref={choose}
                type="button"
                className="journey-action-btn"
                disabled={busy || done}
                onClick={() => void pickOne()}
              >
                <FolderOpen className="size-3.5" aria-hidden />
                {folder === null ? "Choose a folder…" : "Choose another…"}
              </button>
              <span className="journey-bundle-path">
                {folder ?? "An empty one, outside your drives"}
              </span>
            </div>
            {export_ !== null && (busy || done) && (
              <p className="journey-action-hint" role="status">
                {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
                {export_.sentence}
              </p>
            )}
            {busy && export_ !== null && (
              <p className="journey-action-hint">It goes on when you close this.</p>
            )}
            {(error !== null || (export_ !== null && !busy && !done)) && (
              <p className="journey-action-error" role="alert">
                {error ?? export_?.sentence}
              </p>
            )}
            {left.length > 0 && (
              <section className="journey-bundle-left" aria-labelledby={`${id}-left`}>
                <h3 id={`${id}-left`}>Not in it, or not as it was: {left.length}</h3>
                {/* A list that scrolls has to be reached by the keyboard. */}
                {/* biome-ignore lint/a11y/noNoninteractiveTabindex: it scrolls */}
                <ul tabIndex={0}>
                  {left.map(({ name, why }, index) => (
                    // biome-ignore lint/suspicious/noArrayIndexKey: the list is said once and stays
                    <li key={index}>
                      <strong>{name}</strong> {why}
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </div>
          <footer className="journey-action-foot">
            <button ref={close} type="button" className="journey-action-btn" onClick={onClose}>
              Close
            </button>
            <button
              type="submit"
              hidden={done}
              className="journey-action-btn journey-action-btn-primary"
              disabled={busy || folder === null}
            >
              Export
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}
