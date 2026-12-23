/**
 * What the People place shows now (D-52): the people of each drive, the drive and the person chosen,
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
    peopleStore.setState({ drives: had?.map(unread) ?? null });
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

/** Whether the companion is on, read once where this window does not know it yet. */
async function companionOn(): Promise<boolean> {
  if (companionStore.getState().on === null) await lookAtCompanion();
  return companionStore.getState().on === true;
}

/** The companion's conversations of `projects`, the newest first, over what is not archived. */
async function conversationsOf(projects: ReadonlySet<string>): Promise<Conversations> {
  const rows = new Map<string, ThreadRowVm>();
  let more = false;
  if (projects.size === 0) return { rows: [], more };
  for (const shelf of ["active", "settled"] satisfies Shelf[]) {
    let cursor: string | null = null;
    let pages = 0;
    do {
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

async function talksOf(sessions: Asked<readonly SessionLinks[]>): Promise<About["conversations"]> {
  if (sessions.value === null) return { value: null, failed: CONVERSATIONS_UNKNOWN };
  const projects = new Set(sessions.value.flatMap((session) => session.projects));
  try {
    return { value: await conversationsOf(projects), failed: null };
  } catch (raw: unknown) {
    // Switched off meanwhile: there is nothing to say of it.
    if (isCoreError(raw) && raw.reason === "off") return null;
    logCode("people.conversations")(raw);
    // The companion's own sentence says what is the matter with it.
    const failed = isCoreError(raw) ? syncErrorMessage(raw, CONVERSATIONS_UNREAD) : null;
    return { value: null, failed: failed ?? CONVERSATIONS_UNREAD };
  }
}

let turn = 0;
let roomsTurn = 0;

/**
 * Read what is known of `person`, each part shown as it comes. Another person's answers are dropped;
 * the same one's stand until newer ones come, so nothing flickers while it is read again. `rooms` is
 * whether to look for their rooms too: a drive that changed moves nobody into one.
 */
export async function readAbout(person: Person, rooms = true): Promise<void> {
  turn += 1;
  if (rooms) roomsTurn += 1;
  await Promise.all([rooms ? readRooms(person, roomsTurn) : null, readRest(person, turn)]);
}

async function readRooms(person: Person, mine: number): Promise<void> {
  const rooms = await roomsOf(person);
  if (mine !== roomsTurn || !isSame(peopleStore.getState().chosen, person)) return;
  peopleStore.setState(({ about }) => ({ about: { ...about, rooms } }));
}

async function readRest(person: Person, mine: number): Promise<void> {
  const say = (part: Partial<About>) => {
    if (mine !== turn || !isSame(peopleStore.getState().chosen, person)) return;
    peopleStore.setState(({ about }) => ({ about: { ...about, ...part } }));
  };
  const path = pathOf(person).then(
    (found) => say({ path: found }),
    // The note's own row stands without it.
    logCode("people.path"),
  );
  const rest = (async () => {
    const sessions = await linksOf(person);
    say({ sessions });
    if (!(await companionOn())) {
      say({ conversations: null });
      return;
    }
    if (peopleStore.getState().about.conversations === null) say({ conversations: NOT_YET });
    say({ conversations: await talksOf(sessions) });
  })();
  await Promise.all([path, rest]);
}

// What is known is of one person: whoever chooses another, nothing of the last one stays. New
// handles lead elsewhere than the old ones did.
peopleStore.subscribe((now, before) => {
  if (now.chosen === before.chosen || now.about === NOTHING_KNOWN) return;
  if (!isSame(now.chosen, before.chosen)) peopleStore.setState({ about: NOTHING_KNOWN });
  else if (now.chosen?.handles.join("\n") !== before.chosen?.handles.join("\n")) {
    peopleStore.setState({ about: { ...now.about, rooms: NOT_YET } });
  }
});

/** Test-only: as a window that has read nothing. */
export function resetPeopleForTest(): void {
  turn += 1;
  roomsTurn += 1;
  again = false;
  looking = null;
  peopleStore.setState(peopleStore.getInitialState(), true);
}
