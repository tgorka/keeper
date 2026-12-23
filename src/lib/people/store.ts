/**
 * What the People place shows now (D-53): the people of each drive, the drive and the person chosen,
 * and what is known of that person: their note's path, rooms, sessions and conversations. A mirror of
 * what the graph, the messenger and the companion answered, never a source.
 *
 * Each part is read on its own and says on its own why it could not be: what was not read is never
 * "none". Nothing here is asked unless a caller asks: the place does, while a person can see it.
 */
import { createStore } from "zustand/vanilla";
import { coreClient, isCoreError } from "@/lib/core";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { peopleRooms } from "@/lib/ipc/messenger/people";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore, lookAtCompanion } from "@/lib/stores/companion";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { HandleRooms, Person, SessionLinks } from "./contract";
import { type DriveAt, drivesHere, logCode, pathOf, peopleUnread, readPeople } from "./people";
import { sessionsOf } from "./sessions";

/** The most handles of one note that are read: a note may hold any number. */
export const HANDLES_MOST = 20;
/** The most rows of a companion's shelf that are looked through, a page at a time. */
const PAGE = 200;
const PAGES_MOST = 5;

/** The people of one drive; `failed` why they could not be read (again). */
export interface DrivePeople extends DriveAt {
  people: readonly Person[];
  /** It has more than are listed. */
  more: boolean;
  failed: string | null;
}

/** An answer: neither until it came, `failed` the sentence that says why there is none. */
export interface Asked<T> {
  value: T | null;
  failed: string | null;
}

export interface Conversations {
  rows: readonly ThreadRowVm[];
  /** The shelves hold more than was looked through. */
  more: boolean;
}

/** What is known of the person chosen. */
export interface About {
  /** Their note's path in the drive; `null` until it is known, and when no listing has it. */
  path: string | null;
  /** Their handles, in the note's order, and the rooms each leads to. */
  rooms: Asked<readonly HandleRooms[]>;
  sessions: Asked<readonly SessionLinks[]>;
  /** `null` while the companion is off: then none is asked for, and none is spoken of. */
  conversations: Asked<Conversations> | null;
}

export interface PeopleState {
  /** The drive whose people are listed; `null` until one is chosen. */
  domain: string | null;
  chosen: Person | null;
  /** What the list is narrowed by. */
  name: string;
  /** The drives of this device; `null` until they were read once. */
  drives: readonly DrivePeople[] | null;
  /** Why the drives themselves could not be read; `null` when they were, or this device has none. */
  failed: string | null;
  about: About;
}

const NOT_YET = { value: null, failed: null } as const;
export const NOTHING_KNOWN: About = {
  path: null,
  rooms: NOT_YET,
  sessions: NOT_YET,
  conversations: null,
};

export const peopleStore = createStore<PeopleState>()(() => ({
  domain: null,
  chosen: null,
  name: "",
  drives: null,
  failed: null,
  about: NOTHING_KNOWN,
}));

/** A person is their note: the same one again, though its name or its handles changed. */
export const isSame = (a: Person | null, b: Person | null): boolean =>
  a?.domain === b?.domain && a?.node === b?.node;

/** Show the people of another drive. */
export function chooseDrive(domain: string): void {
  peopleStore.setState({ domain, chosen: null });
}

/** Show one person, or the list again with `null`. */
export function choosePerson(chosen: Person | null): void {
  peopleStore.setState(chosen === null ? { chosen } : { chosen, domain: chosen.domain });
}

/** Narrow the list to those whose name holds `name`. */
export function narrowPeople(name: string): void {
  peopleStore.setState({ name });
}

// ── The people ───────────────────────────────────────────────────────────────────────────────

async function readDrive(at: DriveAt): Promise<DrivePeople> {
  try {
    return { ...at, ...(await readPeople(at)), failed: null };
  } catch (raw: unknown) {
    logCode("people.read")(raw);
    // Who was listed stays: that they are not there any more is not known.
    const had = peopleStore.getState().drives?.find(({ domain }) => domain === at.domain);
    const failed = peopleUnread(at.domain);
    return { ...at, people: had?.people ?? [], more: had?.more ?? false, failed };
  }
}

export const DRIVES_UNREAD = "The drives of this device could not be read.";

/** Whether this keeper has no drives to read at all, as on a phone: nothing failed then. */
const hasNone = (raw: unknown): boolean =>
  String((raw as { code?: unknown } | null)?.code).toLowerCase() === "unsupported";

