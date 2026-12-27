/**
 * A thread beside its room (D-53; Companion E05 S3): its first message and the answers, oldest first,
 * over a composer whose messages land in it. It is a conversation like the room's, drawn by the same
 * {@link ConversationBody} over stores of its own, so what it offers on a message is what the room
 * offers, and each act names the thread's view.
 *
 * It stands beside the room where there is room for both, over it where there is not (`covers`), and
 * on a phone it takes the whole level; its Back, and Escape, return to the room. Its unsent text is
 * not the room's draft: it waits, while keeper runs, for the thread to be opened again.
 */
import { X } from "lucide-react";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { ConversationBody } from "@/components/chat/conversation-body";
import type { MessageVm } from "@/components/chat/message-bubble";
import { PhoneBackBar } from "@/components/layout/phone-header";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet";
import { IconHint } from "@/components/ui/tooltip";
import { useShellLayout } from "@/hooks/use-shell-layout";
import {
  ConversationStoresProvider,
  createConversationStores,
  useConversationStores,
} from "@/lib/stores/conversation-stores";
import type { OpenThread } from "@/lib/stores/timeline";
import { cn } from "@/lib/utils";

export interface ThreadPanelProps {
  accountId: string;
  roomId: string;
  /** The thread to show: the room's view and the key it is opened by. */
  thread: OpenThread;
  /** The thread's first message as the room draws it, shown until the thread has loaded its own. */
  first: MessageVm | null;
  /** Whether it lies over the room, for want of width. */
  covers: boolean;
  /** Whether a file dropped on it goes into its tray. */
  acceptsWindowDrops: boolean;
  onClose: () => void;
}

export function ThreadPanel({
  accountId,
  roomId,
  thread,
  first,
  covers,
  acceptsWindowDrops,
  onClose,
}: ThreadPanelProps) {
  const { phone } = useShellLayout();
  const room = useConversationStores();
  const [stores] = useState(() => createConversationStores({ inThread: true }));
  const name = useStore(stores.timeline, (s) => s.thread);

  // The room leaves this thread's held answers to it once it knows which thread it is.
  const { key } = thread;
  useEffect(() => {
    if (name !== null) {
      room.timeline.getState().nameBeside(key, name);
    }
  }, [name, key, room]);

  // Whoever opens a thread means to read or answer it: its composer takes focus once it can. A
  // phone's keyboard would hide what they came to read.
  const focused = useRef(false);
  useEffect(() => {
    if (!phone && !focused.current) {
      focused.current = true;
      stores.composer.getState().focusRoomWhenReady({ accountId, roomId });
    }
  }, [phone, stores, accountId, roomId]);

  // Escape closes the thread once nothing in it takes the key first: a reply under way, a selection.
  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (
      e.key === "Escape" &&
      !e.defaultPrevented &&
      // An input method's own Escape: it cancels what is being composed.
      !e.nativeEvent.isComposing &&
      // A menu or a dialog of its own bubbles here through React, not through the page.
      e.currentTarget.contains(e.target as Node)
    ) {
      e.preventDefault();
      onClose();
    }
  };

  const conversation = (
    <ConversationStoresProvider value={stores}>
      <ConversationBody
        accountId={accountId}
        roomId={roomId}
        thread={{ ...thread, first }}
        followsSearch={false}
        acceptsWindowDrops={acceptsWindowDrops}
      />
    </ConversationStoresProvider>
  );

  if (phone) {
    return (
      <Sheet open onOpenChange={(open) => !open && onClose()}>
        <SheetContent
          side="right"
          showCloseButton={false}
          aria-describedby={undefined}
          // The sheet hears Escape before anything in it: it stays while there is something
          // in the thread for that key to take back.
          onEscapeKeyDown={(e) => {
            const { pending, selectedKey } = stores.composer.getState();
            if (e.isComposing || pending !== null || selectedKey !== null) {
              e.preventDefault();
            }
          }}
          data-thread=""
          // Its header and its composer keep off the system's bars themselves.
          className="gap-0 bg-background pt-0 pb-0 data-[side=right]:w-full data-[side=right]:border-l-0 data-[side=right]:sm:max-w-none"
        >
          <PhoneBackBar backLabel="Back to the chat" backTitle="Back" onBack={onClose}>
            <SheetTitle className="min-w-0 flex-1 truncate">Thread</SheetTitle>
          </PhoneBackBar>
          {conversation}
        </SheetContent>
      </Sheet>
    );
  }

  return (
    <aside
      aria-label="Thread"
      data-thread=""
      onKeyDown={onKeyDown}
      className={cn(
        "flex min-h-0 flex-col bg-background",
        covers ? "absolute inset-0 z-10" : "w-96 max-w-[50%] shrink-0",
      )}
    >
      <header className="flex h-10 shrink-0 items-center justify-between gap-2 border-border border-b pr-2 pl-4">
        <h2 className="truncate font-heading text-title">Thread</h2>
        <IconHint label="Close the thread">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Close the thread"
            onClick={onClose}
          >
            <X aria-hidden="true" />
          </Button>
        </IconHint>
      </header>
      {conversation}
    </aside>
  );
}
