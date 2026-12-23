/**
 * The sessions that list the open room (D-52), under the room's head, each leading to its stone on
 * the map. In keeper's main window the person also adds the room to a session here and takes it out;
 * the messages window writes to no drive. With no drive that keeps sessions there is nothing here.
 */
import { X } from "lucide-react";
import { useCallback, useRef, useState } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import { sayFailure } from "@/lib/failure";
import { journeyOpenWindow } from "@/lib/ipc/client";
import { viewLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { logCode } from "@/lib/people/people";
import {
  inMainWindow,
  type RoomSession,
  sessionsAreKept,
  sessionsOfRoom,
  takeOut,
  unreadSentence,
} from "@/lib/people/sessions";
import { useSessionsRead } from "@/lib/people/use-sessions";
import { AddToSession } from "./add-to-session";

export interface RoomLinksProps {
  accountId: string;
  roomId: string;
}

/** How many sessions stand in the row before the rest is asked for. */
const FIRST = 3;
const NOT_READ = "keeper could not read which sessions list this room.";
const NOT_OPENED = "keeper could not show this session on the map.";

export function RoomLinks({ accountId, roomId }: RoomLinksProps) {
  // Another room starts from nothing: what was read of the last one is not said of it.
  return <SessionsOfRoom key={JSON.stringify([accountId, roomId])} roomId={roomId} />;
}

function SessionsOfRoom({ roomId }: Pick<RoomLinksProps, "roomId">) {
  const [main] = useState(inMainWindow);
  const read = useCallback(async () => {
    const kept = main ? sessionsAreKept() : Promise.resolve(false);
    const mayAdd = kept.catch((raw: unknown) => {
      logCode("roomLinks.kept")(raw);
      return false;
    });
    return { ...(await sessionsOfRoom(roomId)), mayAdd: await mayAdd };
  }, [main, roomId]);
  const { found, failed } = useSessionsRead(read);
  const [whole, setWhole] = useState(false);

  const sessions = found?.sessions ?? [];
  const unread = found?.unread ?? [];
  const quiet = failed ? NOT_READ : unread.length > 0 ? unreadSentence(unread) : null;
  if (sessions.length === 0 && quiet === null && !found?.mayAdd) return null;

  const more = whole ? 0 : Math.max(0, sessions.length - FIRST);
  return (
    <section
      aria-label="Sessions of this room"
      className="flex max-h-24 shrink-0 flex-wrap items-center gap-1 overflow-y-auto border-border border-b px-3 py-1 text-muted-foreground text-xs"
    >
      {sessions.length > 0 && (
        <span className="mr-1">{sessions.length === 1 ? "Session" : "Sessions"}</span>
      )}
      <ul className="contents">
        {sessions.slice(0, sessions.length - more).map((session) => (
          <SessionChip key={session.stone} session={session} main={main} />
        ))}
      </ul>
      {more > 0 && (
        <Button type="button" variant="ghost" size="xs" onClick={() => setWhole(true)}>
          {more} more
        </Button>
      )}
      {found?.mayAdd && <AddToSession roomId={roomId} sessions={sessions} />}
      {quiet !== null && <span>{quiet}</span>}
    </section>
  );
}

function SessionChip({ session, main }: { session: RoomSession; main: boolean }) {
  const [leaving, setLeaving] = useState(false);
  // A second click comes before the button is drawn as disabled.
  const busy = useRef(false);
  const { title, folder, domain, active, stone, written } = session;
  const open = () => {
    const link = viewLink("journey", stone);
    if (main) void openKeeperLink(link).then((opened) => opened || toast(NOT_OPENED));
    else journeyOpenWindow(link, title, "river").catch(sayFailure("roomLinks.open", NOT_OPENED));
  };
  const leave = async () => {
    if (busy.current) return;
    busy.current = true;
    setLeaving(true);
    try {
      // A README may write one room in two ways: it is taken out whole.
      for (const address of written) {
        const refusal = await takeOut(session, "rooms", address, true);
        if (refusal !== null) {
          // Wherever the person is by now, they hear of it.
          toast.error(refusal);
          break;
        }
      }
    } finally {
      busy.current = false;
      setLeaving(false);
    }
  };
  return (
    <li className="inline-flex min-w-0 max-w-full items-center rounded-sm border border-border">
      <button
        type="button"
        onClick={open}
        // A title says what its README says: the folder beside it is the session's own name.
        title={`${title} — ${domain}, ${folder}`}
        className="flex min-w-0 items-center gap-1 rounded-sm px-1.5 py-0.5 outline-none hover:bg-secondary focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span className="max-w-56 truncate text-foreground">{title}</span>
        <span className="shrink-0">
          {domain}
          {!active && ", archived"}
        </span>
      </button>
      {main && (
        <IconHint label="Take the room out of this session">
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            disabled={leaving}
            aria-label={`Take the room out of ${title}`}
            onClick={() => void leave()}
          >
            <X aria-hidden="true" />
          </Button>
        </IconHint>
      )}
    </li>
  );
}
