/**
 * A place leaves as an OKF bundle (graph-modules E06 S6, D-96), from "Export as a bundle…" in its menu:
 * the person chooses a folder of this computer and presses Export. A chunk of its own, asked for by that
 * press, and only in keeper's app window: no other door has the operation.
 *
 * Which folder will do, what is in the bundle and what is not are Rust's (`keeper-graph/src/export.rs`);
 * what it says stands here as it is. An export goes on when the dialog is closed.
 *
 * The first press of Export only looks: does the place hold what is private, the person says whether that
 * goes along before anything is written (D-99). Where nothing is private they are asked nothing.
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
/** How long a press counts for nothing once the question stands there: it was the second of two quick ones. */
const QUICK_MS = 500;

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
  const [busy, setBusy] = useState<"look" | "write" | null>(null);
  /** What a look found private in the place; none was made yet. */
  const [found, setFound] = useState<GraphExportOutput | null>(null);
  /** What is private goes along. */
  const [along, setAlong] = useState(false);
  /** How the export stands, or how it ended. */
  const [export_, setExport] = useState<GraphExportOutput | null>(null);
  const [error, setError] = useState<string | null>(null);
  const choose = useRef<HTMLButtonElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const without = useRef<HTMLInputElement>(null);
  const askedAt = useRef(Number.NEGATIVE_INFINITY);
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
  const asks = found !== null && found.private_left > 0;
  useEffect(() => {
    if (!asks) return;
    askedAt.current = performance.now();
    without.current?.focus();
  }, [asks]);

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
    if (folder === null || busy !== null) return;
    if (performance.now() - askedAt.current < QUICK_MS) return;
    const { drive, id: collection } = places[at];
    const target = { server: drive.server, domain: drive.domain };
    /** What came of it in the end; null once the dialog is closed. */
    const work = async (as: "look" | "write") => {
      setBusy(as);
      let answer: GraphExportOutput;
      let run: string | undefined;
      do {
        answer = await client.call("graph.export", {
          target,
          collection,
          folder,
          look: as === "look",
          private: along,
          run,
        });
        if (!open.current) return null;
        // What a look found is asked, not told.
        setExport(answer.looked ? null : answer);
        run = answer.run ?? undefined;
      } while (run !== undefined);
      return answer;
    };
    setExport(null);
    setError(null);
    try {
      const looked = found ?? (await work("look"));
      if (looked === null) return;
      if (looked.looked) {
        setFound(looked);
        if (found === null && looked.private_left > 0) {
          setBusy(null);
          return;
        }
        if ((await work("write")) === null) return;
      }
    } catch (raw) {
      logExport(raw);
      if (!open.current) return;
      setError(sentenceOf(raw, "keeper could not say what became of this export."));
    }
    setBusy(null);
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
            <fieldset className="journey-action-drives" disabled={busy !== null || done}>
              <legend className="journey-action-label">Drive</legend>
              {places.map((one, index) => (
                <label key={driveKey(one.drive)}>
                  <input
                    type="radio"
                    name={`${id}-drive`}
                    checked={index === at}
                    onChange={() => {
                      setAt(index);
                      // Another drive's place holds other things.
                      setFound(null);
                      setAlong(false);
                    }}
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
              files as they are, and a listing of each folder. Rules for agents are in it too.
              Nothing in the drive changes.
            </p>
            <div className="journey-bundle-folder">
              <button
                ref={choose}
                type="button"
                className="journey-action-btn"
                disabled={busy !== null || done}
                onClick={() => void pickOne()}
              >
                <FolderOpen className="size-3.5" aria-hidden />
                {folder === null ? "Choose a folder…" : "Choose another…"}
              </button>
              <span className="journey-bundle-path">
                {folder ?? "An empty one, outside your drives"}
              </span>
            </div>
            {asks && (
              <fieldset className="journey-action-drives" disabled={busy !== null || done}>
                <legend className="journey-action-label">{found.sentence}</legend>
                <label>
                  <input
                    ref={without}
                    type="radio"
                    name={`${id}-private`}
                    checked={!along}
                    onChange={() => setAlong(false)}
                  />
                  Leave out what is private
                </label>
                <label>
                  <input
                    type="radio"
                    name={`${id}-private`}
                    checked={along}
                    onChange={() => setAlong(true)}
                  />
                  Take it along
                </label>
              </fieldset>
            )}
            {export_ !== null && (busy !== null || done) && (
              <p className="journey-action-hint" role="status">
                {busy !== null && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
                {export_.sentence}
              </p>
            )}
            {busy === "write" && export_ !== null && (
              <p className="journey-action-hint">It goes on when you close this.</p>
            )}
            {(error !== null || (export_ !== null && busy === null && !done)) && (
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
              disabled={busy !== null || folder === null}
            >
              Export
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}
