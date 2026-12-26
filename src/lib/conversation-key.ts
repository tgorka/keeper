/**
 * Which conversation a row is of (AA/AD-11): the machine it is on and its id. Two machines may hold one
 * of the same id, so an id alone names none.
 */
import type { CompanionTarget } from "@/lib/ipc/companion-inside";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";

export type Conversation = Pick<ThreadRowVm, "id" | "machine">;

export const conversationKey = ({ id, machine }: Conversation): string =>
  `${machine.environmentId}/${id}`;

/** The conversation where it opens: another machine's is named with its machine. */
export const targetOf = ({ id, machine }: Conversation): CompanionTarget =>
  machine.here ? { threadId: id } : { threadId: id, environmentId: machine.environmentId };

/** Whether a row is the conversation that was named by id and environment; none named is this device's. */
export const isNamed = (
  { id, machine }: Conversation,
  { threadId, environmentId }: { threadId: string; environmentId: string | null },
): boolean =>
  id === threadId &&
  (environmentId === null ? machine.here : machine.environmentId === environmentId);

/** Whether the row says how things are now, and not how they were when its machine last answered. */
export const isFresh = ({ machine }: Conversation): boolean => machine.oldMs === null;
