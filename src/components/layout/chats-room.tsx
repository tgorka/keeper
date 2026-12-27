/**
 * The desktop Chats / Archive panes (`ChatListPane`, `ConversationPane` and `DetailPanel`),
 * whether they stand directly in the shell or inside a room over the River map (D-123).
 *
 * Inside a room, details float in a Sheet whenever the room's pane width is below 960 px
 * (`usePaneWidth() < ROOM_DETAIL_FLOAT_BREAKPOINT`) and pin inline at 960 px or wider. Outside a
 * room, the shell's viewport breakpoint (`useShellLayout().detailFloating`, `< 1280`) applies
 * unchanged.
 */
import { useCallback, useContext, useEffect, useRef } from "react";
import { ChatListPane } from "@/components/layout/chat-list-pane";
import { ConversationPane } from "@/components/layout/conversation-pane";
import { DetailPanel } from "@/components/layout/detail-panel";
import { Sheet, SheetContent, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { usePaneWidth, WindowWidth } from "@/lib/room/pane-width";
import { RoomContext } from "@/lib/room/room";
import { detailStore, useDetailStore } from "@/lib/stores/detail-ui";

/** Inside a room, details float below this pane width and pin inline at or above it. */
export const ROOM_DETAIL_FLOAT_BREAKPOINT = 960;

export function ChatsRoom() {
  const { detailFloating: windowDetailFloating } = useShellLayout();
  const room = useContext(RoomContext);
  const paneWidth = usePaneWidth();
  const detailFloating =
    room !== null ? paneWidth < ROOM_DETAIL_FLOAT_BREAKPOINT : windowDetailFloating;

  // Detail-open lives in the lifted `detailStore` (Story 13.1) so the desktop
  // frame and the phone stack project one shared signal; the toggle-focus-return
  // on close stays here, wrapping the store's `closeDetail`.
  const detailOpen = useDetailStore((s) => s.open);
  const openDetail = useDetailStore((s) => s.openDetail);
  const storeCloseDetail = useDetailStore((s) => s.closeDetail);
  const toggleDetail = useDetailStore((s) => s.toggleDetail);
  const toggleRef = useRef<HTMLButtonElement>(null);

  const closeDetail = useCallback(() => {
    storeCloseDetail();
    // Return focus to the toggle control on close.
    toggleRef.current?.focus();
  }, [storeCloseDetail]);

  const handleSheetOpenChange = useCallback(
    (open: boolean) => {
      if (open) {
        openDetail();
      } else {
        closeDetail();
      }
    },
    [openDetail, closeDetail],
  );

  // Escape / Back closes an inline DetailPanel before shrinking or leaving the room.
  // A floating Sheet is a Radix Dialog and handles Escape on its own.
  useEffect(() => {
    if (room === null || !detailOpen || detailFloating) return;
    return room.within(() => {
      if (!detailStore.getState().open) return false;
      closeDetail();
      return true;
    });
  }, [room, detailOpen, detailFloating, closeDetail]);

  return (
    <>
      <ChatListPane />
      <ConversationPane
        detailOpen={detailOpen}
        onToggleDetail={toggleDetail}
        toggleRef={toggleRef}
      />
      {detailOpen && !detailFloating && <DetailPanel />}
      {detailFloating && (
        <Sheet open={detailOpen} onOpenChange={handleSheetOpenChange}>
          <SheetContent side="right" className="w-[320px] p-0 sm:max-w-[320px]">
            <SheetHeader className="sr-only">
              <SheetTitle>Details</SheetTitle>
            </SheetHeader>
            <WindowWidth>
              <DetailPanel floating />
            </WindowWidth>
          </SheetContent>
        </Sheet>
      )}
    </>
  );
}
