/**
 * The open room in its details (D-53): its name and topic, who is in it and who is invited, and
 * what the room lets this account change. Rust says what that is; nothing else is offered.
 *
 * It is no subscription: the list is read from this device, and again when the timeline shows
 * something that is no message, as a membership is. The server is asked only for whom this device
 * does not know: at first, after an act, and once somebody came or went. Nothing is read or asked
 * while the window is hidden.
 */
import { useCallback, useEffect, useId, useRef, useState, useSyncExternalStore } from "react";
import { chatInvited, chatInviteFailed, roomActRefusal } from "@/components/chat/chat-commands";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { PersonRow } from "@/components/chat/room-people/person-row";
import { RemovePersonDialog } from "@/components/chat/room-people/remove-person-dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { roomInvite, roomSetTopic } from "@/lib/ipc/client";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { roomPeople, roomRename } from "@/lib/ipc/messenger/rooms";
import { logCode, plain } from "@/lib/people/people";
import { useConversationTimeline } from "@/lib/stores/conversation-stores";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { TimelineState } from "@/lib/stores/timeline";
import { calledOf } from "./who";

export interface RoomPeopleProps {
  accountId: string;
  roomId: string;
}

/** Long enough to type a name, and for a sync's burst of changes to settle. */
const READ_DELAY_MS = 150;

export const PEOPLE_FAILED = "keeper couldn't read who is in this room.";
export const UNSETTLED =
  "Nothing can be changed here yet: keeper does not know whether a bridge made this room.";
export const TOPIC_FAILED =
  "The topic was not changed: the server refused it or could not be reached.";
export const bridgedSentence = (network: string) =>
  `This room is ${plain(network)}'s. Its people and its name are changed there.`;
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

const followSight = (changed: () => void) => {
  document.addEventListener("visibilitychange", changed);
  return () => document.removeEventListener("visibilitychange", changed);
};
const inSight = () => document.visibilityState !== "hidden";

/** Who is in the room and who is invited, to tell whether somebody came or went. */
const membersOf = ({ total, people }: RoomPeopleVm) =>
  JSON.stringify([total, people.map(({ userId, invited }) => [userId, invited])]);

/** Another room is another panel: nothing typed or read for one is shown in the next. */
export function RoomPeople({ accountId, roomId }: RoomPeopleProps) {
  return <OpenRoom key={`${accountId} ${roomId}`} accountId={accountId} roomId={roomId} />;
}

function OpenRoom({ accountId, roomId }: RoomPeopleProps) {
  const id = useId();
  const change = useConversationTimeline(newestChange);
  const seen = useSyncExternalStore(followSight, inSight);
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

  /** The server is to be asked: at first, after an act, and once somebody came or went. */
  const due = useRef(true);
  const members = useRef<{ named: string; of: string } | null>(null);
  /**
   * Read the list from this device and then, where that is due and this device does not know
   * everybody, from the server. Only the newest read is drawn.
   */
  const read = useCallback(async () => {
    asked.current += 1;
    const turn = asked.current;
    /** Whether everybody is known now: then there is nothing to ask the server for. */
    const draw = async (ask: boolean): Promise<boolean> => {
      const vm = await roomPeople(accountId, roomId, { named: named || undefined, ask });
      if (turn !== asked.current) return true;
      const of = membersOf(vm);
      // Compared with the same search alone: another one finds others, and nobody came or went.
      if (!ask && members.current?.named === named && members.current.of !== of) due.current = true;
      members.current = { named, of };
      if (ask || vm.complete) due.current = false;
      setRoom(vm);
      setDrawn((held) => ({ named, asked: ask || vm.complete || held.asked }));
      setFailed(null);
      return vm.complete;
    };
    try {
      if (!(await draw(false)) && due.current) await draw(true);
    } catch (raw) {
      logCode("roomPeople.read")(raw);
      if (turn !== asked.current) return;
      setFailed(plain(syncErrorMessage(raw, PEOPLE_FAILED)));
    }
  }, [accountId, roomId, named]);

  // An act that ends later reads what is searched for then, not what was when it began.
  const newest = useRef(read);
  useEffect(() => {
    newest.current = read;
  }, [read]);
  const readAgain = () => {
    due.current = true;
    void newest.current();
  };

  // The first read is at once; a later one waits for the typing or the sync to settle.
  const first = useRef(true);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `change` is what says to read again.
  useEffect(() => {
    if (!seen) return;
    const wait = first.current ? 0 : READ_DELAY_MS;
    first.current = false;
    const timer = setTimeout(() => void read(), wait);
    return () => {
      clearTimeout(timer);
      asked.current += 1;
    };
  }, [read, change, seen]);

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
      logCode("roomPeople.topic")(raw);
      throw { message: roomActRefusal(raw, TOPIC_FAILED) };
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
        {drawn.asked && !room.settled && (
          <div role="alert" className="flex flex-col items-start gap-1.5">
            <p className="text-muted-foreground text-xs">{UNSETTLED}</p>
            <Button type="button" variant="outline" size="sm" onClick={readAgain}>
              Try again
            </Button>
          </div>
        )}
        <InlineEdit
          of={`${accountId} ${roomId}`}
          label="Name"
          value={room.name}
          empty="No name"
          required
          save={room.canRename ? rename : null}
        />
        {(room.canSetTopic || room.topic) && (
          <InlineEdit
            of={`${accountId} ${roomId}`}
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
            encrypted={room.encrypted}
            onInvited={(user) => {
              setDone(chatInvited(user));
              readAgain();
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
            setDone(`${calledOf(removing)} is removed.`);
            readAgain();
          }
          setRemoving(null);
        }}
        focusAfter={(removed) => (removed ? heading : askedFrom).current?.focus()}
      />
    </div>
  );
}

/** What somebody invited now can read of what was written before, by whether the room is encrypted. */
const READS_BEFORE = {
  encrypted: "They can read what is written after you invite them, and nothing from before.",
  open: "They can also read what was written before, unless the room hides it.",
};

function Invite({
  accountId,
  roomId,
  encrypted,
  onInvited,
}: RoomPeopleProps & { encrypted?: boolean; onInvited: (user: string) => void }) {
  const id = useId();
  const [address, setAddress] = useState("");
  const [inviting, setInviting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const user = address.trim();
  /** Set at once, where the state is a render late: a second press in the same tick does nothing. */
  const acting = useRef(false);

  const invite = async () => {
    if (user === "" || acting.current) return;
    acting.current = true;
    setInviting(true);
    setError(null);
    try {
      await roomInvite(accountId, roomId, user);
      setAddress("");
      onInvited(user);
    } catch (raw) {
      logCode("roomPeople.invite")(raw);
      setError(roomActRefusal(raw, chatInviteFailed(user)));
    } finally {
      acting.current = false;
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
          aria-describedby={
            [encrypted !== undefined && `${id}-before`, error !== null && `${id}-error`]
              .filter(Boolean)
              .join(" ") || undefined
          }
          onChange={(event) => {
            setAddress(event.target.value);
            setError(null);
          }}
        />
        <Button type="submit" variant="outline" disabled={user === ""} aria-disabled={inviting}>
          {inviting ? "Inviting…" : "Invite"}
        </Button>
      </div>
      {encrypted !== undefined && (
        <p id={`${id}-before`} className="text-muted-foreground text-xs">
          {encrypted ? READS_BEFORE.encrypted : READS_BEFORE.open}
        </p>
      )}
      {error !== null && (
        <p id={`${id}-error`} role="alert" className="break-words text-destructive text-xs">
          {error}
        </p>
      )}
    </form>
  );
}
