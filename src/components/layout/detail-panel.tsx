import { RoomPeople } from "@/components/chat/room-people/room-people";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { useRoomsStore } from "@/lib/stores/rooms";
import { cn } from "@/lib/utils";

interface DetailPanelProps {
  /** When floating inside a Sheet the width is supplied by the Sheet. */
  floating?: boolean;
}

export function DetailPanel({ floating = false }: DetailPanelProps) {
  const room = useRoomsStore((s) => s.selected);
  // On the phone the details are a whole level of the stack, not a column.
  const { phone } = useShellLayout();
  return (
    <aside
      aria-label="Details"
      // No `border-l`. The seam on this panel's left belongs to the pane before
      // it, which draws its own `border-r` (DESIGN.md → Elevation & Depth: the
      // earlier sibling owns its trailing edge). Identical pixels, one owner.
      className={cn(
        "flex h-full flex-col bg-background",
        phone ? "w-full min-w-0" : !floating && "w-[320px] shrink-0",
      )}
    >
      {/* The Sheet draws its close button here, over whatever would stand first. */}
      {floating && (
        <p
          aria-hidden="true"
          className="flex h-12 shrink-0 items-center border-border border-b px-3 font-medium text-sm"
        >
          Details
        </p>
      )}
      {room !== null ? (
        // The open room's name, topic and people (D-52).
        <div className="min-h-0 flex-1 overflow-y-auto">
          <RoomPeople accountId={room.accountId} roomId={room.roomId} />
        </div>
      ) : (
        <div className="flex flex-1 items-center justify-center p-6">
          <p className="max-w-[16rem] text-center text-muted-foreground text-sm">
            Conversation details will appear here.
          </p>
        </div>
      )}
    </aside>
  );
}
