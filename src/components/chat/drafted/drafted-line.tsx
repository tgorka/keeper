/**
 * One line above the composer while another program's draft waits for this room (D-52), with the
 * offer to use or discard it. It says what Approvals says, in short: whose text it is, who reads
 * here, where its links lead and whom it calls, before the text is in the composer.
 *
 * Using it puts the text into the ordinary composer, where it is the person's and goes only when they
 * send it. What they were writing there is never replaced without a yes, and a line that would be a
 * command is put there as the text it is.
 */
import { FilePenLine } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { fieldOf } from "@/components/chat/drafted/composer-field";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { DraftedBy, LeadsAndCalls, readersOf } from "@/lib/drafted-facts";
import { neverACommand } from "@/lib/drafted-text";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { useConversationStores } from "@/lib/stores/conversation-stores";
import {
  discardDrafted,
  proposedDraftsStore,
  ripe,
  takeDrafted,
  textOf,
  useDrafted,
} from "@/lib/stores/proposed-drafts";

export interface DraftedLineProps {
  accountId: string;
  roomId: string;
}

export const MAY_HAVE_GONE =
  "keeper stopped while it was sending this here, or putting it into your message, so it may have gone: look above first.";
export const REPLACE_TITLE = "Replace what you wrote?";
export const REPLACE_BODY =
  "Your own unsent text stands in this chat. The program's draft would take its place.";
const FINISH_EDITING = "Finish or cancel the message you are editing first.";
const STILL_OPENING = "This chat is not ready to take a text yet. Try again in a moment.";

/** The first words of a text, on one line. */
function begins(text: string): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > 140 ? `${line.slice(0, 140)}…` : line;
}

/** How long a text is, where the composer cannot show it whole. */
function lengthOf(text: string): string | null {
  const lines = text.split("\n").length;
  if (lines > 5) return `It is ${lines} lines long.`;
  return text.length > 300 ? `It is ${text.length.toLocaleString()} characters long.` : null;
}

/** One line a room: what was asked in one is never answered in the next. */
export const DraftedLine = (room: DraftedLineProps) => (
  <LineOfRoom key={`${room.accountId} ${room.roomId}`} {...room} />
);

function LineOfRoom({ accountId, roomId }: DraftedLineProps) {
  const { composer } = useConversationStores();
  const drafts = useDrafted((state) => state.drafts);
  const rooms = useDrafted((state) => state.rooms);
  const edits = useDrafted((state) => state.edits);
  const { phone } = useShellLayout();
  const [asking, setAsking] = useState<string | null>(null);
  const shown = useRef(false);
  useEffect(() => {
    shown.current = true;
    return () => {
      shown.current = false;
    };
  }, []);

  const roomOf = (draft: MessagesDraftVm) =>
    rooms[draft.room]?.find((one) => one.accountId === accountId && one.roomId === roomId);
  // One that is being sent is Approvals' for now.
  const here = (drafts ?? []).filter(
    (draft) => draft.state !== "sending" && roomOf(draft) !== undefined,
  );
  const [draft] = here;
  const room = draft && roomOf(draft);
  if (draft === undefined || room === undefined) return null;

  const text = textOf(draft, edits);
  const length = lengthOf(text);
  const size = phone ? "h-11" : undefined;

  /** Put the draft into the composer, after the person's yes where something stands there. */
  const use = async (id: string, agreed: boolean) => {
    const field = fieldOf(composer);
    // What keeps the text out of the message now: the person is elsewhere, or wrote there meanwhile.
    const kept = async () => {
      const stands = (await field?.stands()) ?? "busy";
      if (field === undefined || fieldOf(composer) !== field || !shown.current) return "gone";
      return stands === "free" || (stands === "text" && agreed) ? null : stands;
    };
    const why = await kept();
    const one = ripe(id);
    if (one === undefined || one.state === "sending" || !shown.current) return;
    if (why === "text") setAsking(id);
    else if (why !== null) toast(why === "editing" ? FINISH_EDITING : STILL_OPENING);
    if (why !== null || field === undefined) return;
    const text = neverACommand(textOf(one, proposedDraftsStore.getState().edits));
    // keeper holds it first: the message box is as it was until then.
    await takeDrafted(id, async () => {
      if ((await kept()) !== null) return false;
      return await field.put(text);
    });
  };
  const discard = async (id: string) => {
    // The button goes with the line: the keyboard goes on in the message, but for the phone, where
    // that would open its own.
    if ((await discardDrafted(id)) && shown.current && !phone) composer.getState().requestFocus();
  };

  return (
    <section
      aria-label="Draft from another program"
      className="mb-2 flex flex-col gap-1.5 rounded-md border border-border bg-muted/50 px-3 py-2 text-muted-foreground text-xs"
    >
      <p className="flex min-w-0 items-start gap-1.5">
        <FilePenLine aria-hidden="true" className="mt-px size-3.5 shrink-0" />
        <span className="min-w-0 [overflow-wrap:anywhere]">
          <DraftedBy draft={draft} /> {readersOf(room)}.
        </span>
      </p>
      <blockquote className="min-w-0 rounded-sm border border-border bg-background px-2 py-1 text-foreground">
        <bdi className="line-clamp-2 [overflow-wrap:anywhere]">{begins(text)}</bdi>
      </blockquote>
      {length !== null && <p>{length}</p>}
      <LeadsAndCalls text={text} />
      {draft.state === "maybe_sent" && (
        <p role="status" className="text-foreground">
          {MAY_HAVE_GONE}
        </p>
      )}
      {/* The buttons are this draft's own: a key still held on the last one's finds them gone. */}
      <div key={draft.id} className="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          variant="outline"
          size="xs"
          className={size}
          onClick={() => void use(draft.id, false)}
        >
          Use it
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="xs"
          className={size}
          onClick={() => void discard(draft.id)}
        >
          Discard
        </Button>
        {here.length > 1 && (
          <span>
            {here.length - 1} more {here.length === 2 ? "waits" : "wait"} for this room.
          </span>
        )}
      </div>
      <AlertDialog open={asking !== null} onOpenChange={(open) => !open && setAsking(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{REPLACE_TITLE}</AlertDialogTitle>
            <AlertDialogDescription>{REPLACE_BODY}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Keep mine</AlertDialogCancel>
            <AlertDialogAction onClick={() => asking !== null && void use(asking, true)}>
              Replace mine
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
