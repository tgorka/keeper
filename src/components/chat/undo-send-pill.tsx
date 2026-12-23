/**
 * Undo-Send pill(s) (Story 8.3, FR-46, UX-DR6).
 *
 * A floating pill above the composer for each held send in the open Chat, stacked
 * oldest-first. Each pill shows a radial SVG countdown ring computed from
 * `dispatchAtMs - Date.now()` via a shared 1 s interval, labelled "Sending in Ns —
 * Undo". Under `motion-reduce` the ring animation is suppressed and only the numeric
 * seconds render (no `motion-safe:` ring). The remaining count is announced to
 * VoiceOver **once** on mount (`aria-live="polite"`), not per second.
 *
 * Clicking a pill's Undo — or pressing `⌘⇧Z` while focus is inside this conversation
 * and it has a pending hold (undoes the OLDEST) — calls `cancelHeldSend` and restores
 * the returned body into the conversation's composer as a draft. `⌘⇧Z` is a LOCAL
 * keydown scoped to this conversation (not a global command registry — that is Epic
 * 9): the notes view mounts a conversation beside an editor whose own `⌘⇧Z` is redo,
 * and a keystroke another handler already took is never a second command here. `⌘Z`
 * is left to the composer's own text-undo.
 *
 * Held state is a pure mirror of the Rust `outbox` stream (`useHeldSends`); the row
 * disappears from this list when the scheduler dispatches it or the user undoes it.
 */
import { type RefObject, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { readChord } from "@/lib/chord";
import type { HeldSendVm } from "@/lib/ipc/client";
import type { HeldStuck } from "@/lib/ipc/gen/HeldStuck";
import { useConversationStores } from "@/lib/stores/conversation-stores";
import { outboxStore, undoHeldSend, useHeldSends } from "@/lib/stores/outbox";

/** Whole seconds remaining until `dispatchAtMs`, clamped at 0 (never negative). */
function secondsLeft(dispatchAtMs: number, now: number): number {
  return Math.max(0, Math.ceil((dispatchAtMs - now) / 1000));
}

interface UndoSendPillProps {
  accountId: string;
  roomId: string;
  /** The conversation's root: `⌘⇧Z` counts only while focus is inside it. */
  scope: RefObject<HTMLElement | null>;
}

/**
 * The stack of undo-send pills for the open Chat. Renders nothing when the Chat has no
 * held sends. Owns the shared 1 s tick and the `⌘⇧Z` keydown for the oldest hold.
 */
export function UndoSendPill({ accountId, roomId, scope }: UndoSendPillProps) {
  const held = useHeldSends(accountId, roomId);
  const silent = useStore(outboxStore, (state) => state.silent.has(accountId));
  const stores = useConversationStores();
  // One shared tick drives every pill's countdown so N pills don't run N intervals.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (held.length === 0) {
      return;
    }
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [held.length]);

  const undo = useCallback(
    // The shared undo effect (Story 8.4): cancel is idempotent in Rust (an
    // already-dispatched row returns ""); it only restores on a non-empty body. This is
    // the same helper the timeline Delete affordance on a held bubble calls, so the two
    // cannot drift.
    (id: string) => void undoHeldSend(accountId, roomId, id, stores),
    [accountId, roomId, stores],
  );

  // `⌘⇧Z` undoes the OLDEST pending hold for this conversation. Held is oldest-first,
  // so index 0 is the oldest. `⌘Z` is left alone (composer text-undo). The listener is
  // on `window` but scoped to this conversation: only while focus is inside its root —
  // not in the note editor beside the dock (whose ⌘⇧Z is redo), not in a modal (it
  // portals out of the root), not in another conversation's pill — and never for a
  // keystroke a handler before it already took (`defaultPrevented`).
  const heldRef = useRef(held);
  heldRef.current = held;
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const { mod } = readChord(e);
      if (!mod || !e.shiftKey || (e.key !== "z" && e.key !== "Z") || e.defaultPrevented) {
        return;
      }
      const root = scope.current;
      const active = document.activeElement;
      if (root === null || active === null || !root.contains(active)) {
        return;
      }
      const oldest = heldRef.current[0];
      if (oldest !== undefined) {
        e.preventDefault();
        void undo(oldest.id);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [undo, scope]);

  if (held.length === 0 && !silent) {
    return null;
  }

  return (
    <div className="mb-2 flex flex-col gap-1.5" data-testid="undo-send-pill-stack">
      {silent && (
        <p role="status" className="px-1 text-muted-foreground text-xs">
          {SENDS_NOTHING}
        </p>
      )}
      {held.map((row) => (
        <PillRow key={row.id} row={row} now={now} onUndo={undo} />
      ))}
    </div>
  );
}