let looking: Promise<void> | null = null;
let again = false;

async function look(): Promise<void> {
  let drives: DrivePeople[];
  try {
    drives = await Promise.all((await drivesHere()).map(readDrive));
  } catch (raw: unknown) {
    logCode("people.drives")(raw);
    const { drives: had } = peopleStore.getState();
    const unread = (at: DrivePeople) => ({ ...at, failed: peopleUnread(at.domain) });
    const failed = hasNone(raw) ? null : DRIVES_UNREAD;
    peopleStore.setState({ drives: had?.map(unread) ?? null, failed });
    return;
  }
  const { chosen } = peopleStore.getState();
  const at = drives.find(({ domain }) => domain === chosen?.domain);
  const now = at?.people.find((one) => isSame(one, chosen)) ?? null;
  // One that is not among the first of a longer list may well be a person still.
  const gone = chosen !== null && now === null && at?.failed === null && !at.more;
  const same = JSON.stringify(now) === JSON.stringify(chosen);
  peopleStore.setState({
    drives,
    failed: null,
    ...(gone || at === undefined ? { chosen: null } : now === null || same ? {} : { chosen: now }),
  });
}

/** Read the people of every drive. Asked while they are being read, they are read once more after. */
export function lookForPeople(): Promise<void> {
  if (looking !== null) {
    again = true;
    return looking;
  }
  looking = (async () => {
    do {
      again = false;
      await look();
    } while (again);
  })().finally(() => {
    looking = null;
  });
  return looking;
}

// ── One person ───────────────────────────────────────────────────────────────────────────────

export const ROOMS_UNREAD = "Their rooms could not be read.";
export const SESSIONS_UNREAD = "Their sessions could not be read.";
export const CONVERSATIONS_UNREAD = "Their conversations could not be read.";
/** They are found through the sessions, so without those nothing is known of them. */
export const CONVERSATIONS_UNKNOWN = "They are found through the sessions, which were not read.";

async function roomsOf(person: Person): Promise<Asked<readonly HandleRooms[]>> {
  try {
    return { value: await peopleRooms(person.handles.slice(0, HANDLES_MOST)), failed: null };
  } catch (raw: unknown) {
    logCode("people.rooms")(raw);
    return { value: null, failed: ROOMS_UNREAD };
  }
}

async function linksOf(person: Person): Promise<Asked<readonly SessionLinks[]>> {
  try {
    const sessions = await sessionsOf(person);
    // Whoever answers: a person's sessions are of the drive of their note alone.
    return { value: sessions.filter(({ domain }) => domain === person.domain), failed: null };
  } catch (raw: unknown) {
    logCode("people.sessions")(raw);
    // The answer's own `Error` is a sentence to show; any other failure is not.
    return { value: null, failed: raw instanceof Error ? raw.message : SESSIONS_UNREAD };
  }
}

/**
 * Whether a reading that is under way is still wanted. It is asked before every question a reading
 * goes on with: once the person chose another, left the place or switched the companion off, nothing
 * more is asked on behalf of the one before.
 */
type Wanted = () => boolean;

/** Whether a person can see the place now. */
let seen = false;
let turn = 0;
let roomsTurn = 0;

/** Say whether a person can see the place: what is still being read is given up when they cannot. */
export function showPeople(shown: boolean): void {
  if (seen && !shown) {
    turn += 1;
    roomsTurn += 1;
  }
  seen = shown;
}

/** The companion's conversations of `projects`, the newest first, over what is not archived. */
async function conversationsOf(
  projects: ReadonlySet<string>,
  wanted: Wanted,
): Promise<Conversations | null> {
  const rows = new Map<string, ThreadRowVm>();
  let more = false;
  if (projects.size === 0) return { rows: [], more };
  for (const shelf of ["active", "settled"] satisfies Shelf[]) {
    let cursor: string | null = null;
    let pages = 0;
    do {
      if (!wanted() || companionStore.getState().on !== true) return null;
      const page: { rows: ThreadRowVm[]; nextCursor: string | null } = await coreClient().call(
        "companion.threads",
        cursor === null ? { shelf, limit: PAGE } : { shelf, limit: PAGE, cursor },
      );
      for (const row of page.rows) if (projects.has(row.project.key)) rows.set(row.id, row);
      cursor = page.nextCursor;
      pages += 1;
    } while (cursor !== null && pages < PAGES_MOST);
    more ||= cursor !== null;
  }
  return { rows: [...rows.values()].sort((a, b) => b.updatedAtMs - a.updatedAtMs), more };
}

