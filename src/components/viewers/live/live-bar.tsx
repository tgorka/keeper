/**
 * Live collaborative file presence strip, plain-English status notices, and quiet screen-reader
 * announcements (story 6.6, C6-REQ-14, -15).
 *
 * Rules honoured here:
 * - "One person alone notices no difference": when `state.status === "live"`, `peers.length === 0`,
 *   and there is no warning/offline/no_eligible_writer notice, renders `null` (nothing at all!).
 * - "A server that does not know live files yet (then nothing at all is offered)": when
 *   `state.status === "unsupported"` or `"unavailable"`, renders `null`.
 * - Screen reader announcements (`aria-live="polite"`) fire ONLY when people join/leave or live
 *   status changes — NEVER on cursor movement or typing, preventing SR noise.
 */
import "./live-cursors.css";
import { useEffect, useRef, useState } from "react";
import { peerColorFor } from "./live-colors";
import type { LiveFileState } from "./types";

export interface LiveStatusBarProps {
  readonly state: LiveFileState | null;
  readonly onSave?: () => void;
}

export function LiveStatusBar({ state, onSave }: LiveStatusBarProps): React.ReactElement | null {
  const [announcement, setAnnouncement] = useState("");
  const prevPeersRef = useRef<Map<string, string>>(new Map());
  const prevStatusRef = useRef<string | null>(null);

  // Quiet screen-reader announcer: announces ONLY joins, leaves, and status/warning changes.
  useEffect(() => {
    if (state === null || state.status === "unsupported" || state.status === "unavailable") {
      prevPeersRef.current = new Map();
      prevStatusRef.current = null;
      return;
    }

    const nextPeers = new Map<string, string>();
    for (const p of state.peers) {
      nextPeers.set(`${p.actorId}:${p.clientId}`, p.displayName);
    }

    const joined: string[] = [];
    const left: string[] = [];
    for (const [key, name] of nextPeers) {
      if (!prevPeersRef.current.has(key)) joined.push(name);
    }
    for (const [key, name] of prevPeersRef.current) {
      if (!nextPeers.has(key)) left.push(name);
    }
    prevPeersRef.current = nextPeers;

    const statusKey = `${state.status}|${state.role}|${state.noEligibleWriter}|${state.roleLost}|${state.message ?? ""}`;
    const statusChanged = prevStatusRef.current !== null && prevStatusRef.current !== statusKey;
    prevStatusRef.current = statusKey;

    const parts: string[] = [];
    if (joined.length === 1) {
      parts.push(`${joined[0]} joined live editing.`);
    } else if (joined.length > 1) {
      parts.push(`${joined.join(", ")} joined live editing.`);
    }
    if (left.length === 1) {
      parts.push(`${left[0]} left live editing.`);
    } else if (left.length > 1) {
      parts.push(`${left.join(", ")} left live editing.`);
    }
    if (statusChanged && state.message) {
      parts.push(state.message);
    }
    if (parts.length > 0) {
      setAnnouncement(parts.join(" "));
    }
  }, [state]);

  if (state === null || state.status === "unsupported" || state.status === "unavailable") {
    return null;
  }

  const showPeers = state.active && state.peers.length > 0;
  const isWarning =
    state.noEligibleWriter ||
    state.roleLost ||
    state.refusedCode === "files_live.entry_deleted" ||
    state.refusedCode === "files_live.too_large";
  const bannerMessage =
    state.message !== null && state.message.trim() !== "" ? state.message : null;

  // One person alone with no notice sees nothing at all.
  if (!showPeers && bannerMessage === null && announcement === "") {
    return null;
  }

  return (
    <div className="shrink-0" data-testid="live-status-bar">
      {showPeers && (
        <div
          className="flex flex-wrap items-center gap-1.5 border-b bg-muted/30 px-3 py-1 text-xs"
          data-testid="live-peers-strip"
        >
          <span className="text-muted-foreground">
            {state.role === "reader" ? "Watching live with" : "Editing live with"}
          </span>
          <ul className="flex flex-wrap items-center gap-1" aria-label="People in this file">
            {state.peers.map((peer) => {
              const color = peerColorFor(peer.actorId);
              return (
                <li
                  key={`${peer.actorId}:${peer.clientId}`}
                  data-testid="live-peer-chip"
                  data-actor-id={peer.actorId}
                  className="live-peer-chip inline-flex items-center gap-1 rounded-full px-2 py-0.5 font-medium text-[11px] leading-tight"
                  style={
                    {
                      "--live-peer-bg-light": color.bgLight,
                      "--live-peer-fg-light": color.fgLight,
                      "--live-peer-bg-dark": color.bgDark,
                      "--live-peer-fg-dark": color.fgDark,
                    } as React.CSSProperties
                  }
                >
                  <span>{peer.displayName}</span>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {bannerMessage !== null && (
        <div
          className={
            isWarning
              ? "flex flex-wrap items-center gap-2 border-b bg-destructive/10 px-3 py-1.5 text-destructive text-xs"
              : "flex flex-wrap items-center gap-2 border-b bg-muted/40 px-3 py-1.5 text-muted-foreground text-xs"
          }
          role={isWarning ? "alert" : "status"}
          data-testid="live-status-banner"
          data-live-status={state.status}
          data-no-eligible-writer={state.noEligibleWriter ? "true" : undefined}
        >
          <span>{bannerMessage}</span>
          {state.noEligibleWriter && state.role === "editor" && onSave !== undefined && (
            <button
              type="button"
              className="ml-auto rounded border border-current px-2 py-0.5 font-medium text-xs hover:bg-destructive/15"
              onClick={onSave}
            >
              Save now
            </button>
          )}
        </div>
      )}

      {/* Quiet screen-reader region: only join/leave/status transitions, never cursor moves. */}
      <div
        className="sr-only"
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-testid="live-sr-announcer"
      >
        {announcement}
      </div>
    </div>
  );
}
