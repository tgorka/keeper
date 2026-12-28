/**
 * A group room (D-53): a name and its people, typed, on the account the person chose. Rust reads the
 * addresses and says which one is wrong before anything is made. The room is opened as soon as it is
 * there; whom the server would not invite is named here, with the reason and another try.
 */
import { useEffect, useId, useRef, useState } from "react";
import { chatInviteFailed, roomActRefusal } from "@/components/chat/chat-commands";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { useKeptField } from "@/hooks/use-kept-field";
import { goToView } from "@/lib/go-to-view";
import { roomInvite } from "@/lib/ipc/client";
import type { RoomCreatedVm } from "@/lib/ipc/gen/RoomCreatedVm";
import { roomCreate } from "@/lib/ipc/messenger/rooms";
import { logCode, plain } from "@/lib/people/people";
import { composerStore } from "@/lib/stores/composer";
import { newChatStore, useNewChatStore } from "@/lib/stores/new-chat";
import { roomsStore } from "@/lib/stores/rooms";
import { syncErrorMessage } from "@/lib/stores/sync";
import { Address } from "./who";

export const GROUP_FAILED = "The group was not made.";

/** Every address the person typed: one a line, or apart by spaces, commas or semicolons. */
const typed = (people: string) => people.split(/[\s,;]+/).filter((address) => address !== "");

/** A group that was made and whom the server would not invite to it. */
export interface MadeGroup {
  name: string;
  room: RoomCreatedVm;
}

export function NewGroup({
  accountId,
  onNotInvited,
}: {
  accountId: string;
  /** The group stands without some of its people: show {@link NotInvited}. */
  onNotInvited: (made: MadeGroup) => void;
}) {
  const id = useId();
  const busy = useNewChatStore((s) => s.busy);
  const [name, setName] = useState("");
  const [people, setPeople] = useState("");
  const [error, setError] = useState<string | null>(null);
  const kept = (what: string, text: string) => ({
    of: JSON.stringify(["new group", accountId, what]),
    goesAlong: true,
    name: `New group: its ${what}`,
    text,
    account: accountId,
  });
  const keptName = useKeptField(kept("name", name), setName);
  const keptPeople = useKeptField(kept("people", people), setPeople);
  const ready = name.trim() !== "" && typed(people).length > 0 && accountId !== "";

  const make = async () => {
    // Asked of the store, which is set at once: a second press in the same tick makes no second room.
    if (!ready || newChatStore.getState().busy) return;
    newChatStore.getState().setBusy(true);
    setError(null);
    try {
      const room = await roomCreate(accountId, name.trim(), typed(people));
      keptName.settle();
      keptPeople.settle();
      newChatStore.getState().rememberAccount(accountId);
      if (goToView("inbox")) {
        roomsStore.getState().selectRoom({ accountId: room.accountId, roomId: room.roomId });
      }
      if (room.refused.length === 0) done(room);
      else onNotInvited({ name: name.trim(), room });
    } catch (raw) {
      logCode("newGroup.make")(raw);
      setError(plain(syncErrorMessage(raw, GROUP_FAILED)));
    } finally {
      newChatStore.getState().setBusy(false);
    }
  };

  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        void make();
      }}
    >
      <div className="flex flex-col gap-1.5">
        <Label htmlFor={`${id}-name`}>Group name</Label>
        <Input
          {...keptName.field}
          id={`${id}-name`}
          value={name}
          readOnly={busy}
          onChange={(event) => setName(event.target.value)}
        />
      </div>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor={`${id}-people`}>People</Label>
        <Textarea
          {...keptPeople.field}
          id={`${id}-people`}
          rows={3}
          value={people}
          placeholder="@name:server"
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          readOnly={busy}
          aria-invalid={error !== null}
          aria-describedby={error === null ? `${id}-hint` : `${id}-hint ${id}-error`}
          onChange={(event) => {
            setPeople(event.target.value);
            setError(null);
          }}
        />
        <p id={`${id}-hint`} className="text-muted-foreground text-xs">
          Matrix IDs, one on each line. The room is private and end-to-end encrypted: only people
          who are invited can join and read it. What you write and don't send stays on this
          computer.
        </p>
      </div>
      {error !== null && (
        <p id={`${id}-error`} role="alert" className="break-words text-destructive text-sm">
          {error}
        </p>
      )}
      <DialogFooter>
        <Button type="submit" disabled={!ready} aria-disabled={busy}>
          {busy ? "Making the group…" : "Make group"}
        </Button>
      </DialogFooter>
    </form>
  );
}

/** Close the dialog; the room's composer takes the focus once it is there. */
function done({ accountId, roomId }: RoomCreatedVm) {
  composerStore.getState().focusRoomWhenReady({ accountId, roomId });
  newChatStore.getState().close();
}

/** The group stands, and these people are not invited to it. */
export function NotInvited({ name, room }: MadeGroup) {
  // The dialog stays while they are invited: nobody is invited behind a closed one.
  const busy = useNewChatStore((s) => s.busy);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const [refused, setRefused] = useState(room.refused);
  const heading = useRef<HTMLHeadingElement>(null);
  // The form that had the focus is gone.
  useEffect(() => heading.current?.focus(), []);

  const again = async () => {
    if (newChatStore.getState().busy) return;
    newChatStore.getState().setBusy(true);
    const still: typeof refused = [];
    for (const { userId } of refused) {
      if (!here.current) break;
      try {
        await roomInvite(room.accountId, room.roomId, userId);
      } catch (raw) {
        logCode("newGroup.invite")(raw);
        still.push({ userId, reason: roomActRefusal(raw, chatInviteFailed(userId)) });
      }
    }
    newChatStore.getState().setBusy(false);
    if (!here.current) return;
    setRefused(still);
    if (still.length === 0) done(room);
  };

  return (
    <div className="flex flex-col gap-4">
      <div role="alert" className="flex flex-col gap-2">
        <h3 ref={heading} tabIndex={-1} className="break-words font-medium text-sm outline-none">
          {`“${name}” is made. Not invited:`}
        </h3>
        <ul className="flex max-h-60 flex-col gap-2 overflow-y-auto">
          {refused.map(({ userId, reason }) => (
            <li key={userId} className="min-w-0 text-sm">
              <Address>{userId}</Address>
              <p className="break-words text-destructive text-xs">{plain(reason)}</p>
            </li>
          ))}
        </ul>
      </div>
      <DialogFooter>
        <Button type="button" variant="outline" aria-disabled={busy} onClick={() => void again()}>
          {busy ? "Inviting…" : "Try again"}
        </Button>
        <Button type="button" aria-disabled={busy} onClick={() => busy || done(room)}>
          Open the group
        </Button>
      </DialogFooter>
    </div>
  );
}
