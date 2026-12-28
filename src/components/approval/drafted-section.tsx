/**
 * What programs on this computer drafted, in Approvals (D-53): the whole text and everything a person
 * should know of it, above the buttons that decide. Nothing here goes anywhere before Send is
 * pressed, and then exactly the text that stands there goes, once.
 */
import { TriangleAlert } from "lucide-react";
import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Textarea } from "@/components/ui/textarea";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { useUnkeptFile } from "@/lib/close-edits";
import { DraftedBy, LeadsAndCalls, readersOf, Theirs } from "@/lib/drafted-facts";
import { isACommand } from "@/lib/drafted-text";
import { KEPT } from "@/lib/field-marks";
import { formatDraftAge } from "@/lib/format-time";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { openRoom } from "@/lib/open-room";
import { useAccountsStore } from "@/lib/stores/accounts";
import {
  discardDrafted,
  editDrafted,
  editKey,
  goesFromApprovals,
  proposedDraftsStore,
  rowsJustMoved,
  rowsMoved,
  sameRoom,
  sendDrafted,
  standingOf,
  textOf,
  useDrafted,
  useKeptEdit,
} from "@/lib/stores/proposed-drafts";
import { cn } from "@/lib/utils";

export const DRAFTED_TITLE = "From programs on this computer";
export const DRAFTED_LEAD =
  "Read each one whole: it goes only when you press Send, and the program never hears what you did. One you leave alone goes after a week.";
export const NO_SUCH_ROOM = "None of your accounts is in this room, so it cannot be sent.";
export const LIKE_A_COMMAND =
  "It begins with /, as a command in a chat does, and Undo would give it back there as one. Change how it begins to send it.";
export const MAYBE_SENT =
  "keeper stopped while it was sending this, so it may have gone. Look in the room before you send it again.";
export const ACCOUNT_GONE =
  "The account that would have sent this is no longer in its room. Choose who sends it.";
export const ROOM_CHANGED = "Its room changed while you read this. Look again before you send it.";

/** What stands above a draft that was asked for, so that it is seen where the list was scrolled to. */
const ABOVE_PX = 16;

/** The section, and nothing at all while no program's draft waits. */
export function DraftedSection() {
  const drafts = useDrafted((state) => state.drafts);
  const failed = useDrafted((state) => state.failed);
  const headingId = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const count = drafts?.length ?? 0;
  const before = useRef(count);
  useEffect(() => {
    // The button that was pressed went with its draft: the keyboard stays in the list.
    if (count < before.current && document.activeElement === document.body) {
      heading.current?.focus();
    }
    before.current = count;
  }, [count]);
  if (drafts === null || (count === 0 && failed === null)) {
    // Not read yet, or nothing waits; that it could not be read is said once there is a list to doubt.
    return failed === null ? null : <Failed sentence={failed} />;
  }
  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-3 px-4 pt-6 pane-sm:px-6">
      <div>
        <h2
          id={headingId}
          ref={heading}
          tabIndex={-1}
          className="font-heading text-sm font-semibold outline-none"
        >
          {DRAFTED_TITLE}
        </h2>
        <p className="max-w-[65ch] text-muted-foreground text-xs">{DRAFTED_LEAD}</p>
      </div>
      {failed !== null && <Failed sentence={failed} />}
      <ul className="flex flex-col gap-3">
        {drafts.map((draft) => (
          <li key={draft.id}>
            <DraftedCard draft={draft} />
          </li>
        ))}
      </ul>
    </section>
  );
}

function Failed({ sentence }: { sentence: string }) {
  return (
    <p role="status" className="px-4 pt-4 text-muted-foreground text-xs pane-sm:px-6">
      Drafts from programs on this computer could not be read now: {sentence}
    </p>
  );
}

