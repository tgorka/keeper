/**
 * The messenger beside the companion without keeper's core (D-52): what `bun run dev`'s mock shell
 * answers to its commands and operations, one file a story, so no two stories edit the same one. Each
 * file answers as Rust does now: a part that is not built says so in Rust's own sentence.
 */
import { draftOperations } from "./drafts";
import { peopleHandlers } from "./people";
import { roomHandlers } from "./rooms";
import { sessionLinkHandlers } from "./session-links";
import type { Handlers } from "./shape";
import { threadHandlers } from "./threads";
import { windowHandlers } from "./window";

/** The messenger's native commands, `rooms_at` apart: it reads the mock inbox. */
export const messengerHandlers: Handlers = {
  ...windowHandlers,
  ...threadHandlers,
  ...roomHandlers,
  ...peopleHandlers,
  ...sessionLinkHandlers,
};

/** A `messages.*` operation, as `core_call` asks it; `undefined` for one there is none of. */
export function messagesCall(operation: string, input: unknown): Promise<unknown> | undefined {
  return draftOperations[operation]?.(input);
}