/** What is said while the account sends nothing, not even what shows as on its way. */
export const SENDS_NOTHING =
  "Nothing is sent on this account for now: keeper couldn't make sure that what waits goes out encrypted. It keeps trying.";

/** Why a held message did not leave, and what the person can do (D-53). */
export const HELD_STUCK: Record<HeldStuck, string> = {
  answeredGone:
    "Not sent: the message this replies to is gone, so keeper can't tell where the reply belongs. Undo puts it back in the composer.",
  answeredUnread:
    "Not sent yet: keeper couldn't read the message this replies to. It keeps trying; Undo puts it back in the composer.",
  notSure:
    "Not sent yet: keeper couldn't make sure that this goes out encrypted. It keeps trying; Undo puts it back in the composer.",
  notEncrypted:
    "Not sent: this group was made encrypted, and the server now says it isn't, so whoever runs it could read this. Undo puts it back in the composer.",
};

interface PillRowProps {
  row: HeldSendVm;
  now: number;
  onUndo: (id: string) => void;
}

/** Ring geometry: a small circle whose stroke dash encodes the countdown fraction. */
const RING_RADIUS = 8;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

function PillRow({ row, now, onUndo }: PillRowProps) {
  const remaining = secondsLeft(row.dispatchAtMs, now);
  // Total window in seconds (held → dispatch), used for the ring's swept fraction.
  const total = useMemo(
    () => Math.max(1, Math.round((row.dispatchAtMs - row.heldAtMs) / 1000)),
    [row.dispatchAtMs, row.heldAtMs],
  );
  const fraction = Math.min(1, Math.max(0, remaining / total));
  // Announce the countdown to VoiceOver ONCE on mount (not per second): a stable
  // per-row live region seeded with the initial remaining seconds. Later ticks update
  // the visible number but not this announced value.
  const announced = useRef(`Sending in ${remaining} seconds`);

  // No count: nothing is about to leave.
  if (row.stuck !== undefined) {
    return (
      <div
        className="flex items-start gap-2 self-start rounded-md border border-held/40 bg-held/10 px-3 py-1.5"
        data-testid="undo-send-pill"
      >
        <span role="status" className="text-held text-xs">
          {HELD_STUCK[row.stuck]}
        </span>
        <UndoButton onClick={() => onUndo(row.id)} />
      </div>
    );
  }

  return (
    <div
      className="flex items-center gap-2 self-start rounded-full border border-held/40 bg-held/10 px-3 py-1"
      data-testid="undo-send-pill"
    >
      {/* Announce-once region: seeded on mount, never re-computed per tick. */}
      <span className="sr-only" aria-live="polite">
        {announced.current}
      </span>
      {/* Radial ring under motion-safe; numeric-only under motion-reduce. */}
      <span className="relative inline-flex h-5 w-5 items-center justify-center motion-reduce:hidden">
        <svg className="-rotate-90 h-5 w-5" viewBox="0 0 20 20" aria-hidden="true">
          <circle
            cx="10"
            cy="10"
            r={RING_RADIUS}
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            className="text-held/25" /* design-allow opacity: a gauge TRACK, not text — the filled arc carries the count, and a full-strength track reads as a full ring */
          />
          <circle
            cx="10"
            cy="10"
            r={RING_RADIUS}
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            className="text-held transition-[stroke-dashoffset] duration-1000 ease-linear"
            strokeDasharray={RING_CIRCUMFERENCE}
            strokeDashoffset={RING_CIRCUMFERENCE * (1 - fraction)}
          />
        </svg>
        <span
          className="figures absolute inset-0 flex items-center justify-center text-meta text-held"
          aria-hidden="true"
        >
          {remaining}
        </span>
      </span>
      <span className="figures text-held text-xs">Sending in {remaining}s</span>
      <UndoButton onClick={() => onUndo(row.id)} />
    </div>
  );
}

function UndoButton({ onClick }: { onClick: () => void }) {
  return (
    <button
      type="button"
      className="rounded-full font-medium text-held text-xs underline underline-offset-2 hover:no-underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-held"
      onClick={onClick}
      data-testid="undo-send-button"
    >
      Undo
    </button>
  );
}
