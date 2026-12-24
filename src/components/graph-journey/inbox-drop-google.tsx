/**
 * Follow-or-link choice for a recognised Google address dropped or pasted at the inbox
 * (Story 4.2: C4-REQ-06, C4-REQ-07, C4-REQ-08).
 *
 * Pure over `JourneyConnectionsShell` — imports no `@/lib/ipc/client` or Tauri shell command so
 * the web extension bundle stays clean (`check:web-extension`).
 */
import { Loader2 } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import { isIpcError } from "@/lib/panel-kinds";
import { type GoogleAddress, googleAddressLabel } from "@/lib/sources/google-address";
import {
  buildGoogleFollowChange,
  evaluateFollowOutcome,
  googlePickerNotice,
  inspectGoogleFollow,
  snapshotGoogleDocuments,
} from "@/lib/sources/google-follow";
import { actionErrorSentence } from "./drive-actions";
import { DriveMark } from "./drive-marks";
import type { JourneyConnectionsShell } from "./shell-port";
import type { InboxDropPlace } from "./use-inbox-drop";

const logGoogleFollow = logFailure("journey.inboxDropGoogle");

export interface InboxDropGoogleProps {
  address: string;
  google: GoogleAddress;
  places: readonly InboxDropPlace[];
  pickedIndex: number;
  onPickDrive(index: number): void;
  targetTitle: string | null;
  connectionsShell: JourneyConnectionsShell;
  busy: boolean;
  onBusyChange(busy: boolean): void;
  onAddressChange(value: string): void;
  onKeepLink(): Promise<void>;
  onClose(): void;
  onDone(): void;
}

type FollowState =
  | { phase: "idle" }
  | { phase: "sending"; connectionName: string; domain: string }
  | { phase: "submitted"; connectionName: string; domain: string }
  | { phase: "refused"; sentence: string };

