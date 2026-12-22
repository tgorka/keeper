/**
 * The people of a drive, read from the graph this device holds (D-52): each document of `type:
 * person`, with its `handles`.
 *
 * Not built yet: the people's story (Companion E05 S6) builds it here.
 */
import type { Person } from "./contract";

/** What a caller shows where the people would stand: never "none". */
export const PEOPLE_UNBUILT = "The people of a drive are not available in this version of keeper.";

/** The people of `domain`. Rejects with an `Error` whose message is the sentence to show. */
export async function peopleOf(_domain: string): Promise<readonly Person[]> {
  throw new Error(PEOPLE_UNBUILT);
}
