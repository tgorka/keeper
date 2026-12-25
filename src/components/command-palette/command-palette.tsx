/**
 * The command palette (⌘K) (Story 9.1, epic 9 spine).
 *
 * A 640 px shadcn `CommandDialog` that renders the grouped, ranked results of the
 * Rust `palette_query` command — Contacts (DM rooms), Chats (non-DM rooms), and
 * Actions — and dispatches a selected result. All filtering, scoring, and ordering
 * are authoritative in Rust (AD-20); this component only renders and dispatches, and
 * sets `shouldFilter={false}` so cmdk never re-filters the Rust results.
 *
 * Keys: type-to-filter (debounced), ↑/↓ move the selection (cmdk), Enter executes
 * the highlighted result, ⌘Enter on a chat/contact *peeks* (opens/focuses the chat
 * via `roomsStore.selectRoom` while keeping the palette open), and a leading `>`
 * switches to action mode. An empty/short/no-match query shows the top registered
 * actions plus a `>` hint. The palette is a single modal overlay (depth ≤ 1) — the
 * ⌘K hook toggles the store, and opening it closes anything below by being the only
 * dialog mounted here.
 */

import { useCommandState } from "cmdk";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  Command,
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandList,
} from "@/components/ui/command";
import { useTelemetryOpening } from "@/hooks/use-telemetry";
import { offeredResults } from "@/lib/action-views";
import { readChord } from "@/lib/chord";
import { logFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import type { PaletteChatVm, PaletteMode, PaletteResultsVm } from "@/lib/ipc/client";
import { paletteQuery } from "@/lib/ipc/client";
import { commandPaletteStore, useCommandPaletteStore } from "@/lib/stores/command-palette";
import { useHiddenViews } from "@/lib/stores/home";
import { roomsStore, useRoomsStore } from "@/lib/stores/rooms";
import { dispatchPaletteAction } from "./actions";
import { PaletteActionRow, PaletteChatRow } from "./palette-rows";

/** Debounce (ms) before a keystroke fires `palette_query`. */
const DEBOUNCE_MS = 120;

/** The empty results shape rendered before the first query resolves. */
const EMPTY_RESULTS: PaletteResultsVm = { contacts: [], chats: [], actions: [] };

/** Derive the query mode and the effective needle from the raw input value. */
function parseInput(raw: string): { mode: PaletteMode; needle: string } {
  if (raw.startsWith(">")) {
    return { mode: "action", needle: raw.slice(1).trimStart() };
  }
  return { mode: "default", needle: raw };
}

export function CommandPalette() {
  const isOpen = useCommandPaletteStore((s) => s.isOpen);
  useTelemetryOpening("commandPaletteOpened", isOpen);
  const selected = useRoomsStore((s) => s.selected);

  const [value, setValue] = useState("");
  const [found, setResults] = useState<PaletteResultsVm>(EMPTY_RESULTS);
  // Without what this device's home hides: a hidden Chats' rooms, a hidden view's actions.
  const hidden = useHiddenViews();
  const results = useMemo(() => offeredResults(found, hidden), [found, hidden]);
  // Whether the first `palette_query` response has landed since open. Until then the
  // results are the reset-empty sentinel, and showing "No results." would flash even
  // though an empty query is meant to show top actions + a `>` hint — so gate the
  // empty state on this.
  const [hasResponded, setHasResponded] = useState(false);
  // Monotonic request id so an out-of-order (stale) response never clobbers a newer
  // one — the palette query is per-keystroke and races are expected.
  const requestSeq = useRef(0);
  // The cmdk-highlighted item's value (a chat id or action id), tracked in a ref so
  // the keydown handler can read the current selection synchronously for ⌘Enter.
  const selectedValue = useRef("");
  // Remember the element focused before the palette opened so dismissing via
  // Escape returns focus there (CommandPalette has no `<DialogTrigger>`).
  const returnFocusRef = useRef<HTMLElement | null>(null);
  const dispatchedRef = useRef(false);

  const { mode, needle } = useMemo(() => parseInput(value), [value]);

  useLayoutEffect(() => {
    if (isOpen) {
      dispatchedRef.current = false;
      const active = document.activeElement;
      // Preserve the original return target if the palette reopens while
      // focus is still inside a dialog (e.g. a rapid close/reopen < 100 ms).
      if (
        active instanceof HTMLElement &&
        active.closest('[data-slot="dialog-content"]') !== null
      ) {
        return;
      }
      returnFocusRef.current =
        active instanceof HTMLElement && active !== document.body ? active : null;
    }
  }, [isOpen]);

  // Reset the input whenever the palette opens so it never reopens pre-filled.
  useEffect(() => {
    if (isOpen) {
      setValue("");
      setResults(EMPTY_RESULTS);
      setHasResponded(false);
    }
  }, [isOpen]);

  // Debounced query: any input change (or open) re-queries Rust. The open-chat
  // context (whether a chat is selected) drives action gating + context ranking.
  useEffect(() => {
    if (!isOpen) {
      return;
    }
    const openChat = selected !== null;
    const seq = ++requestSeq.current;
    const handle = setTimeout(() => {
      paletteQuery(needle, mode, openChat)
        .then((res) => {
          // Apply only if this is still the latest request AND the palette is still
          // open — a response that resolves after close must never set state.
          if (seq === requestSeq.current && commandPaletteStore.getState().isOpen) {
            setResults(res);
            setHasResponded(true);
          }
        })
        .catch((raw: unknown) => {
          logFailure("palette.query")(raw);
          if (seq === requestSeq.current && commandPaletteStore.getState().isOpen) {
            setResults(EMPTY_RESULTS);
            setHasResponded(true);
          }
        });
    }, DEBOUNCE_MS);
    return () => clearTimeout(handle);
  }, [isOpen, needle, mode, selected]);

  const close = useCallback(() => commandPaletteStore.getState().close(), []);

  const onOpenChange = useCallback((open: boolean) => {
    commandPaletteStore.getState()[open ? "open" : "close"]();
  }, []);

  // Peek a chat/contact: open/focus it without closing the palette (⌘Enter). Switch
  // to the inbox first so the conversation pane is actually visible — the palette is
  // global, so `primaryView` may be bridges/approval/archive where the pane is
  // replaced and `selectRoom` alone would leave the picked chat invisible.
  const peekChat = useCallback((chat: PaletteChatVm) => {
    if (!goToView("inbox")) {
      return;
    }
    roomsStore.getState().selectRoom({ accountId: chat.accountId, roomId: chat.roomId });
  }, []);

  // Select a chat/contact: open it and close the palette (Enter/click). Switch to the
  // inbox first (same reason as peek) so the conversation is visible from any view.
  const openChat = useCallback(
    (chat: PaletteChatVm) => {
      dispatchedRef.current = true;
      peekChat(chat);
      close();
    },
    [close, peekChat],
  );

  // Dispatch an action by id with the open-chat context, then close.
  const runAction = useCallback(
    async (id: string) => {
      dispatchedRef.current = true;
      const ctx = roomsStore.getState().selected;
      close();
      await dispatchPaletteAction(id, ctx);
    },
    [close],
  );

  const hasRoomResults = results.contacts.length > 0 || results.chats.length > 0;
  const hasAnyResult = hasRoomResults || results.actions.length > 0;
  // The `>` hint shows when a default-mode query yielded no chat/contact matches —
  // the frontend then presents the top actions plus the hint to try action mode.
  const showActionHint = mode === "default" && !hasRoomResults;

  return (
    <CommandDialog
      open={isOpen}
      onOpenChange={onOpenChange}
      onCloseAutoFocus={(event) => {
        const target = returnFocusRef.current;
        returnFocusRef.current = null;
        if (!dispatchedRef.current && target?.isConnected) {
          event.preventDefault();
          target.focus({ preventScroll: true });
        }
      }}
      className="w-[640px] max-w-[640px]"
    >
      <Command
        shouldFilter={false}
        onKeyDown={(event) => {
          // ⌘Enter peeks the highlighted chat/contact without closing. Always swallow
          // the chord (preventDefault) so cmdk's default Enter can't fire and run+close
          // an action when a non-chat row is highlighted — a surprising "peek". Only
          // chat/contact rows peek (scoped by kind: actions are not in this set); an
          // action or anything else is a deliberate no-op.
          if (readChord(event).mod && event.key === "Enter") {
            event.preventDefault();
            event.stopPropagation();
            const id = selectedValue.current;
            const chat = [...results.contacts, ...results.chats].find((c) => c.id === id);
            if (chat) {
              peekChat(chat);
            }
          }
        }}
      >
        <SelectionTracker
          onChange={(v) => {
            selectedValue.current = v;
          }}
        />
        <CommandInput
          value={value}
          onValueChange={setValue}
          placeholder={
            hidden.includes("inbox")
              ? "Search actions…"
              : "Search chats, contacts, and actions… (type > for actions)"
          }
        />
        <CommandList>
          {hasResponded && !hasAnyResult && <CommandEmpty>No results.</CommandEmpty>}

          {results.contacts.length > 0 && (
            <CommandGroup heading="Contacts">
              {results.contacts.map((chat) => (
                <PaletteChatRow key={chat.id} chat={chat} onSelect={() => openChat(chat)} />
              ))}
            </CommandGroup>
          )}

          {results.chats.length > 0 && (
            <CommandGroup heading="Chats">
              {results.chats.map((chat) => (
                <PaletteChatRow key={chat.id} chat={chat} onSelect={() => openChat(chat)} />
              ))}
            </CommandGroup>
          )}

          {results.actions.length > 0 && (
            <CommandGroup heading={showActionHint ? "Actions — type > to filter" : "Actions"}>
              {results.actions.map((action) => (
                <PaletteActionRow
                  key={action.id}
                  action={action}
                  onSelect={() => {
                    void runAction(action.id);
                  }}
                />
              ))}
            </CommandGroup>
          )}
        </CommandList>
      </Command>
    </CommandDialog>
  );
}

/**
 * A zero-DOM tracker that surfaces cmdk's highlighted item value into a callback,
 * so the parent's keydown handler can read the current selection for ⌘Enter without
 * poking the DOM. Renders nothing.
 */
function SelectionTracker({ onChange }: { onChange: (value: string) => void }) {
  const value = useCommandState((state) => state.value) as string;
  useEffect(() => {
    onChange(value ?? "");
  }, [value, onChange]);
  return null;
}