/** `null` where none is spoken of: the companion is off, or nobody wants to know any more. */
async function talksOf(
  sessions: Asked<readonly SessionLinks[]>,
  wanted: Wanted,
): Promise<About["conversations"]> {
  if (sessions.value === null) return { value: null, failed: CONVERSATIONS_UNKNOWN };
  const projects = new Set(sessions.value.flatMap((session) => session.projects));
  try {
    const value = await conversationsOf(projects, wanted);
    return value === null ? null : { value, failed: null };
  } catch (raw: unknown) {
    // Switched off meanwhile: there is nothing to say of it.
    if (isCoreError(raw) && raw.reason === "off") return null;
    logCode("people.conversations")(raw);
    // The companion's own sentence says what is the matter with it.
    const failed = isCoreError(raw) ? syncErrorMessage(raw, CONVERSATIONS_UNREAD) : null;
    return { value: null, failed: failed ?? CONVERSATIONS_UNREAD };
  }
}

/**
 * Read what is known of `person`, each part shown as it comes. Another person's answers are dropped;
 * the same one's stand until newer ones come, so nothing flickers while it is read again. `rooms` is
 * whether to look for their rooms too: a drive that changed moves nobody into one.
 */
export async function readAbout(person: Person, rooms = true): Promise<void> {
  if (!seen || !isSame(peopleStore.getState().chosen, person)) return;
  turn += 1;
  if (rooms) roomsTurn += 1;
  await Promise.all([rooms ? readRooms(person, roomsTurn) : null, readRest(person, turn)]);
}

async function readRooms(person: Person, mine: number): Promise<void> {
  const rooms = await roomsOf(person);
  if (mine !== roomsTurn) return;
  peopleStore.setState(({ about }) => ({ about: { ...about, rooms } }));
}

async function readRest(person: Person, mine: number): Promise<void> {
  const wanted = () => mine === turn;
  const say = (part: Partial<About>) => {
    if (wanted()) peopleStore.setState(({ about }) => ({ about: { ...about, ...part } }));
  };
  const path = pathOf(person, wanted).then(
    (found) => say({ path: found }),
    // The note's own row stands without it.
    logCode("people.path"),
  );
  const rest = (async () => {
    const sessions = await linksOf(person);
    say({ sessions });
    // Whether the companion is on is read once, where this window does not know it yet.
    if (wanted() && companionStore.getState().on === null) await lookAtCompanion();
    if (companionStore.getState().on !== true) {
      say({ conversations: null });
      return;
    }
    if (peopleStore.getState().about.conversations === null) say({ conversations: NOT_YET });
    say({ conversations: await talksOf(sessions, wanted) });
  })();
  await Promise.all([path, rest]);
}

// What is known is of one person: whoever chooses another, nothing of the last one stays. New
// handles lead elsewhere than the old ones did.
peopleStore.subscribe((now, before) => {
  if (now.chosen === before.chosen) return;
  // What was being read was of the one before, or of what their note said then.
  turn += 1;
  roomsTurn += 1;
  if (now.about === NOTHING_KNOWN) return;
  if (!isSame(now.chosen, before.chosen)) peopleStore.setState({ about: NOTHING_KNOWN });
  else if (now.chosen?.handles.join("\n") !== before.chosen?.handles.join("\n")) {
    peopleStore.setState({ about: { ...now.about, rooms: NOT_YET } });
  }
});

// Of an account that signed out nothing stays: not a room of its in what was read, nor in an answer
// that was asked for while it was here. The others' rooms stand until they are read again.
accountsStore.subscribe(({ accounts }, before) => {
  const gone = before.accounts.filter(
    ({ accountId }) => !accounts.some((one) => one.accountId === accountId),
  );
  if (gone.length === 0) return;
  roomsTurn += 1;
  const { about } = peopleStore.getState();
  if (about.rooms.value === null) return;
  const stays = ({ accountId }: { accountId: string }) =>
    !gone.some((one) => one.accountId === accountId);
  const value = about.rooms.value.map((read) => ({ ...read, rooms: read.rooms.filter(stays) }));
  peopleStore.setState({ about: { ...about, rooms: { ...about.rooms, value } } });
});

/** Test-only: as a window that has read nothing. */
export function resetPeopleForTest(): void {
  showPeople(false);
  turn += 1;
  roomsTurn += 1;
  again = false;
  looking = null;
  peopleStore.setState(peopleStore.getInitialState(), true);
}
