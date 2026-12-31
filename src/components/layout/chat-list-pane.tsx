/**
 * Chat-list pane: the merged unified inbox (FR-18, AD-8/9/20).
 *
 * Reads the recency-ordered {@link roomsStore} (never sorting), which the shell's
 * one subscription to the Rust-computed merged inbox fills (`use-inbox-subscription.ts`,
 * JP/AD-8), and renders 64 px rows inside a `ScrollArea`. Each row carries its owning
 * account and hue, so selecting one records `{ accountId, roomId }`. A stream-start
 * failure surfaces an honest inline error rather than a silent spinner (AD-21).
 */
import { FilterX, ListFilter, MessagesSquare, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { AgentsWindow } from "@/components/agents/agents-window";
import { ChatRow } from "@/components/chat/chat-row";
import { ChatFilter, useCanFilterChats } from "@/components/layout/chat-filter";
import { FavoritesSection, hydrateFavoritesCollapsed } from "@/components/layout/favorites-section";
import { PinsStrip } from "@/components/layout/pins-strip";
import { type SurfaceRail, useSurfaceColumn } from "@/components/layout/surface-column";
import { Button } from "@/components/ui/button";
import { Kbd } from "@/components/ui/kbd";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Skeleton } from "@/components/ui/skeleton";
import { IconHint } from "@/components/ui/tooltip";
import { askInboxAgain, useInboxStream } from "@/hooks/use-inbox-subscription";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { logFailure, sayFailure } from "@/lib/failure";
import type { InboxRoomVm } from "@/lib/ipc/client";
import {
  archiveRoom,
  chatNotifyModeSet,
  favoriteRoom,
  getFavoritesCollapsed,
  listDrafts,
  markRoomRead,
  markRoomUnread,
  pinRoom,
  setNetworkFilter,
  setSpaceFilter,
  subscribeDraftMirror,
  unarchiveRoom,
  unfavoriteRoom,
  unpinRoom,
  unsubscribeDraftMirror,
} from "@/lib/ipc/client";
import { accountsStore, useAccountsStore } from "@/lib/stores/accounts";
import { useAddAccountStore } from "@/lib/stores/add-account";
import { useArchiveRoomsStore } from "@/lib/stores/archive-rooms";
import { chatListFocusStore, useChatListFocusNonce } from "@/lib/stores/chat-list-focus";
import { columnFoldStore } from "@/lib/stores/column-fold";
import { composerStore } from "@/lib/stores/composer";
import { draftsStore } from "@/lib/stores/drafts";
import { useFavoritesRoomsStore } from "@/lib/stores/favorites-rooms";
import { networksStore, useNetworksStore } from "@/lib/stores/networks";
import { usePinsRoomsStore } from "@/lib/stores/pins-rooms";
import { usePrimaryView } from "@/lib/stores/primary-view";
import { effectiveIsUnread, roomsStore, useRoomsStore } from "@/lib/stores/rooms";
import { spacesStore, useSpacesStore } from "@/lib/stores/spaces";

/**
 * The column the inbox occupies (Story 48.1). The width is no longer a
 * `w-[320px]` here — it is a remembered number on the element, which is what
 * lets it be dragged.
 */
// `shrink-0` on purpose — see the note on `FILES_COLUMN_CLASS`. Story 55.1
// changed the Notes columns only. In a narrow box of its own the list stands at its floor (240px):
// at 648 the message field beside it is 100px otherwise.
const CHAT_LIST_COLUMN_CLASS =
  "flex h-full shrink-0 flex-col border-border border-r bg-background outline-none last:border-r-0 @max-[768px]/pane:max-w-60";

/** How long after this window came forward the drafts are read: a keystroke elsewhere is saved by then. */
const DRAFTS_SETTLE_MS = 400;

/**
 * What the folded inbox's way back into the conversations reads as, and the
 * carrier of the unread count while the rows are unmounted (Story 48.1, second
 * cut). Not the column's own name: "Expand chat list" is the fold, this is the
 * chats.
 */
export const CHAT_LIST_RAIL_LABEL = "Conversations";

export function ChatListPane() {
  const view = usePrimaryView();
  return view === "agents" ? <AgentsWindow /> : <MatrixChatListPane />;
}

