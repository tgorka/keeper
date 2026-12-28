/**
 * Lazy-loaded modal for items dropped or pasted onto the Inbox or another stone on the River map
 * (Story 4.1: C4-REQ-01..05, INV-1, INV-3).
 *
 * - Asks the person to choose a drive when more than one drive matches (C4-REQ-05).
 * - Streams local files & folders by path through `filesShell.uploadPlan` / `uploadRun` (C4-REQ-02).
 * - Attaches `keeper:target` when dropped on another stone (C4-REQ-03).
 * - Names every item that did not arrive on partial failure (C4-REQ-04).
 * - Uses only Riverlight semantic CSS classes (`journey-action-*`, `check:design`-clean).
 */
import { Globe, Loader2, Upload, X } from "lucide-react";
import { type FormEvent, useCallback, useEffect, useId, useRef, useState } from "react";
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import type { Collide } from "@/lib/ipc/gen/Collide";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadProgressVm } from "@/lib/ipc/gen/UploadProgressVm";
import { classifyAddress } from "@/lib/sources/classify-address";
import type { CreatedItem } from "./drive-actions";
import { actionErrorSentence } from "./drive-actions";
import { DriveMark } from "./drive-marks";
import {
  addAddressToInbox,
  addDroppedFilesToInbox,
  finalizeUploadedPaths,
  type InboxDestination,
  resolveInboxDestination,
} from "./inbox-drop-actions";
import { InboxDropGoogle } from "./inbox-drop-google";
import type { JourneyConnectionsShell, JourneyFilesShell } from "./shell-port";
import type { InboxDropPlace, InboxDropRequest } from "./use-inbox-drop";

export { buildDropRequest, hitDropTarget } from "./inbox-drop-resolve";

export interface InboxDropDialogProps {
  request: InboxDropRequest;
  client: CoreClient;
  filesShell?: JourneyFilesShell;
  connectionsShell?: JourneyConnectionsShell;
  onClose(): void;
  onDone(): void;
}

type Phase =
  | { phase: "choose-drive" }
  | { phase: "planning" }
  | { phase: "collide"; destination: InboxDestination; plan: UploadPlanVm; collide: Collide }
  /** Under way: closing it would not take it back, so it is stopped, and says what went. */
  | { phase: "running"; plan: UploadPlanVm | null; progress: UploadProgressVm | null }
  | { phase: "done"; summary: string; failed: { name: string; why: string }[] }
  | { phase: "address" }
  | { phase: "error"; message: string };

function makeRunId(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
    byte.toString(16).padStart(2, "0"),
  ).join("");
}

const STOP_LOST = "The stop did not arrive, so it goes on. Press it again.";

/** What came of files sent as bytes: added, waiting for review, and not sent or refused. */
function addedSummary(items: readonly CreatedItem[], refused: number): string {
  if (items.length === 0) return "Nothing was added to the inbox.";
  const files = (n: number) => `${n} ${n === 1 ? "file" : "files"}`;
  const reviewed = items.filter(({ proposed }) => proposed === true).length;
  const parts = [
    ...(items.length > reviewed ? [`${files(items.length - reviewed)} added`] : []),
    ...(reviewed > 0 ? [`${files(reviewed)} sent for review`] : []),
    ...(refused > 0 ? [`${refused} not added`] : []),
  ];
  return `${parts.join(", ")}.`;
}

