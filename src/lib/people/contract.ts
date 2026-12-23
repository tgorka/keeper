/**
 * What the people of the drives, their rooms and their sessions are to each other (D-52): the types
 * the People place, the Companion place and an open room share. Types only.
 */
import type { HandleRoomsVm } from "@/lib/ipc/gen/HandleRoomsVm";

/** One room, on the account of the person's that is in it. */
export interface RoomRef {
  accountId: string;
  roomId: string;
}

/**
 * A person: a note of `type: person` in one drive. The same person's notes in two drives are two
 * people, and are never merged.
 */
export interface Person {
  /** The drive the note is in. */
  domain: string;
  /** The note's node in that drive's graph. */
  node: string;
  /** The note's title: what a note says, which may be wrong. Show the address beside it. */
  name: string;
  /** `handles` as the note writes them; Rust reads them (`peopleRooms`). */
  handles: readonly string[];
}

/** A session whose README lists rooms or people. */
export interface SessionLinks {
  /** The drive the session is in: its people are of this drive alone. */
  domain: string;
  /** Its README's node in that drive's graph. */
  node: string;
  title: string;
  /** Whether it stands among the active sessions, not the archived ones. */
  active: boolean;
  /** Matrix URIs of rooms, as written: `matrix:roomid/abc:example.org`. */
  rooms: readonly string[];
  /** Paths of people's notes from the drive's root, as written. */
  people: readonly string[];
  /**
   * The companion's projects it is of, as `t3_projects` writes them: `<environment>/<project>`. A
   * conversation is one of the session's when its `project.key` is among them
   * (`ThreadProjectVm.key`), never by its `project.id`: another environment may have that id too.
   */
  projects: readonly string[];
}

/** One handle of a person's note, what it is, and the rooms it leads to. */
export type HandleRooms = HandleRoomsVm;
