/**
 * A person's rooms in the browser rig (Companion E05 S6): invented people, and what each of their
 * handles leads to. The rig knows its own few handles; Rust reads the whole of each form.
 */
import type { HandleKindVm } from "@/lib/ipc/gen/HandleKindVm";
import type { HandleRoomsVm } from "@/lib/ipc/gen/HandleRoomsVm";
import type { HandleRoomVm } from "@/lib/ipc/gen/HandleRoomVm";
import type { Handlers } from "./shape";

const room = (roomId: string, name: string, parts: Partial<HandleRoomVm> = {}): HandleRoomVm => ({
  accountId: "acct-1",
  roomId,
  name,
  network: null,
  direct: false,
  ...parts,
});

const KNOWN: Record<string, readonly [HandleKindVm, string, readonly HandleRoomVm[]]> = {
  "matrix:u/ada:example.org": [
    "matrix",
    "@ada:example.org",
    [
      room("!ada:example.org", "Ada", { direct: true }),
      room("!harbor:example.org", "Harbor crew"),
      room("!winter:example.org", "Winter timetable"),
    ],
  ],
  "slack:T0HARBOR/U0ADA": [
    "slack",
    "slack:T0HARBOR/U0ADA",
    [room("!slack:example.org", "berths", { network: "Slack" })],
  ],
  "mailto:ada@example.org": ["mail", "ada@example.org", []],
  // Its first letter is of another alphabet: it is not Ada's address, and looks as if it were.
  "matrix:u/\u0430da:example.org": [
    "matrix",
    "@\u0430da:example.org",
    [room("!like:example.org", "Ada", { direct: true })],
  ],
  // A note about one person with the address of another: the address is what is shown.
  "matrix:u/bo:example.org": [
    "matrix",
    "@bo:example.org",
    [room("!bo:example.org", "Bo", { direct: true })],
  ],
};

/** How many rooms this device cannot tell of, by handle: not read, and only of a like name. */
const UNSURE: Record<string, readonly [number, number]> = {
  "matrix:u/\u0430da:example.org": [2, 1],
};

/** `people_rooms` for `handles`. */
export function peopleRoomsFake(handles: readonly string[]): HandleRoomsVm[] {
  return handles.map((handle) => {
    const [kind, address, rooms] = KNOWN[handle] ?? ["unknown", handle, []];
    const [unread, unproven] = UNSURE[handle] ?? [0, 0];
    return { handle, kind, address, rooms: [...rooms], unread, unproven };
  });
}

export const peopleHandlers: Handlers = {
  people_rooms: ({ handles }) => peopleRoomsFake(handles as string[]),
};
