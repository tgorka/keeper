/**
 * The way from the messages window's room to another by its name (E05-REQ-01). It is no list of chats:
 * that is the main window's, and so is the index Rust answers from (`palette_query`), which that
 * window's inbox fills.
 */
import { ChevronsUpDown } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { PaletteChatRow } from "@/components/command-palette/palette-rows";
import { Command, CommandInput, CommandList } from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { readChord } from "@/lib/chord";
import { logFailure } from "@/lib/failure";
import { type PaletteChatVm, paletteQuery } from "@/lib/ipc/client";
import type { RoomRef } from "@/lib/people/contract";

export const GO_TO_CHAT = "Go to another chat";
export const TYPE_A_NAME = "Type at least two letters of a chat's name.";
export const NO_SUCH_CHAT = "No chat by that name.";
export const CHATS_NOT_FOUND = "keeper couldn't look for chats. Try again.";

/** Pause (ms) before a keystroke asks Rust, as the command palette's. */
const DEBOUNCE_MS = 120;
/** Rust names no chat for less. */
const LEAST = 2;

/** What Rust answered for the text `of`; `null` where it could not. */
interface Found {
  of: string;
  chats: PaletteChatVm[] | null;
}

interface GoToChatProps {
  /** The room the window shows, by its name. */
  name: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onGo: (room: RoomRef) => void;
}

export function GoToChat({ name, open, onOpenChange, onGo }: GoToChatProps) {
  const [typed, setTyped] = useState("");
  const [found, setFound] = useState<Found | null>(null);
  /** The chat picked takes the focus to its own message field, not back to this button. */
  const picked = useRef(false);

  // The app's own chord for finding a chat, in the composer too, as in the main window.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const { mod, option } = readChord(event);
      if (event.isComposing || !mod || option || event.key.toLowerCase() !== "k") return;
      event.preventDefault();
      onOpenChange(!open);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onOpenChange]);

  // Each opening looks anew: what was found for the same text before may be gone.
  useEffect(() => {
    if (open) {
      picked.current = false;
    } else {
      setTyped("");
      setFound(null);
    }
  }, [open]);

  const needle = typed.trim();
  useEffect(() => {
    if (!open || needle.length < LEAST) return;
    let stale = false;
    const asking = setTimeout(() => {
      paletteQuery(needle, "default", true).then(
        ({ contacts, chats }) => {
          if (!stale) setFound({ of: needle, chats: [...contacts, ...chats] });
        },
        (raw: unknown) => {
          logFailure("messages.goToChat")(raw);
          if (!stale) setFound({ of: needle, chats: null });
        },
      );
    }, DEBOUNCE_MS);
    return () => {
      stale = true;
      clearTimeout(asking);
    };
  }, [open, needle]);

  // The answer to other text is none: Enter must not open a chat the person has typed past.
  const answer = found?.of === needle ? found : null;
  const chats = answer?.chats ?? [];
  const says =
    needle.length < LEAST
      ? TYPE_A_NAME
      : answer === null
        ? null
        : answer.chats === null
          ? CHATS_NOT_FOUND
          : chats.length === 0
            ? NO_SUCH_CHAT
            : null;

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>
        <button
          type="button"
          title={GO_TO_CHAT}
          className="-mx-1 flex min-w-0 max-w-full items-center gap-1 rounded-sm px-1 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <span className="truncate font-semibold text-sm">{name}</span>
          <ChevronsUpDown className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="sr-only">, {GO_TO_CHAT.toLowerCase()}</span>
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        collisionPadding={8}
        aria-label={GO_TO_CHAT}
        className="w-80 max-w-[calc(100vw-1rem)] gap-0 p-0"
        onCloseAutoFocus={(event) => {
          if (picked.current) event.preventDefault();
        }}
      >
        <Command shouldFilter={false} label={GO_TO_CHAT}>
          <CommandInput value={typed} onValueChange={setTyped} placeholder={`${GO_TO_CHAT}…`} />
          {/* No chat is ever checked here, so no row keeps room for the mark. The row the arrows are on
              is as light as the popover in `--muted`, so it takes the hover's colour. */}
          <CommandList
            aria-label="Chats"
            className="[&_[data-slot=command-item]>svg:last-child]:hidden [&_[data-slot=command-item][data-selected=true]]:bg-accent"
          >
            {chats.map((chat) => (
              <PaletteChatRow
                key={chat.id}
                chat={chat}
                onSelect={() => {
                  picked.current = true;
                  onOpenChange(false);
                  onGo({ accountId: chat.accountId, roomId: chat.roomId });
                }}
              />
            ))}
          </CommandList>
          <p role="status" className="px-3 py-3 text-muted-foreground text-xs empty:hidden">
            {says}
          </p>
        </Command>
      </PopoverContent>
    </Popover>
  );
}