/** One draft whole, with all a person should know of it: here, and by itself on the Drafts stone. */
export function DraftedCard({ draft }: { draft: MessagesDraftVm }) {
  // `undefined` until the address was looked up.
  const rooms = useDrafted((state) => state.rooms[draft.room]);
  const edits = useDrafted((state) => state.edits);
  const sending = useDrafted((state) => state.sending);
  const opened = useDrafted((state) => state.opened === draft.id);
  const { phone } = useShellLayout();
  const headingId = useId();
  const [editing, setEditing] = useState(false);
  const card = useRef<HTMLElement>(null);
  // Asked for from its room: the person stands before it, and a screen reader begins with it.
  useEffect(() => {
    if (!opened) return;
    const list = card.current?.closest('[data-slot="scroll-area-viewport"]');
    // Up and down alone: a narrow window's column still slides in, and must not be scrolled aside.
    if (card.current && list) {
      const { top } = card.current.getBoundingClientRect();
      list.scrollTop += top - list.getBoundingClientRect().top - ABOVE_PX;
    }
    card.current?.focus({ preventScroll: true });
    proposedDraftsStore.setState({ opened: null });
    // The second half of a double click there falls on nothing here.
    rowsMoved();
  }, [opened]);
  // The account that sends and its room, as the person read them. Only the person puts another in
  // their place: one that is gone leaves nobody to send.
  const [read, setRead] = useState<AddressedRoomVm | null>(null);
  const [accountGone, setAccountGone] = useState(false);
  const now = rooms?.find(
    ({ accountId, roomId }) => accountId === read?.accountId && roomId === read.roomId,
  );
  if (rooms !== undefined && read !== null && now === undefined) {
    setRead(null);
    setAccountGone(true);
  } else if (rooms?.length === 1 && read === null && !accountGone) {
    // One account needs no question, the first time.
    setRead(rooms[0]);
  }

  const standing = standingOf(draft, sending);
  const text = textOf(draft, edits);
  const changed = text !== draft.text;
  // A quit is asked about like that of any unsent text, and what an earlier run kept is there again.
  useUnkeptFile(changed, editKey(draft.id), "message");
  useKeptEdit(draft);
  const here = now ?? rooms?.[0];
  const looksAgain = read !== null && now !== undefined && !sameRoom(read, now);
  const busy = standing === "sending";
  const size = phone ? "h-11" : undefined;

  // What the person says of the room and the account, unless the press was meant for what stood here
  // a moment ago. What it asked goes, and Send stands where that was.
  const agree = (to: AddressedRoomVm | undefined) => {
    if (to === undefined || rowsJustMoved()) return;
    setRead(to);
    setAccountGone(false);
    rowsMoved();
  };
  const send = async (to: AddressedRoomVm) => {
    // A press that does not count, or a text that did not go, leaves the person where they were.
    if (await sendDrafted(draft.id, to)) {
      setEditing(false);
      const open = { label: "Open the room", onClick: () => openRoom(to) };
      toast(`Your message goes to ${to.name}.`, { action: open });
    }
  };

  return (
    <article
      ref={card}
      tabIndex={-1}
      aria-labelledby={headingId}
      className={cn(
        "flex flex-col gap-3 rounded-xl border border-border bg-card p-4 text-sm outline-none focus:border-ring",
        FOCUS_RING,
      )}
    >
      <header className="flex items-baseline justify-between gap-3">
        <h3 id={headingId} className="min-w-0 text-title [overflow-wrap:anywhere]">
          {rooms === undefined ? (
            "Looking for its room…"
          ) : here === undefined ? (
            "For a room you are not in"
          ) : (
            <>
              For <bdi>{here.name}</bdi>
            </>
          )}
        </h3>
        <span className="shrink-0 text-muted-foreground text-xs">{formatDraftAge(draft.atMs)}</span>
      </header>

      <div className="flex flex-col gap-1.5 text-muted-foreground">
        {here !== undefined && (
          <p>
            {readersOf(here)}.
            {rooms?.length === 1 && now !== undefined && (
              <>
                {" "}
                You send it as <AccountName accountId={here.accountId} />.
              </>
            )}
          </p>
        )}
        <p>
          <DraftedBy draft={draft} />
        </p>
        <p>
          It names the room <Theirs mono>{draft.room}</Theirs>
          {draft.session !== null && (
            <>
              {" "}
              and the session <Theirs mono>{draft.session}</Theirs>
            </>
          )}
          .
        </p>
        <LeadsAndCalls text={text} />
      </div>

      <figure className="flex flex-col gap-1">
        <figcaption className="text-muted-foreground text-xs">
          {changed ? "The text, as you changed it" : "The text, as it wrote it"}
        </figcaption>
        {editing ? (
          <Textarea
            {...KEPT}
            autoFocus
            aria-label="Text of the draft"
            // What is on its way is what stands here.
            readOnly={busy}
            value={text}
            onChange={(event) => editDrafted(draft.id, event.target.value)}
          />
        ) : (
          <blockquote
            data-slot="drafted-text"
            // Whole, never cut: Send stands under it. Clipped to its own box, each line in its
            // own direction, so no character draws over what keeper says around it.
            className="isolate overflow-hidden whitespace-pre-wrap rounded-md border border-border bg-background px-3 py-2 [overflow-wrap:anywhere] [unicode-bidi:plaintext]"
          >
            {text}
          </blockquote>
        )}
      </figure>

      {accountGone && rooms?.length !== 0 && <Warns>{ACCOUNT_GONE}</Warns>}
      {rooms !== undefined && (rooms.length > 1 || (accountGone && rooms.length > 0)) && (
        <div className="flex flex-col gap-2">
          <p id={`${headingId}-as`}>Which of your accounts sends it?</p>
          <RadioGroup
            aria-labelledby={`${headingId}-as`}
            value={read?.accountId ?? ""}
            onValueChange={(accountId) => agree(rooms.find((one) => one.accountId === accountId))}
            disabled={busy}
            className="gap-2"
          >
            {rooms.map((one) => (
              <AccountChoice key={one.accountId} accountId={one.accountId} phone={phone} />
            ))}
          </RadioGroup>
        </div>
      )}
      {looksAgain && read !== null && (
        <div className="flex flex-wrap items-center gap-2">
          <Warns>
            {ROOM_CHANGED} It was <bdi>{read.name}</bdi>, {readersOf(read)}.
          </Warns>
          <Button type="button" variant="outline" className={size} onClick={() => agree(now)}>
            I have looked
          </Button>
        </div>
      )}
      {rooms !== undefined && rooms.length === 0 && <Warns>{NO_SUCH_ROOM}</Warns>}
      {rooms?.length !== 0 && isACommand(text) && <Warns>{LIKE_A_COMMAND}</Warns>}
      {standing === "maybe_sent" && <Warns>{MAYBE_SENT}</Warns>}

      <div className="flex flex-wrap items-center gap-2">
        {rooms?.length !== 0 && (
          <>
            <Button
              type="button"
              className={size}
              disabled={read === null || looksAgain || busy || !goesFromApprovals(text)}
              onClick={() => read !== null && void send(read)}
            >
              {busy ? "Sending…" : standing === "maybe_sent" ? "Send it again" : "Send"}
            </Button>
            <Button
              type="button"
              variant="outline"
              className={size}
              disabled={busy}
              onClick={() => {
                setEditing((now) => !now);
                rowsMoved();
              }}
            >
              {editing ? "Done" : "Edit"}
            </Button>
            {changed && (
              <Button
                type="button"
                variant="ghost"
                className={size}
                disabled={busy}
                onClick={() => {
                  editDrafted(draft.id, null);
                  rowsMoved();
                }}
              >
                Undo my changes
              </Button>
            )}
            {here !== undefined && (
              <Button type="button" variant="ghost" className={size} onClick={() => openRoom(here)}>
                Open the room
              </Button>
            )}
          </>
        )}
        <Button
          type="button"
          variant="ghost"
          className={size}
          disabled={busy}
          onClick={() => void discardDrafted(draft.id)}
        >
          Discard
        </Button>
      </div>
    </article>
  );
}

/** The person's account as they know it; keeper's own id for one that is not signed in here. */
function AccountName({ accountId }: { accountId: string }) {
  const userId = useAccountsStore(
    ({ accounts }) => accounts.find((one) => one.accountId === accountId)?.userId,
  );
  return <bdi>{userId ?? accountId}</bdi>;
}

function AccountChoice({ accountId, phone }: { accountId: string; phone: boolean }) {
  const id = useId();
  return (
    <div className={phone ? "flex min-h-11 items-center gap-2" : "flex items-center gap-2"}>
      <RadioGroupItem id={id} value={accountId} />
      <Label htmlFor={id} className="min-w-0 font-normal [overflow-wrap:anywhere]">
        <AccountName accountId={accountId} />
      </Label>
    </div>
  );
}

export function Warns({ children }: { children: ReactNode }) {
  return (
    <p role="status" className="flex items-start gap-2 text-foreground">
      <TriangleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-held" />
      <span>{children}</span>
    </p>
  );
}