export function InboxDropDialog({
  request,
  client,
  filesShell,
  connectionsShell,
  onClose,
  onDone,
}: InboxDropDialogProps) {
  const titleId = useId();
  const addressId = useId();
  const pageTitleId = useId();
  const multipleDrives = request.places.length > 1;
  const [pickedIndex, setPickedIndex] = useState(0);
  const chosen: InboxDropPlace = request.places[pickedIndex] ?? request.places[0];

  const [state, setState] = useState<Phase>(() =>
    request.kind === "address"
      ? { phase: "address" }
      : multipleDrives
        ? { phase: "choose-drive" }
        : { phase: "planning" },
  );
  const [address, setAddress] = useState(request.kind === "address" ? request.address : "");
  const [pageTitle, setPageTitle] = useState(
    request.kind === "address" ? request.defaultTitle : "",
  );
  const [busy, setBusy] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [stopLost, setStopLost] = useState(false);
  const stopRef = useRef(false);
  const runIdRef = useRef<string | null>(null);
  const aliveRef = useRef(true);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  // Escape closes when not actively uploading.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || busy || state.phase === "running") return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [busy, state.phase, onClose]);

  const executeUpload = useCallback(
    async (
      place: InboxDropPlace,
      sources: string[],
      destination: InboxDestination,
      plan: UploadPlanVm,
      collide: Collide,
    ) => {
      if (filesShell?.uploadRun === undefined) {
        setState({
          phase: "error",
          message: "Path uploads are only available in the desktop app.",
        });
        return;
      }
      const runId = makeRunId();
      runIdRef.current = runId;
      setState({ phase: "running", plan, progress: null });
      try {
        const run = await filesShell.uploadRun(
          place.drive.domain,
          destination.folder.drive,
          destination.folder.path,
          sources,
          collide,
          runId,
          (progress) => {
            if (aliveRef.current && runIdRef.current === runId) {
              setState({ phase: "running", plan, progress });
            }
          },
        );
        const { items, refused } = await finalizeUploadedPaths(
          client,
          place.drive,
          destination,
          run,
        );
        if (!aliveRef.current) return;
        onDone();
        const notices = items.flatMap((item) =>
          item.notice === undefined ? [] : [{ name: item.name, why: item.notice }],
        );
        const failed = [...refused, ...notices];
        if (failed.length === 0 && !run.cancelled && !stopRef.current) {
          onClose();
        } else {
          setState({ phase: "done", summary: run.summary, failed });
        }
      } catch (err: unknown) {
        if (!aliveRef.current) return;
        setState({
          phase: "error",
          message: actionErrorSentence(err, "keeper could not add those items to the inbox."),
        });
      } finally {
        if (runIdRef.current === runId) runIdRef.current = null;
      }
    },
    [client, filesShell, onClose, onDone],
  );

  const startForPlace = useCallback(
    async (place: InboxDropPlace) => {
      if (request.kind === "files") {
        setState({ phase: "running", plan: null, progress: null });
        try {
          const { items, refused } = await addDroppedFilesToInbox(
            client,
            place.drive,
            place.id,
            request.files,
            () => stopRef.current,
          );
          if (!aliveRef.current) return;
          onDone();
          const notices = items.flatMap((item) =>
            item.notice === undefined ? [] : [{ name: item.name, why: item.notice }],
          );
          const failed = [...refused, ...notices];
          if (failed.length === 0 && !stopRef.current) {
            onClose();
          } else {
            setState({ phase: "done", summary: addedSummary(items, refused.length), failed });
          }
        } catch (err: unknown) {
          if (!aliveRef.current) return;
          setState({
            phase: "error",
            message: actionErrorSentence(err, "keeper could not add those files to the inbox."),
          });
        }
        return;
      }

      if (request.kind !== "paths") return;
      if (filesShell?.uploadPlan === undefined || filesShell?.uploadRun === undefined) {
        setState({
          phase: "error",
          message: "Path uploads are only available in the desktop app.",
        });
        return;
      }
      setState({ phase: "planning" });
      try {
        const destination = await resolveInboxDestination(client, place.drive, place.id);
        const plan = await filesShell.uploadPlan(
          place.drive.domain,
          destination.folder.drive,
          destination.folder.path,
          request.sources,
        );
        if (!aliveRef.current) return;
        if (plan.refusal !== null) {
          setState({ phase: "error", message: plan.refusal });
          return;
        }
        const incoming = plan.files + (plan.folders ?? 0);
        if (incoming === 0) {
          const failed = plan.items
            .filter((item) => item.refusal !== null)
            .map((item) => ({ name: item.target, why: item.refusal ?? "Not uploaded." }));
          setState({ phase: "done", summary: plan.summary, failed });
          return;
        }
        if (plan.collisions > 0) {
          setState({ phase: "collide", destination, plan, collide: "keep_both" });
          return;
        }
        await executeUpload(place, request.sources, destination, plan, "keep_both");
      } catch (err: unknown) {
        if (!aliveRef.current) return;
        setState({
          phase: "error",
          message: actionErrorSentence(err, "keeper could not inspect what you dropped."),
        });
      }
    },
    [client, executeUpload, filesShell, onClose, onDone, request],
  );

  // When only one drive matches a paths/files drop, start immediately without an extra click.
  const autoStarted = useRef(false);
  useEffect(() => {
    if (autoStarted.current) return;
    if (request.kind !== "address" && !multipleDrives && chosen !== undefined) {
      autoStarted.current = true;
      void startForPlace(chosen);
    }
  }, [chosen, multipleDrives, request.kind, startForPlace]);

  const keepAsLink = useCallback(async () => {
    if (busy || chosen === undefined) return;
    const classified = classifyAddress(address);
    if (classified === null) {
      setState({ phase: "error", message: "Enter a valid web or program address." });
      return;
    }
    setBusy(true);
    try {
      const added = await addAddressToInbox(client, chosen.drive, classified.address, pageTitle, {
        targetNodeId: chosen.id,
      });
      if (!aliveRef.current || added === null) return;
      onDone();
      if (added.notice !== undefined) {
        setState({
          phase: "done",
          summary: added.sentence || "Added to the inbox.",
          failed: [{ name: added.title, why: added.notice }],
        });
      } else {
        onClose();
      }
    } catch (err: unknown) {
      if (!aliveRef.current) return;
      setState({
        phase: "error",
        message: actionErrorSentence(err, "keeper could not add this address to the inbox."),
      });
    } finally {
      if (aliveRef.current) setBusy(false);
    }
  }, [address, busy, chosen, client, onClose, onDone, pageTitle]);

  const submitAddress = async (event: FormEvent) => {
    event.preventDefault();
    await keepAsLink();
  };

  const classifiedAddress = state.phase === "address" ? classifyAddress(address) : null;
  const googleAddress =
    classifiedAddress?.kind === "google" && connectionsShell !== undefined
      ? classifiedAddress
      : null;

  const heading =
    request.targetTitle !== null
      ? `Add to inbox for ${request.targetTitle}`
      : request.kind === "address"
        ? "Add address to inbox"
        : "Add to inbox";

  const pct =
    state.phase === "running" && state.progress !== null && state.progress.total > 0
      ? Math.floor((state.progress.done * 100) / state.progress.total)
      : null;

  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        className="journey-action-dialog"
        data-testid="inbox-drop-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="journey-action-head">
          <h2 id={titleId} className="journey-action-title">
            {request.kind === "address" ? (
              <Globe className="size-4 shrink-0" aria-hidden />
            ) : (
              <Upload className="size-4 shrink-0" aria-hidden />
            )}
            <span>{heading}</span>
          </h2>
          <button
            type="button"
            className="journey-action-close"
            aria-label="Close"
            disabled={busy || state.phase === "running"}
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>

        {googleAddress !== null && connectionsShell !== undefined ? (
          <InboxDropGoogle
            address={address}
            google={googleAddress.google}
            places={request.places}
            pickedIndex={pickedIndex}
            onPickDrive={setPickedIndex}
            targetTitle={request.targetTitle}
            connectionsShell={connectionsShell}
            busy={busy}
            onBusyChange={setBusy}
            onAddressChange={setAddress}
            onKeepLink={keepAsLink}
            onClose={onClose}
            onDone={onDone}
          />
        ) : state.phase === "address" ? (
          <form onSubmit={(e) => void submitAddress(e)} className="journey-action-form">
            {multipleDrives && (
              <fieldset className="journey-action-drives" disabled={busy}>
                <legend className="journey-action-label">Drive</legend>
                {request.places.map((one, idx) => (
                  <label key={`${one.drive.server} ${one.drive.domain}`}>
                    <input
                      type="radio"
                      name={`${titleId}-drive`}
                      checked={idx === pickedIndex}
                      onChange={() => setPickedIndex(idx)}
                    />
                    <DriveMark drive={one.drive} />
                    {one.drive.domain}
                  </label>
                ))}
              </fieldset>
            )}
            <div className="journey-action-body">
              <label htmlFor={addressId} className="journey-action-label">
                Address
              </label>
              <input
                id={addressId}
                type="text"
                className="journey-action-input"
                value={address}
                disabled={busy}
                spellCheck={false}
                inputMode="url"
                onChange={(e) => setAddress(e.target.value)}
              />
              <label htmlFor={pageTitleId} className="journey-action-label">
                Title
              </label>
              <input
                id={pageTitleId}
                type="text"
                className="journey-action-input"
                value={pageTitle}
                disabled={busy}
                onChange={(e) => setPageTitle(e.target.value)}
              />
              <p className="journey-action-hint">
                {request.targetTitle !== null
                  ? `Waits in the inbox, meant for ${request.targetTitle}.`
                  : "Waits in the inbox."}
              </p>
            </div>
            <footer className="journey-action-foot">
              <button
                type="button"
                className="journey-action-btn"
                disabled={busy}
                onClick={onClose}
              >
                Cancel
              </button>
              <button
                type="submit"
                className="journey-action-btn journey-action-btn-primary"
                disabled={busy || address.trim() === ""}
              >
                {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
                Add to inbox
              </button>
            </footer>
          </form>
        ) : (
          <div className="journey-action-form">
            {state.phase === "choose-drive" && (
              <>
                <fieldset className="journey-action-drives">
                  <legend className="journey-action-label">Choose a drive</legend>
                  {request.places.map((one, idx) => (
                    <label key={`${one.drive.server} ${one.drive.domain}`}>
                      <input
                        type="radio"
                        name={`${titleId}-drive`}
                        checked={idx === pickedIndex}
                        onChange={() => setPickedIndex(idx)}
                      />
                      <DriveMark drive={one.drive} />
                      {one.drive.domain}
                    </label>
                  ))}
                </fieldset>
                <div className="journey-action-body">
                  <p className="journey-action-hint">
                    {request.targetTitle !== null
                      ? `Items will wait in that drive's inbox, meant for ${request.targetTitle}.`
                      : "Items will wait in that drive's inbox."}
                  </p>
                </div>
                <footer className="journey-action-foot">
                  <button type="button" className="journey-action-btn" onClick={onClose}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="journey-action-btn journey-action-btn-primary"
                    onClick={() => void startForPlace(chosen)}
                  >
                    Add to inbox
                  </button>
                </footer>
              </>
            )}

            {state.phase === "planning" && (
              <div className="journey-action-body">
                <p className="journey-action-hint" role="status">
                  <Loader2 className="size-3.5 journey-spin" aria-hidden />
                  Checking what you dropped…
                </p>
              </div>
            )}

            {state.phase === "collide" && (
              <>
                <div className="journey-action-body">
                  <p className="journey-action-hint">{state.plan.summary}</p>
                  <fieldset className="journey-action-drives">
                    <legend className="journey-action-label">
                      {state.plan.question ?? "Some files already exist in the inbox."}
                    </legend>
                    {state.plan.choices.map((choice) => (
                      <label key={choice.choice}>
                        <input
                          type="radio"
                          name={`${titleId}-collide`}
                          checked={state.collide === choice.choice}
                          onChange={() =>
                            setState((cur) =>
                              cur.phase === "collide" ? { ...cur, collide: choice.choice } : cur,
                            )
                          }
                        />
                        <span>
                          <strong>{choice.label}</strong> — {choice.sentence}
                        </span>
                      </label>
                    ))}
                  </fieldset>
                </div>
                <footer className="journey-action-foot">
                  <button type="button" className="journey-action-btn" onClick={onClose}>
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="journey-action-btn journey-action-btn-primary"
                    onClick={() => {
                      if (request.kind === "paths") {
                        void executeUpload(
                          chosen,
                          request.sources,
                          state.destination,
                          state.plan,
                          state.collide,
                        );
                      }
                    }}
                  >
                    Add to inbox
                  </button>
                </footer>
              </>
            )}

            {state.phase === "running" && (
              <>
                <div className="journey-action-body">
                  {state.plan !== null && (
                    <p className="journey-action-hint">{state.plan.summary}</p>
                  )}
                  <p className="journey-action-hint" role="status">
                    <Loader2 className="size-3.5 journey-spin" aria-hidden />
                    {stopping && "Stopping after this file. "}
                    {state.progress === null
                      ? "Uploading…"
                      : pct === null
                        ? state.progress.sentence
                        : `${state.progress.sentence} (${pct}%)`}
                  </p>
                  {stopLost && (
                    <p className="journey-action-error" role="alert">
                      {STOP_LOST}
                    </p>
                  )}
                </div>
                <footer className="journey-action-foot">
                  <button
                    type="button"
                    className="journey-action-btn"
                    disabled={stopping}
                    onClick={() => {
                      stopRef.current = true;
                      setStopping(true);
                      setStopLost(false);
                      if (runIdRef.current !== null) {
                        filesShell?.uploadCancel?.(runIdRef.current).catch((raw: unknown) => {
                          logFailure("river.uploadCancel")(raw);
                          // It goes on: it can be asked again.
                          stopRef.current = false;
                          if (!aliveRef.current) return;
                          setStopping(false);
                          setStopLost(true);
                        });
                      }
                    }}
                  >
                    Stop after this file
                  </button>
                </footer>
              </>
            )}

            {state.phase === "done" && (
              <>
                <div className="journey-action-body">
                  <p className="journey-action-hint" role="status">
                    {state.summary}
                  </p>
                  {state.failed.length > 0 && (
                    <ul aria-label="Items that did not arrive" className="journey-action-error">
                      {state.failed.map((item) => (
                        <li key={`${item.name}:${item.why}`}>
                          {item.name}: {item.why}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
                <footer className="journey-action-foot">
                  <button
                    type="button"
                    className="journey-action-btn journey-action-btn-primary"
                    onClick={onClose}
                  >
                    Close
                  </button>
                </footer>
              </>
            )}

            {state.phase === "error" && (
              <>
                <div className="journey-action-body">
                  <p className="journey-action-error" role="alert">
                    {state.message}
                  </p>
                </div>
                <footer className="journey-action-foot">
                  <button
                    type="button"
                    className="journey-action-btn journey-action-btn-primary"
                    onClick={onClose}
                  >
                    Close
                  </button>
                </footer>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
