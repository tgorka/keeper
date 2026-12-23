/**
 * The open room in its details (D-52): its name and topic, who is in it and who is invited, and
 * what the room lets this account change. Rust says what that is; nothing else is offered.
 *
 * It is no subscription: the list is read from this device first and from the server once after,
 * and again when the timeline shows something that is no message, as a membership is.
 */
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { chatInvited, chatInviteFailed } from "@/components/chat/chat-commands";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { PersonRow } from "@/components/chat/room-people/person-row";
import { RemovePersonDialog } from "@/components/chat/room-people/remove-person-dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { logFailure } from "@/lib/failure";
import { roomInvite, roomSetTopic } from "@/lib/ipc/client";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { roomPeople, roomRename } from "@/lib/ipc/messenger/rooms";
import { useConversationTimeline } from "@/lib/stores/conversation-stores";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { TimelineState } from "@/lib/stores/timeline";

export interface RoomPeopleProps {
  accountId: string;
  roomId: string;
}

/** Long enough to type a name, and for a sync's burst of changes to settle. */
const READ_DELAY_MS = 150;

export const PEOPLE_FAILED = "keeper couldn't read who is in this room.";
export const TOPIC_FAILED =
  "The topic was not changed: the server refused it or could not be reached.";
export const bridgedSentence = (network: string) =>
  `This room is ${network}'s. Its people and its name are changed in ${network}.`;
/** Which of the room's people are drawn, when not all of them are. */
export function shownSentence(room: RoomPeopleVm, searched: boolean): string | null {
  const { people, found, total, complete } = room;
  if (!complete)
    return `keeper couldn't read everybody from the server. It knows ${found} ${searched ? "with that name" : `of ${total} people`}.`;
  if (found <= people.length) return null;
  return searched
    ? `The first ${people.length} of ${found} people with that name are shown.`
    : `The first ${people.length} of ${total} people are shown. Search by name to find the others.`;
}
/** Past this many a room is searched by name, as `room_people` answers no more at once. */
const MANY = 200;

/** The newest item that is no message: a membership, a name, a topic. Older pages do not move it. */
function newestChange({ items }: TimelineState): string | null {
  for (let at = items.length - 1; at >= 0; at -= 1) {
    if (items[at].kind === "other") return items[at].key;
  }
  return null;
}

/** Another room is another panel: nothing typed or read for one is shown in the next. */
export function RoomPeople({ accountId, roomId }: RoomPeopleProps) {
  return <OpenRoom key={`${accountId} ${roomId}`} accountId={accountId} roomId={roomId} />;
}

