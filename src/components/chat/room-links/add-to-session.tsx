/** Adding the open room to an active session (D-52): the person picks which; nothing is suggested. */
import { Plus } from "lucide-react";
import { useCallback, useRef, useState } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { logCode } from "@/lib/people/people";
import { readersStore } from "@/lib/people/readers";
import {
  activeSessions,
  linkToSession,
  NOT_WANTED,
  type RoomSession,
  type SessionChoice,
  sessionAt,
  unreadSentence,
} from "@/lib/people/sessions";
import { useSessionsRead } from "@/lib/people/use-sessions";

const NOT_ADDED = "keeper could not add the room to this session.";

async function add(choice: SessionChoice, roomId: string): Promise<string | null> {
  try {
    const session = await sessionAt(choice);
    return typeof session === "string" ? session : await linkToSession(session, "rooms", roomId);
  } catch (raw: unknown) {
    logCode("roomLinks.add")(raw);
    return NOT_ADDED;
  }
}

export function AddToSession({
  roomId,
  sessions,
}: {
  roomId: string;
  /** Those that list the room already. */
  sessions: readonly RoomSession[];
}) {
  const [open, setOpen] = useState(false);
  // The question about who reads the drive takes the focus, and gives it back here.
  const change = (next: boolean) => {
    if (next || readersStore.getState().question === null) setOpen(next);
  };
  return (
    <Popover open={open} onOpenChange={change}>
      <PopoverTrigger asChild>
        <Button type="button" variant="ghost" size="xs" className="text-muted-foreground">
          <Plus aria-hidden="true" />
          Add to a session
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-80 gap-0 p-0" aria-label="Add to a session">
        <Choices roomId={roomId} sessions={sessions} onDone={() => setOpen(false)} />
      </PopoverContent>
    </Popover>
  );
}

function Choices({
  roomId,
  sessions,
  onDone,
}: {
  roomId: string;
  sessions: readonly RoomSession[];
  onDone(): void;
}) {
  const read = useCallback(() => activeSessions(), []);
  const { found, failed } = useSessionsRead(read);
  const [adding, setAdding] = useState(false);
  // A second click comes before the list is drawn as busy.
  const busy = useRef(false);

  const pick = async (choice: SessionChoice) => {
    if (busy.current) return;
    busy.current = true;
    setAdding(true);
    try {
      const refusal = await add(choice, roomId);
      if (refusal === null) onDone();
      // The person may have closed this meanwhile, or gone to another room: they hear of it there.
      else if (refusal !== NOT_WANTED) toast.error(refusal);
    } finally {
      busy.current = false;
      setAdding(false);
    }
  };
  const listed = ({ domain, drive, name }: SessionChoice) =>
    sessions.some(
      (one) => one.active && one.domain === domain && one.drive === drive && one.folder === name,
    );
  const choices = found?.choices ?? [];
  const unread = failed ? "keeper could not read the sessions now." : null;
  const note = unread ?? (found?.unread.length ? unreadSentence(found.unread) : null);

  return (
    <Command>
      <CommandInput placeholder="Find an active session" />
      <CommandList aria-busy={adding || undefined}>
        <CommandEmpty>
          {found === null && !failed ? "Reading the sessions." : "No active session."}
        </CommandEmpty>
        {[...new Set(choices.map(({ domain }) => domain))].map((domain) => (
          <CommandGroup key={domain} heading={domain}>
            {choices
              .filter((choice) => choice.domain === domain)
              .map((choice) => (
                <CommandItem
                  key={`${choice.drive}/${choice.path}`}
                  value={`${choice.domain}/${choice.drive}/${choice.path}`}
                  disabled={adding || listed(choice)}
                  data-checked={listed(choice) || undefined}
                  onSelect={() => void pick(choice)}
                >
                  <span className="min-w-0 truncate" title={choice.path}>
                    {choice.name}
                  </span>
                  {listed(choice) && <span className="sr-only">, lists this room already</span>}
                </CommandItem>
              ))}
          </CommandGroup>
        ))}
      </CommandList>
      {note !== null && <p className="p-2 text-muted-foreground text-xs">{note}</p>}
    </Command>
  );
}