function MatrixChatListPane() {
  // The set of account ids: an add/sign-out re-seeds the draft markers below.
  const accountKey = useAccountsStore((s) =>
    s.accounts
      .map((a) => a.accountId)
      .sort()
      .join(","),
  );
  const view = usePrimaryView();
  const inboxRooms = useRoomsStore((s) => s.rooms);
  const archiveRooms = useArchiveRoomsStore((s) => s.rooms);
  const pinsRooms = usePinsRoomsStore((s) => s.rooms);
  const favoritesRooms = useFavoritesRoomsStore((s) => s.rooms);
  const selected = useRoomsStore((s) => s.selected);
  const selectRoom = useRoomsStore((s) => s.selectRoom);
  // The optimistic read/unread overlay, read here as well as in the row handler:
  // the folded rail carries an unread count, and a count that ignored the
  // overlay would disagree with the rows the moment one is marked read.
  const optimisticUnread = useRoomsStore((s) => s.optimisticUnread);
  // Phone tier (Story 13.1): opening a Chat on the phone must not auto-focus the
  // composer (UX-DR22) — the row-open Enter handler gates its focus request on this.
  const { phone } = useShellLayout();
  // The inbox's own surface column is set up further down, once the unread count
  // and the filters its folded rail carries exist (Story 48.1).
  // Account switcher filter (Story 2.5): a pure display filter over the already-
  // merged, Rust-ordered rooms — it hides non-matching rows without touching the
  // merged subscription or the sort. `null` shows every account.
  const filterAccountId = useAccountsStore((s) => s.filterAccountId);
  const filterAccount = useAccountsStore((s) =>
    s.accounts.find(({ accountId }) => accountId === s.filterAccountId),
  );
  // The active Space filter (Story 4.5): a Rust-side inbox filter (unlike the
  // account switcher, which is a pure TS display filter). The selection is mirrored
  // here only to render the dismissible chip + empty state and to re-apply the
  // filter after an account-set re-subscribe. `null` means unfiltered.
  const activeSpace = useSpacesStore((s) => s.activeSpace);
  const activeSpaceName = useSpacesStore((s) =>
    s.activeSpace === null
      ? null
      : (s.spaces.find(
          (sp) =>
            sp.accountId === s.activeSpace?.accountId && sp.spaceId === s.activeSpace?.spaceId,
        )?.name ?? null),
  );
  // The active Network filter (Story 4.6): another Rust-side inbox filter, keyed by
  // Network name (cross-account), composing AND with the Space filter. Mirrored here
  // only to render the dismissible chip + empty state and to re-apply the filter
  // after an account-set re-subscribe. `null` means unfiltered.
  const activeNetwork = useNetworksStore((s) => s.activeNetwork);
  // How the shell's one inbox stream stands. Skeleton-dismissal is per window: each flag
  // flips only when its own window delivers a batch, so "Nothing archived." is never said
  // before the archive window has loaded.
  const errored = useInboxStream((s) => s.errored);
  const loadedInbox = useInboxStream((s) => s.loadedInbox);
  const loadedArchive = useInboxStream((s) => s.loadedArchive);
  // Without an account no batch ever comes, which is not loading. Before the boot has read the
  // accounts nobody knows that there is none.
  const noAccount = useAccountsStore((s) => s.hydrated && s.accounts.length === 0);
  const openAddAccount = useAddAccountStore((s) => s.openAddAccount);
  // Roving keyboard focus over the main list (Story 9.2): the stable
  // `${accountId}:${roomId}` key of the row that carries the visible focus ring +
  // `tabIndex={0}`, or `null` when no row is keyboard-focused (the ring is cleared,
  // e.g. after Esc). Keyed by identity, NOT position, so that when the Rust stream
  // re-orders `visibleRooms` (a routine recency bump) or the focused row leaves the
  // window (its own `e`-archive), the cursor still points at the same room — or at
  // nothing if that room is gone — never at whatever row now sits at a stale index.
  // Pure UI cursor over the Rust-ordered list — never a source of truth, never
  // re-orders.
  const [focusedKey, setFocusedKey] = useState<string | null>(null);
  // Live refs to each rendered row button so the container handler can imperatively
  // move `.focus()` as the roving index changes. Rebuilt each render from the
  // current `visibleRooms` length.
  const rowRefs = useRef<(HTMLButtonElement | null)[]>([]);
  // The chat-list container element, so a focus request can fall back to focusing it
  // when the Inbox list is empty (no row to focus). See the focus-request effect below.
  const containerRef = useRef<HTMLDivElement | null>(null);
  // A focus request that landed on an empty/not-yet-loaded Inbox and is still pending:
  // the container was focused as a fallback and the request should complete (jump to the
  // first row) once the Inbox rows arrive — the cold-start raise path, where the hotkey
  // fires before the first inbox batch has streamed in (Story 9.4).
  const pendingFocusRef = useRef(false);
  // The global summon hotkey's focus-request nonce (Story 9.4): each bump asks this
  // pane to move keyboard focus to the first visible Inbox row (or the container when
  // empty), reusing the Story 9.2 roving-focus state without lifting it out.
  const focusNonce = useChatListFocusNonce();

  // Opening the list asks for the inbox again where the last start failed or left an
  // account out: coming back here is how a person tries again.
  useEffect(askInboxAgain, []);

  // Hydrate the Favorites section's collapse chrome from the persisted registry
  // setting once on mount (Story 4.4). Idempotent; a read failure keeps the
  // expanded default.
  useEffect(() => {
    void hydrateFavoritesCollapsed(getFavoritesCollapsed);
  }, []);

  // Seed the inbox draft markers from `keeper.db` (Story 7.1, AD-15) so a chat with a
  // pending draft shows its amber pencil after relaunch, cross-account. Re-seeded
  // whenever the signed-in account set changes (an add/sign-out) so the markers cover
  // exactly the live accounts. A read failure is logged — no markers, no crash.
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-seed keyed on the account-id set so an add/sign-out refreshes markers; `accountKey` is intentionally the trigger, not read in the body.
  useEffect(() => {
    let cancelled = false;
    void listDrafts()
      .then((keys) => {
        if (!cancelled) {
          draftsStore.getState().applyKeys(keys);
        }
      })
      .catch(logFailure("inbox.listDrafts"));
    return () => {
      cancelled = true;
    };
  }, [accountKey]);

  // The messages window writes and sends drafts too (D-53), and marks them in its own page: read
  // them again when this window comes back to the front, once the text typed there is saved.
  useEffect(() => {
    let settled: ReturnType<typeof setTimeout> | null = null;
    const onFocus = () => {
      if (settled !== null) clearTimeout(settled);
      settled = setTimeout(() => {
        listDrafts()
          .then((keys) => draftsStore.getState().applyKeys(keys))
          .catch(logFailure("inbox.listDrafts"));
      }, DRAFTS_SETTLE_MS);
    };
    window.addEventListener("focus", onFocus);
    return () => {
      window.removeEventListener("focus", onFocus);
      if (settled !== null) clearTimeout(settled);
    };
  }, []);

  // Start the single app-lifetime remote draft-mirror subscription (Story 7.2, AD-15):
  // pump each observed `dev.keeper.draft` edit into the drafts store's `remote` map so
  // an open composer can offer local-wins adoption. Mounted once (not keyed on the
  // account set — the backend relay spans every account); torn down on unmount. A
  // subscribe failure is logged — no live remote stream, no crash; the next chat
  // open still reconciles via `loadRemoteDraft`.
  useEffect(() => {
    let cancelled = false;
    let subId: number | null = null;
    void subscribeDraftMirror((batch) => {
      draftsStore
        .getState()
        .applyRemote(batch.accountId, batch.roomId, batch.body, batch.updatedTs);
    })
      .then((id) => {
        if (cancelled) {
          void unsubscribeDraftMirror(id).catch(logFailure("inbox.unsubscribeDraftMirror"));
        } else {
          subId = id;
        }
      })
      .catch(logFailure("inbox.subscribeDraftMirror"));
    return () => {
      cancelled = true;
      if (subId !== null) {
        void unsubscribeDraftMirror(subId).catch(logFailure("inbox.unsubscribeDraftMirror"));
      }
    };
  }, []);

  // Pick the active window's rows, then apply the account switcher filter as a
  // pure display filter (no re-sort, no mutation): when a filter is active, hide
  // rows not owned by that account.
  const activeRooms = view === "archive" ? archiveRooms : inboxRooms;
  const activeLoaded = view === "archive" ? loadedArchive : loadedInbox;
  const visibleRooms =
    filterAccountId === null
      ? activeRooms
      : activeRooms.filter((room) => room.accountId === filterAccountId);
  // The Pins strip renders only atop the Inbox view; the account switcher filter
  // applies to it too (same pure display filter, no re-sort). Its order is
  // Rust-authoritative.
  const visiblePins =
    filterAccountId === null
      ? pinsRooms
      : pinsRooms.filter((room) => room.accountId === filterAccountId);
  const showPins = view === "inbox" && visiblePins.length > 0;
  // The Favorites section renders only atop the Inbox view; the account switcher
  // filter applies to it too (same pure display filter, no re-sort). Its recency
  // order is Rust-authoritative.
  const visibleFavorites =
    filterAccountId === null
      ? favoritesRooms
      : favoritesRooms.filter((room) => room.accountId === filterAccountId);
  const showFavorites = view === "inbox" && visibleFavorites.length > 0;
  // Clear ONLY the Space filter (the Space chip's ✕): drop the Space selection and
  // its Rust filter, leaving any active Network filter intact (Story 4.5 + 4.6).
  const clearSpaceFilter = () => {
    spacesStore.getState().setActiveSpace(null);
    void setSpaceFilter(null, null).catch(
      sayFailure("inbox.clearSpaceFilter", "keeper couldn't clear the Space filter."),
    );
  };
  // Clear ONLY the Network filter (the Network chip's ✕): drop the Network selection
  // and its Rust filter, leaving any active Space filter intact (Story 4.5 + 4.6).
  const clearNetworkFilter = () => {
    networksStore.getState().setActiveNetwork(null);
    void setNetworkFilter(null).catch(
      sayFailure("inbox.clearNetworkFilter", "keeper couldn't clear the Network filter."),
    );
  };
  const clearAccountFilter = () => accountsStore.setState({ filterAccountId: null });
  // Clear ALL active filters (Esc / empty-state "Clear filter" button): drop the account,
  // the Space and the Network selections and clear both Rust filters so the full inbox is
  // restored (Story 4.5 + 4.6). Each chip's ✕ clears only its own dimension;
  // Esc and the empty-state button clear all.
  const clearFilters = () => {
    if (accountFilterActive) {
      clearAccountFilter();
    }
    clearSpaceFilter();
    clearNetworkFilter();
  };

  // Global summon-hotkey focus request (Story 9.4): when the hotkey raises the window
  // it bumps `focusNonce`; move the roving cursor to the first visible Inbox row and
  // focus it, or — when the Inbox list is empty (or another view is active) — fall back
  // to focusing the list container so keyboard focus still lands here (matrix: empty
  // inbox). The initial mount (nonce 0) is skipped so the list is not auto-focused on
  // load. Reuses the Story 9.2 roving state (`focusedKey`/`rowRefs`) — never re-orders.
  // biome-ignore lint/correctness/useExhaustiveDependencies: intentionally keyed on `focusNonce` only — each bump is one focus request; re-running on every `visibleRooms`/`view` change would steal focus spuriously.
  useEffect(() => {
    if (focusNonce === 0) {
      return;
    }
    if (view === "inbox" && visibleRooms.length > 0) {
      const first = visibleRooms[0];
      setFocusedKey(`${first.accountId}:${first.roomId}`);
      rowRefs.current[0]?.focus();
      pendingFocusRef.current = false;
      return;
    }
    // Empty/not-yet-loaded Inbox (or a non-inbox view): focus the container so keyboard
    // focus still lands here. When the target is the Inbox, remember the request so it
    // completes once rows stream in (cold-start raise); the completion effect below
    // only acts while focus is still parked on the container.
    pendingFocusRef.current = view === "inbox";
    containerRef.current?.focus();
  }, [focusNonce]);

  // Complete a pending cold-start focus request (Story 9.4): once the Inbox rows arrive
  // after the container fallback, move focus to the first row — but only while focus is
  // still on the container, so a request is never allowed to steal focus the user has
  // since moved elsewhere. Runs on Inbox-list changes; the pending flag makes it a
  // cheap no-op in the common case.
  useEffect(() => {
    if (!pendingFocusRef.current) {
      return;
    }
    if (view !== "inbox" || visibleRooms.length === 0) {
      return;
    }
    if (document.activeElement !== containerRef.current) {
      // Focus already moved on (user or another surface) — abandon the request.
      pendingFocusRef.current = false;
      return;
    }
    const first = visibleRooms[0];
    setFocusedKey(`${first.accountId}:${first.roomId}`);
    rowRefs.current[0]?.focus();
    pendingFocusRef.current = false;
  }, [visibleRooms, view]);

  // ── Chat-list keyboard navigation (Story 9.2) ──────────────────────────────
  // Bare-key list verbs on the focused row, mirroring the `ChatRow` context menu:
  // the command direction is chosen from the row's current flag, and `u` mirrors
  // the optimistic-unread pattern (`setOptimisticUnread` then round-trip; revert on
  // a hard reject). These reuse the shipped commands — nothing new is wired.
  const runVerb = (room: InboxRoomVm, verb: "e" | "u" | "p" | "f" | "m") => {
    if (verb === "e") {
      const fn = room.isArchived ? unarchiveRoom : archiveRoom;
      void fn(room.accountId, room.roomId).catch(
        room.isArchived
          ? sayFailure("chat.unarchive", "keeper couldn't unarchive the chat.")
          : sayFailure("chat.archive", "keeper couldn't archive the chat."),
      );
      return;
    }
    if (verb === "p") {
      const fn = room.isPinned ? unpinRoom : pinRoom;
      void fn(room.accountId, room.roomId).catch(
        room.isPinned
          ? sayFailure("chat.unpin", "keeper couldn't unpin the chat.")
          : sayFailure("chat.pin", "keeper couldn't pin the chat."),
      );
      return;
    }
    if (verb === "f") {
      const fn = room.isFavourite ? unfavoriteRoom : favoriteRoom;
      void fn(room.accountId, room.roomId).catch(
        room.isFavourite
          ? sayFailure("chat.unfavorite", "keeper couldn't unfavorite the chat.")
          : sayFailure("chat.favorite", "keeper couldn't favorite the chat."),
      );
      return;
    }
    if (verb === "m") {
      // Cycle the per-Chat notification mode: All → Mentions only → Mute → All.
      // Rust owns the synced rule + the row glyph (no optimistic overlay).
      const next =
        room.muteState === "none"
          ? "mention_only"
          : room.muteState === "mention_only"
            ? "mute"
            : "all";
      void chatNotifyModeSet(room.accountId, room.roomId, next).catch(
        sayFailure("chat.notifyMode", "keeper couldn't change the chat's notifications."),
      );
      return;
    }
    // `u`: toggle read/unread with the optimistic overlay, reverting on hard reject.
    const store = roomsStore.getState();
    const intendedRead = effectiveIsUnread(room, store.optimisticUnread);
    store.setOptimisticUnread(room.accountId, room.roomId, !intendedRead);
    const mark = intendedRead ? markRoomRead : markRoomUnread;
    void mark(room.accountId, room.roomId).catch((raw: unknown) => {
      logFailure("chat.markReadToggle")(raw);
      roomsStore.getState().clearOptimisticUnread(room.accountId, room.roomId);
    });
  };

  // Resolve the roving cursor's key to a position in the CURRENT `visibleRooms`
  // each render: `-1` when nothing is keyboard-focused or the focused room has left
  // the window (re-ordered away / archived). The tab stop falls back to the first
  // row in that case, so the list never loses its single keyboard entry point.
  const resolvedFocusIdx =
    focusedKey === null
      ? -1
      : visibleRooms.findIndex((r) => `${r.accountId}:${r.roomId}` === focusedKey);

  // The chat-list container's keyboard handler. Fires the list-focused keys only
  // when focus is within the main conversations list (not the Pins strip, Favorites
  // section, or filter chips — all focusable siblings in this container) AND no
  // ⌘/⌥/⌃ modifier is held — so those chords fall through to the global hooks and
  // typing/other surfaces are never hijacked — driving the roving focus ring over
  // `visibleRooms` (Rust order; never re-sorted). Extends the existing Esc
  // filter-clearing handler with a second Esc clearing the focused-row ring.
  const onListKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    // The filter's groups lie outside the list in the page, and React brings their keys here all the same:
    // Escape closes them, and takes nothing of what was chosen there.
    if (!e.currentTarget.contains(e.target as Node)) {
      return;
    }
    // Esc: clear any active filter first, else clear the focused-row ring. Handled
    // container-wide (independent of the main-list scope check below) so Esc from a
    // filter chip still clears the filter.
    if (e.key === "Escape") {
      if (anyFilterActive) {
        e.preventDefault();
        clearFilters();
      } else if (resolvedFocusIdx >= 0) {
        e.preventDefault();
        // Blur the still-focused row so its `focus-visible` ring actually clears
        // (dropping the cursor alone leaves DOM focus — and its ring — on the row).
        rowRefs.current[resolvedFocusIdx]?.blur();
        setFocusedKey(null);
      }
      return;
    }
    // Only the main conversations list owns the movement/verb keys: ignore keydowns
    // bubbling up from a Pins/Favorites/chip button so they keep their native
    // activation (the spec scopes those surfaces out of keyboard nav).
    const target = e.target as HTMLElement | null;
    if (target === null || target.closest('ul[aria-label="Conversations"]') === null) {
      return;
    }
    // Let ⌘/⌥/⌃ chords pass through to the global window hooks; only bare keys are
    // list-owned. (Shift alone is fine — it is not a chord modifier here.)
    if (e.metaKey || e.altKey || e.ctrlKey) {
      return;
    }
    if (visibleRooms.length === 0) {
      return;
    }
    const moveTo = (index: number) => {
      e.preventDefault();
      const row = visibleRooms[index];
      setFocusedKey(`${row.accountId}:${row.roomId}`);
      rowRefs.current[index]?.focus();
    };
    // ↑/↓ and j/k move the ring, clamping at the ends deterministically.
    if (e.key === "ArrowDown" || e.key === "j") {
      moveTo(Math.min(resolvedFocusIdx + 1, visibleRooms.length - 1));
      return;
    }
    if (e.key === "ArrowUp" || e.key === "k") {
      const base = resolvedFocusIdx < 0 ? visibleRooms.length : resolvedFocusIdx;
      moveTo(Math.max(base - 1, 0));
      return;
    }
    // The remaining keys act on the focused row (resolved by identity); no-op when
    // nothing is focused or the focused room has left the window.
    if (resolvedFocusIdx < 0) {
      return;
    }
    const room = visibleRooms[resolvedFocusIdx];
    if (room === undefined) {
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      selectRoom({ accountId: room.accountId, roomId: room.roomId });
      // Desktop keeps focus-on-open; the phone stack never steals composer focus
      // when a Chat opens (UX-DR22, Story 13.1).
      if (!phone) {
        composerStore.getState().requestFocus();
      }
      return;
    }
    if (e.key === "e" || e.key === "u" || e.key === "p" || e.key === "f" || e.key === "m") {
      e.preventDefault();
      runVerb(room, e.key);
    }
  };

  // Per-view empty state (UX-DR13): the Archive uses sentence case with a code-font
  // `E` and no exclamation; the Inbox keeps its existing copy. When any filter is
  // active and the view is empty, show "No chats in {filter names}." (Space · Network
  // joined by " · " under AND composition) with a Clear action instead (UX-DR13,
  // Story 4.5 + 4.6).
  const spaceFilterActive = activeSpace !== null;
  const networkFilterActive = activeNetwork !== null;
  // On the phone its drawer says it, as ever: the stack has no head and no filter of its own.
  const accountFilterActive = filterAccount !== undefined && !phone;
  const anyFilterActive = accountFilterActive || spaceFilterActive || networkFilterActive;
  const activeFilterLabels: string[] = [];
  if (accountFilterActive) {
    activeFilterLabels.push(filterAccount.userId);
  }
  if (spaceFilterActive) {
    activeFilterLabels.push(activeSpaceName ?? "Space");
  }
  if (networkFilterActive && activeNetwork !== null) {
    activeFilterLabels.push(activeNetwork);
  }
  const filterEmptyLabel = activeFilterLabels.join(" · ");
  const emptyState = anyFilterActive ? (
    <>
      No chats in {filterEmptyLabel}.{" "}
      <button
        type="button"
        onClick={clearFilters}
        className="text-foreground underline underline-offset-2 outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        Clear filter
      </button>
    </>
  ) : view === "archive" ? (
    <>
      {/* The app already has a keycap, and it is deliberately `font-sans` — see
          `ui/kbd.tsx`. UX-DR13 asked for a code font for this one letter, which
          made it the only key in keeper set in the register's face; a single
          glyph lines up with nothing. */}
      Nothing archived. <Kbd>E</Kbd> archives a chat and keeps it searchable.
    </>
  ) : (
    "No conversations yet."
  );

  /**
   * The inbox is a surface column: it folds and it resizes (Story 48.1), but
   * only where there is a row of columns to fold within. On the phone the stack
   * shows one pane at a time, so a fold would hide the whole screen and a seam
   * would be a drag target with nothing beside it to trade width with.
   *
   * Folded it keeps a rail, because a 48px strip beside a conversation is
   * exactly where a person wants to know there are four unread chats and to get
   * back to them without losing the width they arranged. The unread count is
   * that fact; the entry itself lands the roving cursor on the first row, which
   * the fold control alone does not. Clear filter is on the rail for the harder
   * reason: the chips are unmounted, so a folded inbox filtered to one Space
   * looks exactly like a folded inbox that is not, and until this there was no
   * way to undo it without unfolding first.
   */
  const [filtering, setFiltering] = useState(false);
  const canFilter = useCanFilterChats();
  const unread = visibleRooms.filter((room) => effectiveIsUnread(room, optimisticUnread)).length;
  const rail: SurfaceRail = [
    {
      id: "conversations",
      icon: MessagesSquare,
      label: CHAT_LIST_RAIL_LABEL,
      detail: unread === 0 ? null : `${unread} unread`,
      count: unread,
      onSelect: () => {
        columnFoldStore.getState().toggleColumn("chat-list");
        // The pane already answers this nonce by moving the roving cursor to the
        // first row (Story 9.4). Bumped in the same click as the unfold, so the
        // rows are mounted by the time the effect reads them.
        chatListFocusStore.getState().requestFocus();
      },
    },
    ...(canFilter
      ? [
          {
            id: "filter",
            icon: ListFilter,
            label: "Filter",
            onSelect: () => {
              columnFoldStore.getState().toggleColumn("chat-list");
              setFiltering(true);
            },
          },
        ]
      : []),
    ...(anyFilterActive
      ? [
          {
            id: "clear-filter",
            icon: FilterX,
            label: "Clear filter",
            detail: filterEmptyLabel,
            onSelect: clearFilters,
          },
        ]
      : []),
  ];
  const column = useSurfaceColumn("chat-list", {
    enabled: !phone,
    rail,
    head: <ChatFilter open={filtering} onOpenChange={setFiltering} />,
  });

  // Folded, the inbox is its strip and the control that brings it back
  // (Story 48.1). Early-returned rather than gated inside, so a folded list
  // mounts no rows — the same rule `PanelFrame` folds a panel by. The
  // subscriptions above this line keep running: the unread counts they feed
  // are read elsewhere, and a fold is "put this away", not "stop listening".
  if (column.folded) {
    return (
      <>
        <div {...column.rootProps} className={CHAT_LIST_COLUMN_CLASS}>
          {column.chrome}
        </div>
        {column.seam}
      </>
    );
  }

  return (
    <>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: container-level Esc handler clears all active filters before focus moves (UX-DR); rows stay independently keyboard-operable, so this is additive. */}
      <div
        ref={containerRef}
        // `tabIndex={-1}` makes the container programmatically focusable so the global
        // summon-hotkey fallback (empty inbox) can land focus here (Story 9.4). It is not
        // a tab stop for normal keyboard nav — the roving rows own that.
        tabIndex={-1}
        {...column.rootProps}
        className={CHAT_LIST_COLUMN_CLASS}
        onKeyDown={onListKeyDown}
      >
        {column.chrome}
        {/* Dismissible filter chips (Story 4.5 + 4.6): shown above the list when an
          account, Space and/or Network filter is active (AND composition — each has
          its chip). Each chip's ✕ clears ONLY its own dimension (the other filter
          stays active); Esc clears ALL active filters and restores the inbox. */}
        {anyFilterActive && (
          <div className="flex shrink-0 flex-wrap gap-1 border-border border-b px-3 py-2">
            {accountFilterActive && (
              <span className="inline-flex min-w-0 items-center gap-1 rounded-full bg-accent px-2 py-0.5 text-accent-foreground text-xs">
                <span className="truncate">{filterAccount.userId}</span>
                <IconHint label={`Clear ${filterAccount.userId} filter`}>
                  <button
                    type="button"
                    onClick={clearAccountFilter}
                    aria-label={`Clear ${filterAccount.userId} filter`}
                    className="rounded-full outline-none hover:bg-background/40 focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <X aria-hidden="true" className="size-3" />
                  </button>
                </IconHint>
              </span>
            )}
            {spaceFilterActive && (
              <span className="inline-flex items-center gap-1 rounded-full bg-accent px-2 py-0.5 text-accent-foreground text-xs">
                {activeSpaceName ?? "Space"}
                <IconHint label={`Clear ${activeSpaceName ?? "Space"} filter`}>
                  <button
                    type="button"
                    onClick={clearSpaceFilter}
                    aria-label={`Clear ${activeSpaceName ?? "Space"} filter`}
                    className="rounded-full outline-none hover:bg-background/40 focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <X aria-hidden="true" className="size-3" />
                  </button>
                </IconHint>
              </span>
            )}
            {networkFilterActive && activeNetwork !== null && (
              <span className="inline-flex items-center gap-1 rounded-full bg-accent px-2 py-0.5 text-accent-foreground text-xs">
                {activeNetwork}
                <IconHint label={`Clear ${activeNetwork} filter`}>
                  <button
                    type="button"
                    onClick={clearNetworkFilter}
                    aria-label={`Clear ${activeNetwork} filter`}
                    className="rounded-full outline-none hover:bg-background/40 focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <X aria-hidden="true" className="size-3" />
                  </button>
                </IconHint>
              </span>
            )}
          </div>
        )}
        {showPins && (
          <PinsStrip
            pins={visiblePins}
            onSelect={selectRoom}
            selected={selected}
            reorderable={filterAccountId === null}
          />
        )}
        {showFavorites && (
          <FavoritesSection
            favorites={visibleFavorites}
            onSelect={selectRoom}
            selected={selected}
          />
        )}
        {errored ? (
          <div className="flex flex-1 items-center justify-center p-4">
            <p className="text-center text-muted-foreground text-sm">
              Couldn't start syncing. Check your connection and try again.
            </p>
          </div>
        ) : visibleRooms.length > 0 ? (
          // `fitWidth`: a row truncates to the pane. Without it the widest row's
          // content widened every row past the pane's edge, cutting the time —
          // and an agent row's state word (story 101.6) — at the right.
          <ScrollArea fitWidth className="flex-1">
            <ul aria-label="Conversations" className="flex flex-col [contain:layout_paint]">
              {visibleRooms.map((room, index) => (
                <li key={`${room.accountId}:${room.roomId}`}>
                  <ChatRow
                    ref={(el) => {
                      rowRefs.current[index] = el;
                    }}
                    room={room}
                    onSelect={selectRoom}
                    selected={
                      selected?.roomId === room.roomId && selected?.accountId === room.accountId
                    }
                    // Roving tabindex (Story 9.2): the keyboard-focused row is `0` so a
                    // single Tab lands on it; every other row is `-1`. Before any row is
                    // keyboard-focused — or when the focused row has left the window — the
                    // first row is the tab stop, so the list always has exactly one.
                    tabIndex={(resolvedFocusIdx >= 0 ? resolvedFocusIdx : 0) === index ? 0 : -1}
                  />
                </li>
              ))}
            </ul>
          </ScrollArea>
        ) : noAccount ? (
          <div className="flex flex-1 flex-col items-center justify-center gap-3 p-4 text-center text-sm">
            <div>
              <p className="font-medium">No messenger account yet.</p>
              <p className="text-muted-foreground">Your chats show here once you sign in to one.</p>
            </div>
            <Button type="button" variant="secondary" size="sm" onClick={openAddAccount}>
              Add a Matrix account
            </Button>
          </div>
        ) : !activeLoaded ? (
          <div role="status" aria-label="Loading conversations" className="flex flex-col gap-1 p-3">
            {[0, 1, 2, 3, 4].map((i) => (
              <div key={i} className="flex h-16 items-center gap-3">
                <Skeleton className="size-10 shrink-0 rounded-full" />
                <div className="flex min-w-0 flex-1 flex-col gap-2">
                  <Skeleton className="h-4 w-3/4" />
                  <Skeleton className="h-3 w-1/2" />
                </div>
              </div>
            ))}
          </div>
        ) : (
          <ul aria-label="Conversations" className="flex flex-1 items-center justify-center p-4">
            <li className="text-center text-muted-foreground text-sm">{emptyState}</li>
          </ul>
        )}
      </div>
      {column.seam}
    </>
  );
}