function OpenRoom({ accountId, roomId }: RoomPeopleProps) {
  const id = useId();
  const change = useConversationTimeline(newestChange);
  const [room, setRoom] = useState<RoomPeopleVm | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [removing, setRemoving] = useState<RoomPersonVm | null>(null);
  const [done, setDone] = useState("");
  const heading = useRef<HTMLHeadingElement>(null);
  const askedFrom = useRef<HTMLButtonElement>(null);
  const asked = useRef(0);
  // What the list was last read for: the name searched, and whether the server answered.
  const [drawn, setDrawn] = useState({ named: "", asked: false });
  const named = search.trim();

  /** Read the list, from this device and then the server. Only the newest read is drawn. */
  const read = useCallback(async () => {
    asked.current += 1;
    const turn = asked.current;
    for (const ask of [false, true]) {
      try {
        const vm = await roomPeople(accountId, roomId, { named: named || undefined, ask });
        if (turn !== asked.current) return;
        setRoom(vm);
        setDrawn({ named, asked: ask });
        setFailed(null);
      } catch (raw) {
        logFailure("roomPeople.read")(raw);
        if (turn !== asked.current) return;
        setFailed(syncErrorMessage(raw, PEOPLE_FAILED));
      }
    }
  }, [accountId, roomId, named]);

  // An act that ends later reads what is searched for then, not what was when it began.
  const readNow = useRef(read);
  useEffect(() => {
    readNow.current = read;
  }, [read]);

  // The first read is at once; a later one waits for the typing or the sync to settle.
  const first = useRef(true);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `change` is what says to read again.
  useEffect(() => {
    const wait = first.current ? 0 : READ_DELAY_MS;
    first.current = false;
    const timer = setTimeout(() => void read(), wait);
    return () => {
      clearTimeout(timer);
      asked.current += 1;
    };
  }, [read, change]);

  if (room === null) {
    return (
      <p role={failed === null ? "status" : "alert"} className="p-3 text-muted-foreground text-sm">
        {failed ?? "Reading who is in this room…"}
      </p>
    );
  }

  const rename = async (name: string) => {
    await roomRename(accountId, roomId, name);
    setRoom((held) => held && { ...held, name });
    setDone("The name is changed for everyone.");
  };
  const setTopic = async (topic: string) => {
    await roomSetTopic(accountId, roomId, topic).catch((raw: unknown) => {
      logFailure("roomPeople.topic")(raw);
      throw { message: TOPIC_FAILED };
    });
    setRoom((held) => held && { ...held, topic });
    setDone("The topic is changed for everyone.");
  };
  // Until the server answered, what the device knows is not worth a sentence.
  const shown = drawn.asked ? shownSentence(room, drawn.named !== "") : null;

  return (
    <div className="flex min-w-0 flex-col">
      <section aria-label="Room" className="flex flex-col gap-3 border-border border-b p-3">
        {room.network !== null && (
          <p className="text-muted-foreground text-xs">{bridgedSentence(room.network)}</p>
        )}
        <InlineEdit
          label="Name"
          value={room.name}
          empty="No name"
          required
          save={room.canRename ? rename : null}
        />
        {(room.canSetTopic || room.topic) && (
          <InlineEdit
            label="Topic"
            value={room.topic}
            empty="No topic"
            save={room.canSetTopic ? setTopic : null}
          />
        )}
      </section>
      <section aria-labelledby={`${id}-people`} className="flex flex-col gap-2 p-3">
        <h2
          id={`${id}-people`}
          ref={heading}
          tabIndex={-1}
          className="flex items-baseline gap-2 font-medium text-sm outline-none"
        >
          People{" "}
          <span className="font-mono text-muted-foreground text-xs tabular-nums">{room.total}</span>
        </h2>
        {room.canInvite && (
          <Invite
            accountId={accountId}
            roomId={roomId}
            onInvited={(user) => {
              setDone(chatInvited(user));
              void readNow.current();
            }}
          />
        )}
        {shown !== null && <p className="text-muted-foreground text-xs">{shown}</p>}
        {(room.total > MANY || search !== "") && (
          <Input
            type="search"
            aria-label="Search people by name"
            placeholder="Search by name"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
        )}
        <p role="status" className="text-muted-foreground text-xs empty:hidden">
          {done}
        </p>
        {failed !== null && (
          <p role="alert" className="text-destructive text-xs">
            {failed}
          </p>
        )}
        {room.people.length === 0 ? (
          <p className="text-muted-foreground text-sm">Nobody here has that name.</p>
        ) : (
          <ul aria-labelledby={`${id}-people`} className="flex flex-col">
            {room.people.map((person) => (
              <PersonRow
                key={person.userId}
                person={person}
                onRemove={(from) => {
                  askedFrom.current = from;
                  setRemoving(person);
                }}
              />
            ))}
          </ul>
        )}
      </section>
      <RemovePersonDialog
        accountId={accountId}
        roomId={roomId}
        person={removing}
        onClose={(removed) => {
          if (removed && removing !== null) {
            setDone(`${removing.name} is removed.`);
            void readNow.current();
          }
          setRemoving(null);
        }}
        focusAfter={(removed) => (removed ? heading : askedFrom).current?.focus()}
      />
    </div>
  );
}

function Invite({
  accountId,
  roomId,
  onInvited,
}: RoomPeopleProps & { onInvited: (user: string) => void }) {
  const id = useId();
  const [address, setAddress] = useState("");
  const [inviting, setInviting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const user = address.trim();

  const invite = async () => {
    if (user === "" || inviting) return;
    setInviting(true);
    setError(null);
    try {
      await roomInvite(accountId, roomId, user);
      setAddress("");
      onInvited(user);
    } catch (raw) {
      logFailure("roomPeople.invite")(raw);
      setError(chatInviteFailed(user));
    } finally {
      setInviting(false);
    }
  };

  return (
    <form
      className="flex flex-col gap-1.5"
      onSubmit={(event) => {
        event.preventDefault();
        void invite();
      }}
    >
      <Label htmlFor={`${id}-invite`} className="text-xs">
        Invite someone
      </Label>
      <div className="flex gap-2">
        <Input
          id={`${id}-invite`}
          value={address}
          placeholder="@name:server"
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          readOnly={inviting}
          aria-invalid={error !== null}
          aria-describedby={error === null ? undefined : `${id}-error`}
          onChange={(event) => {
            setAddress(event.target.value);
            setError(null);
          }}
        />
        <Button type="submit" variant="outline" disabled={user === ""} aria-disabled={inviting}>
          {inviting ? "Inviting…" : "Invite"}
        </Button>
      </div>
      {error !== null && (
        <p id={`${id}-error`} role="alert" className="break-words text-destructive text-xs">
          {error}
        </p>
      )}
    </form>
  );
}
