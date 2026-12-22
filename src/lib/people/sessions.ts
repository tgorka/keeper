/**
 * The sessions that list a room or a person, and the person's act of adding one or taking it out
 * (D-52). The People place and an open room ask here; nothing else reads a session's lists.
 *
 * Not built yet: the session links' story (Companion E05 S7) builds it here.
 */
import type { SessionLinkKey } from "@/lib/ipc/gen/SessionLinkKey";
import type { Person, RoomRef, SessionLinks } from "./contract";

/** What a caller shows where the sessions would stand: never "none". */
export const SESSIONS_UNBUILT =
  "The sessions of rooms and people are not available in this version of keeper.";

/**
 * The sessions that list `of`, the newest active one first; a person's are of their note's drive
 * alone. Rejects with an `Error` whose message is the sentence to show when they could not be read.
 */
export async function sessionsOf(_of: Person | RoomRef): Promise<readonly SessionLinks[]> {
  throw new Error(SESSIONS_UNBUILT);
}

/**
 * Add `value` to the session's list `key`, or take it out: the person's own act, in keeper's main
 * window. Answers `null` when it is written, else the sentence that says why nothing was.
 */
export async function linkToSession(
  _session: SessionLinks,
  _key: SessionLinkKey,
  _value: string,
  _remove = false,
): Promise<string | null> {
  return SESSIONS_UNBUILT;
}
