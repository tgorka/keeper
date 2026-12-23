/**
 * One line above the composer while another program's draft waits for this room (D-52), with the
 * offer to use or discard it. It says what Approvals says, in short: whose text it is, who reads
 * here, where its links lead and whom it calls, before the text is in the composer.
 *
 * Using it types the text into the ordinary composer, where it is the person's and goes only when they
 * send it. That is offered only while nothing of theirs is there; else the button says why not. A line
 * that would be a command is typed as the text it is.
 */
import { FilePenLine } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { type ComposerStands, fieldOf, useStands } from "@/components/chat/drafted/composer-field";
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
  rowsMoved,
  takeDrafted,
  textOf,
  useDrafted,
} from "@/lib/stores/proposed-drafts";
import { cn } from "@/lib/utils";

export interface DraftedLineProps {
  accountId: string;
  roomId: string;
}

export const MAY_HAVE_GONE =
  "keeper stopped while it was sending this here, or putting it into your message, so it may have gone: look above first.";
/** Why a draft is not typed into the message now. */
export const NOT_NOW: Record<Exclude<ComposerStands, "free">, string> = {
  text: "You have unsent text here. Send or clear it first, or open the draft in Approvals.",
  files: "You have unsent files here. Send or remove them first, or open the draft in Approvals.",
  answering:
    "You are editing or answering a message here. Finish or cancel that first, or open the draft in Approvals.",
  elsewhere:
    "Unsent text of yours is kept for this chat from another window. Open the chat again to see it, or open the draft in Approvals.",
  unread:
    "keeper couldn't read whether you have unsent text here. Open the draft in Approvals instead.",
  busy: "This chat is not ready to take a text yet.",
};
/** How often the text kept for the room is looked at while the line stands there. */
export const LOOK_MS = 2_000;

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
  const stands = useStands(composer);
  const reasonId = useId();
  // What is kept for this room while the message is empty: another window may write there.
  const [kept, setKept] = useState<ComposerStands>("free");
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
  const offered = draft !== undefined && room !== undefined;
  useEffect(() => {
    if (!offered || stands !== "free") return;
    let on = true;
    const look = async () => {
      const now = await fieldOf(composer)?.kept();
      if (on && now !== undefined) setKept(now);
    };
    void look();
    const timer = setInterval(look, LOOK_MS);
    return () => {
      on = false;
      clearInterval(timer);
      setKept("free");
    };
  }, [offered, stands, composer]);
  const why = stands === "free" ? kept : stands;
  // Why not comes and goes under the buttons, and moves them.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `why` is what changes.
  useLayoutEffect(() => {
    if (offered) rowsMoved();
  }, [offered, why]);
  if (draft === undefined || room === undefined) return null;

  const text = textOf(draft, edits);
  const length = lengthOf(text);
  const size = phone ? "h-11" : undefined;

  /** Type the draft into the message, while nothing of the person's is there. */
  const use = (id: string) => {
    // Looked at first, while the press is what it is.
    const one = ripe(id);
    if (one === undefined || one.state === "sending" || why !== "free") return;
    const words = neverACommand(textOf(one, proposedDraftsStore.getState().edits));
    void takeDrafted(id, async () => {
      if ((await fieldOf(composer)?.kept()) !== "free") return false;
      // Nothing waits from here to the typing, which looks at the message once more.
      return shown.current && ((await fieldOf(composer)?.type(words)) ?? false);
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
          // Off and still there: a screen reader comes to it, and hears why.
          aria-disabled={why !== "free"}
          aria-describedby={why === "free" ? undefined : reasonId}
          className={cn(size, "aria-disabled:cursor-not-allowed aria-disabled:opacity-50")}
          onClick={() => use(draft.id)}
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
      {why !== "free" && <p id={reasonId}>{NOT_NOW[why]}</p>}
    </section>
  );
}
