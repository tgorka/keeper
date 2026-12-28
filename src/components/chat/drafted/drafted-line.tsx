/**
 * One line above the composer while another program's draft waits for this room (D-53): that there is
 * one, whose it is and how it begins. It leads to that draft on the Drafts stone of the map, or in
 * Approvals where there is no such map, where the person reads it whole and sends or discards it.
 * Nothing here touches the draft or the person's message.
 */
import { FilePenLine } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { DraftedBy } from "@/lib/drafted-facts";
import { openDraft } from "@/lib/open-draft";
import { canLandOnRiverNow } from "@/lib/places/requested-place";
import { useRiverState } from "@/lib/room/river-state";
import { textOf, useDrafted } from "@/lib/stores/proposed-drafts";

export interface DraftedLineProps {
  accountId: string;
  roomId: string;
}

export const MAY_HAVE_GONE =
  "keeper stopped while it was sending this here, so it may have gone: look above first.";
/** Where this window has no Approvals: the messages window. */
export const IN_THE_MAIN_WINDOW = "It waits in Approvals, in keeper's main window.";

/** The first words of a text, on one line. */
function begins(text: string): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > 140 ? `${line.slice(0, 140)}…` : line;
}

export function DraftedLine({ accountId, roomId }: DraftedLineProps) {
  const drafts = useDrafted((state) => state.drafts);
  const rooms = useDrafted((state) => state.rooms);
  const edits = useDrafted((state) => state.edits);
  const hasApprovals = useDrafted((state) => state.hasApprovals);
  const { phone } = useShellLayout();
  // Asked at every drawing: the button names the place it leads to.
  const onStone = useRiverState() === "there" && canLandOnRiverNow();

  // One that is being sent is on its way into the room.
  const here = (drafts ?? []).filter(
    ({ state, room }) =>
      state !== "sending" &&
      rooms[room]?.some((one) => one.accountId === accountId && one.roomId === roomId),
  );
  const [draft] = here;
  if (draft === undefined) return null;
  return (
    <section
      aria-label="Draft from another program"
      className="mb-2 flex flex-col gap-1.5 rounded-md border border-border bg-muted/50 px-3 py-2 text-muted-foreground text-xs"
    >
      <p className="flex min-w-0 items-start gap-1.5">
        <FilePenLine aria-hidden="true" className="mt-px size-3.5 shrink-0" />
        <span className="min-w-0 [overflow-wrap:anywhere]">
          <DraftedBy draft={draft} />
        </span>
      </p>
      <blockquote className="min-w-0 rounded-sm border border-border bg-background px-2 py-1 text-foreground">
        <bdi className="line-clamp-2 [overflow-wrap:anywhere]">{begins(textOf(draft, edits))}</bdi>
      </blockquote>
      {draft.state === "maybe_sent" && (
        <p role="status" className="text-foreground">
          {MAY_HAVE_GONE}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {hasApprovals ? (
          <Button
            type="button"
            variant="outline"
            size="xs"
            className={phone ? "h-11" : undefined}
            onClick={() => openDraft(draft.id)}
          >
            {onStone ? "Open the draft" : "Open in Approvals"}
          </Button>
        ) : (
          <span>{IN_THE_MAIN_WINDOW}</span>
        )}
        {here.length > 1 && (
          <span>
            {here.length - 1} more {here.length === 2 ? "waits" : "wait"} for this room.
          </span>
        )}
      </div>
    </section>
  );
}