export function InboxDropGoogle({
  address,
  google,
  places,
  pickedIndex,
  onPickDrive,
  targetTitle,
  connectionsShell,
  busy,
  onBusyChange,
  onAddressChange,
  onKeepLink,
  onClose,
  onDone,
}: InboxDropGoogleProps) {
  const fieldId = useId();
  const chosen = places[pickedIndex] ?? places[0];
  const domain = chosen?.drive.domain ?? "";
  const multipleDrives = places.length > 1;

  const [vm, setVm] = useState<ConnectionsVm | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [followState, setFollowState] = useState<FollowState>({ phase: "idle" });
  const snapshotsRef = useRef<Map<string, Map<string, ConnectionDocumentVm>>>(new Map());
  const notifiedDoneRef = useRef(false);
  const aliveRef = useRef(true);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  useEffect(() => {
    let active = true;
    let subId: string | null = null;
    connectionsShell
      .subscribe((next) => {
        if (!active) return;
        for (const drive of next.drives) {
          if (!snapshotsRef.current.has(drive.domain)) {
            snapshotsRef.current.set(drive.domain, snapshotGoogleDocuments(drive));
          }
        }
        setVm(next);
        setLoadError(null);
      })
      .then(
        (opened) => {
          if (active) subId = opened;
          else connectionsShell.unsubscribe(opened).catch(logGoogleFollow);
        },
        (raw: unknown) => {
          if (!active) return;
          if (isIpcError(raw) && raw.code === "unsupported") {
            setVm({ drives: [], shapes: [] });
            return;
          }
          logGoogleFollow(raw);
          setLoadError(
            actionErrorSentence(raw, "What your drives follow could not be read right now."),
          );
        },
      );
    return () => {
      active = false;
      if (subId !== null) connectionsShell.unsubscribe(subId).catch(logGoogleFollow);
    };
  }, [connectionsShell]);

  // Reset per-drive choice when the user switches drives or edits the Google item id.
  const itemKey = `${domain}:${google.include}`;
  const prevKeyRef = useRef(itemKey);
  useEffect(() => {
    if (prevKeyRef.current !== itemKey) {
      prevKeyRef.current = itemKey;
      setSelectedName(null);
      setFollowState({ phase: "idle" });
      notifiedDoneRef.current = false;
    }
  }, [itemKey]);

  const outcome =
    followState.phase === "submitted"
      ? evaluateFollowOutcome(vm, followState.domain, followState.connectionName, google)
      : null;

  useEffect(() => {
    if (outcome?.phase === "followed" && !notifiedDoneRef.current) {
      notifiedDoneRef.current = true;
      onDone();
    }
  }, [outcome?.phase, onDone]);

  const availability = inspectGoogleFollow(vm, loadError, domain, google);
  const label = googleAddressLabel(google);

  const selectedConnection =
    availability.status === "ready"
      ? availability.connections.length === 1
        ? availability.connections[0]
        : (availability.connections.find((one) => one.name === selectedName) ?? null)
      : null;

  const followNow = async () => {
    if (busy || selectedConnection === null || domain === "") return;
    const was =
      snapshotsRef.current.get(domain)?.get(selectedConnection.name) ?? selectedConnection.document;
    const change = buildGoogleFollowChange(selectedConnection.name, was, google);
    if (change === null) {
      // Already included in the snapshot — never add twice.
      setFollowState({ phase: "idle" });
      return;
    }
    onBusyChange(true);
    setFollowState({ phase: "sending", connectionName: selectedConnection.name, domain });
    try {
      const refused = await connectionsShell.change(domain, change);
      if (!aliveRef.current) return;
      if (refused !== null) {
        setFollowState({ phase: "refused", sentence: refused.sentence });
      } else {
        setFollowState({ phase: "submitted", connectionName: selectedConnection.name, domain });
      }
    } catch (err: unknown) {
      if (!aliveRef.current) return;
      logGoogleFollow(err);
      setFollowState({
        phase: "refused",
        sentence: actionErrorSentence(err, "The connection could not be updated."),
      });
    } finally {
      if (aliveRef.current) onBusyChange(false);
    }
  };

  const openNewConnection = () => {
    if (domain === "") return;
    const opened = connectionsShell.leadToNewGoogleConnection({
      domain,
      provider: "google",
      include: google.include,
      address,
      googleKind: google.kind,
    });
    if (opened) onClose();
  };

  // Post-submit status screens (sending / confirming / waiting offline / refused / confirmed).
  if (followState.phase === "sending" || outcome?.phase === "confirming") {
    return (
      <div className="journey-action-form">
        <div className="journey-action-body">
          <p className="journey-action-hint" role="status">
            <Loader2 className="size-3.5 journey-spin" aria-hidden />
            {followState.phase === "sending"
              ? `Sending to ${followState.connectionName}…`
              : outcome?.sentence}
          </p>
          <p className="journey-action-hint">
            keeper will confirm once the server accepts this change.
          </p>
        </div>
        <footer className="journey-action-foot">
          <button type="button" className="journey-action-btn" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button
            type="button"
            className="journey-action-btn"
            disabled={busy}
            onClick={() => void onKeepLink()}
          >
            Keep a link
          </button>
        </footer>
      </div>
    );
  }

  if (outcome?.phase === "followed") {
    return (
      <div className="journey-action-form">
        <div className="journey-action-body">
          <p className="journey-action-hint" role="status">
            {outcome.sentence}
          </p>
          <p className="journey-action-hint">{outcome.pickerNotice}</p>
        </div>
        <footer className="journey-action-foot">
          <button
            type="button"
            className="journey-action-btn journey-action-btn-primary"
            onClick={onClose}
          >
            Done
          </button>
        </footer>
      </div>
    );
  }

  if (outcome?.phase === "waiting") {
    return (
      <div className="journey-action-form">
        <div className="journey-action-body">
          <p className="journey-action-hint" role="status">
            {outcome.sentence}
          </p>
          <p className="journey-action-hint">{outcome.pickerNotice}</p>
        </div>
        <footer className="journey-action-foot">
          <button type="button" className="journey-action-btn" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button
            type="button"
            className="journey-action-btn"
            disabled={busy}
            onClick={() => void onKeepLink()}
          >
            Keep a link
          </button>
        </footer>
      </div>
    );
  }

  if (followState.phase === "refused" || outcome?.phase === "refused") {
    const sentence =
      followState.phase === "refused" ? followState.sentence : (outcome?.sentence ?? "");
    return (
      <div className="journey-action-form">
        <div className="journey-action-body">
          <p className="journey-action-error" role="alert">
            {sentence}
          </p>
          <p className="journey-action-hint">
            You can still keep this address as a link in the inbox.
          </p>
        </div>
        <footer className="journey-action-foot">
          <button type="button" className="journey-action-btn" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button
            type="button"
            className="journey-action-btn journey-action-btn-primary"
            disabled={busy}
            onClick={() => void onKeepLink()}
          >
            {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
            Keep a link
          </button>
        </footer>
      </div>
    );
  }

  const linkHint =
    targetTitle !== null
      ? `Keeping a link puts it in the inbox, meant for ${targetTitle}.`
      : "Keeping a link puts it in the inbox.";

  return (
    <div className="journey-action-form">
      {multipleDrives && (
        <fieldset className="journey-action-drives" disabled={busy}>
          <legend className="journey-action-label">Drive</legend>
          {places.map((one, idx) => (
            <label key={`${one.drive.server} ${one.drive.domain}`}>
              <input
                type="radio"
                name={`${fieldId}-drive`}
                checked={idx === pickedIndex}
                onChange={() => onPickDrive(idx)}
              />
              <DriveMark drive={one.drive} />
              {one.drive.domain}
            </label>
          ))}
        </fieldset>
      )}
      <div className="journey-action-body">
        <label htmlFor={`${fieldId}-addr`} className="journey-action-label">
          Address
        </label>
        <input
          id={`${fieldId}-addr`}
          type="text"
          className="journey-action-input"
          value={address}
          disabled={busy}
          spellCheck={false}
          inputMode="url"
          onChange={(e) => onAddressChange(e.target.value)}
        />
        <p className="journey-action-hint">
          Recognised {label} (<code>{google.include}</code>). Follow it in a Google connection, or
          keep a link?
        </p>

        {availability.status === "loading" && (
          <p className="journey-action-hint" role="status">
            <Loader2 className="size-3.5 journey-spin" aria-hidden />
            Checking Google connections for {domain}…
          </p>
        )}

        {availability.status === "error" && (
          <p className="journey-action-error" role="alert">
            {availability.message}
          </p>
        )}

        {availability.status === "already" && (
          <>
            <p className="journey-action-hint" role="status">
              Already followed by {availability.connection.name} (into{" "}
              {availability.connection.document.target}).
            </p>
            <p className="journey-action-hint">{availability.pickerNotice}</p>
          </>
        )}

        {availability.status === "fixed" && (
          <p className="journey-action-hint" role="status">
            {availability.reason}
          </p>
        )}

        {availability.status === "none" && (
          <>
            <p className="journey-action-hint">
              This drive has no Google connection yet.
              {availability.unreadCount > 0
                ? " Unreadable connections on this drive are left as they stand."
                : ""}
            </p>
            <p className="journey-action-hint">{availability.pickerNotice}</p>
          </>
        )}

        {availability.status === "ready" && (
          <>
            {availability.connections.length === 1 ? (
              <p className="journey-action-hint">
                Follows in {availability.connections[0].name} (
                {availability.connections[0].document.account}, into{" "}
                {availability.connections[0].document.target}).
              </p>
            ) : (
              <fieldset className="journey-action-drives" disabled={busy}>
                <legend className="journey-action-label">Choose a Google connection</legend>
                {availability.connections.map((conn) => (
                  <label key={conn.name}>
                    <input
                      type="radio"
                      name={`${fieldId}-connection`}
                      checked={selectedName === conn.name}
                      onChange={() => setSelectedName(conn.name)}
                    />
                    <span>
                      <strong>{conn.name}</strong> — {conn.document.account}, into{" "}
                      {conn.document.target}
                    </span>
                  </label>
                ))}
              </fieldset>
            )}
            <p className="journey-action-hint">
              {googlePickerNotice(google.kind, selectedConnection ?? undefined)}
            </p>
          </>
        )}

        <p className="journey-action-hint">{linkHint}</p>
      </div>

      <footer className="journey-action-foot">
        <button type="button" className="journey-action-btn" disabled={busy} onClick={onClose}>
          Cancel
        </button>
        <button
          type="button"
          className={
            availability.status === "fixed" ||
            availability.status === "error" ||
            availability.status === "already"
              ? "journey-action-btn journey-action-btn-primary"
              : "journey-action-btn"
          }
          disabled={busy}
          onClick={() => void onKeepLink()}
        >
          {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
          Keep a link
        </button>
        {availability.status === "none" && (
          <button
            type="button"
            className="journey-action-btn journey-action-btn-primary"
            disabled={busy}
            onClick={openNewConnection}
          >
            Connect Google…
          </button>
        )}
        {availability.status === "ready" && (
          <button
            type="button"
            className="journey-action-btn journey-action-btn-primary"
            disabled={busy || selectedConnection === null}
            onClick={() => void followNow()}
          >
            {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
            Follow
          </button>
        )}
      </footer>
    </div>
  );
}
