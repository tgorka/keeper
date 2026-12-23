/**
 * How the search has a stone's folder (D-60), from "Leave out of the search…" in its menu: in full,
 * by its words alone, or by its name alone. A chunk of its own, asked for by that press.
 *
 * The folder of a stone that several drives have is each drive's own to leave out. What stands above
 * it in the drive's list is said and not changed here, `temp` is never searched, and nothing here
 * deletes a file. Every count and refusal is Rust's (`useLeftOut`).
 */
import { Loader2, Search, X } from "lucide-react";
import { type FormEvent, useCallback, useEffect, useId, useRef, useState } from "react";
import { filesLabel, LEAVES_LABEL, type LeftOutPort, useLeftOut } from "@/hooks/use-left-out";
import type { DomainVm } from "@/lib/core/gen/operations";
import type { SearchLeaves } from "@/lib/ipc/gen/SearchLeaves";
import type { SearchPlaceVm } from "@/lib/ipc/gen/SearchPlaceVm";
import { DriveMark } from "./drive-marks";
import type { JourneyActionDialogProps, JourneyActionRequest } from "./journey-action-dialog";
import "./leave-out-dialog.css";

const CHOICES = ["all", "words", "name"] as const satisfies readonly SearchLeaves[];
/** How much each leaves, to tell what a folder above has taken away already. */
const MUCH: Record<SearchLeaves, number> = { nothing: 0, name: 1, words: 2, all: 3 };

/** Why there is nothing to choose for this folder; `null` when there is. */
function without(place: SearchPlaceVm | null): string | null {
  if (place === null) return "This drive keeps no folder for it, so there is nothing to leave out.";
  if (place.folder === "") return "This is the whole drive. Leave out one of its folders instead.";
  if (place.leaves === "nothing") return "temp is never searched, and no setting changes that.";
  return null;
}

/** Mounted by the map in place of its other dialogs, for a request of this kind alone. */
export function LeaveOutDialog({ request, leftOut, ...props }: JourneyActionDialogProps) {
  if (request?.kind !== "leave-out" || leftOut === undefined) return null;
  return <Asked request={request} port={leftOut} domain={props.domain} onClose={props.onClose} />;
}

function Asked({
  request,
  port,
  domain: only,
  onClose,
}: {
  request: Extract<JourneyActionRequest, { kind: "leave-out" }>;
  port: LeftOutPort;
  /** The drive of a request that names no place. */
  domain: DomainVm;
  onClose(): void;
}) {
  const id = useId();
  const places = request.places ?? [];
  const [at, setAt] = useState(0);
  const domain = (places[at]?.drive ?? only).domain;
  const left = useLeftOut(port, true, domain, places[at]?.id ?? request.node.id);
  const drive = left.drives?.[0] ?? null;
  const place = drive?.place ?? null;
  const [picked, setPicked] = useState<SearchLeaves | null>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const busy = useRef(false);
  busy.current = left.busy;

  const close = useCallback(() => {
    if (!busy.current) onClose();
  }, [onClose]);

  // The focus goes back to where it was, as with every dialog of the map.
  useEffect(() => {
    const before = document.activeElement;
    cancel.current?.focus();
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

  const nothing = drive === null ? null : without(place);
  const choice = picked ?? place?.leaves ?? "all";
  const above = place?.above ?? null;
  const fixed = drive?.fixed ?? null;

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (place === null || left.busy || picked === null || picked === place.leaves) return;
    const after = await left.change(domain, {
      kind: "line",
      line: place.folder,
      leaves: picked,
    });
    setPicked(null);
    // What it says is read before the dialog goes.
    if (after !== null && after.said === null) {
      busy.current = false;
      onClose();
    }
  };

  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        className="journey-action-dialog"
        data-testid="journey-leave-out-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="journey-action-head">
          <h2 id={`${id}-title`} className="journey-action-title">
            <Search className="size-4 shrink-0" aria-hidden />
            <span>How “{request.node.title}” is searched</span>
          </h2>
          <button
            type="button"
            className="journey-action-close"
            aria-label="Cancel"
            disabled={left.busy}
            onClick={close}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <form onSubmit={save} className="journey-action-form">
          {places.length > 1 && (
            <fieldset className="journey-action-drives" disabled={left.busy}>
              <legend className="journey-action-label">Drive</legend>
              {places.map((one, index) => (
                <label key={`${one.drive.server} ${one.drive.domain}`}>
                  <input
                    type="radio"
                    name={`${id}-drive`}
                    checked={index === at}
                    onChange={() => {
                      setAt(index);
                      setPicked(null);
                    }}
                  />
                  <DriveMark drive={one.drive} />
                  {one.drive.domain}
                </label>
              ))}
            </fieldset>
          )}
          <div className="journey-action-body">
            {drive === null && left.failed === null && (
              <p className="journey-action-hint">
                <Loader2 className="size-3.5 journey-spin" aria-hidden />
                {left.drives === null ? "Counting the files…" : "This drive is not on this device."}
              </p>
            )}
            {nothing !== null && <p className="journey-action-hint">{nothing}</p>}
            {place !== null && nothing === null && (
              <>
                <p className="journey-action-hint">
                  {place.folder}, {filesLabel(place.files)}
                </p>
                <fieldset
                  className="journey-leave-out"
                  disabled={left.busy || fixed !== null || left.drives === null}
                >
                  <legend className="sr-only">How it is found</legend>
                  {CHOICES.map((one) => (
                    <label key={one}>
                      <input
                        type="radio"
                        name={`${id}-leaves`}
                        checked={choice === one}
                        disabled={above !== null && MUCH[one] > MUCH[above.leaves]}
                        onChange={() => setPicked(one)}
                      />
                      {LEAVES_LABEL[one]}
                    </label>
                  ))}
                </fieldset>
                {above !== null && (
                  <p className="journey-action-hint">
                    {above.line} is left out already, and this folder with it. Settings has the
                    list.
                  </p>
                )}
                <p className="journey-action-hint">
                  {fixed ?? "It is for this drive on every device. No file is deleted."}
                </p>
              </>
            )}
            {drive?.said != null && (
              <p className="journey-action-hint" role="status">
                {drive.said}
              </p>
            )}
            {left.failed !== null && (
              <p className="journey-action-error" role="alert">
                {left.failed}
              </p>
            )}
          </div>
          <footer className="journey-action-foot">
            <button
              ref={cancel}
              type="button"
              className="journey-action-btn"
              disabled={left.busy}
              onClick={close}
            >
              Close
            </button>
            <button
              type="submit"
              hidden={place === null || nothing !== null || fixed !== null}
              className="journey-action-btn journey-action-btn-primary"
              disabled={left.busy || picked === null || picked === place?.leaves}
            >
              {left.busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
              Save
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}
