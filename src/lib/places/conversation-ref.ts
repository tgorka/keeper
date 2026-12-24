/**
 * Identity of a saved T3 conversation on a graph node (story 2.6, CV/AD-2, CV/AD-5, C2-REQ-17).
 *
 * The link rests solely on the three frontmatter fields the history writer notes in every kept
 * file (`t3_environment`, `t3_project`, `t3_thread`), read from `okf:extra`. A title, tag, or
 * `type: Chat Log` alone never links a node to a conversation.
 */
import type { GraphViewNodeOutput } from "@/lib/core/gen/operations";
import type { ThreadProjectVm } from "@/lib/ipc/gen/ThreadProjectVm";

export interface SavedConversationRef {
  environmentId: string;
  projectId: string;
  threadId: string;
  part: number | null;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const nonEmptyText = (value: unknown): string | null => {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
};

const partNumber = (value: unknown): number | null => {
  if (typeof value === "number" && Number.isInteger(value) && value >= 1) return value;
  if (typeof value === "string" && /^\d+$/.test(value.trim())) {
    const parsed = Number.parseInt(value.trim(), 10);
    return Number.isInteger(parsed) && parsed >= 1 ? parsed : null;
  }
  return null;
};

/** Extract `(t3_environment, t3_project, t3_thread)` from an `okf:extra` object; `null` if incomplete. */
export function conversationRefFromExtra(extra: unknown): SavedConversationRef | null {
  if (!isRecord(extra)) return null;
  const environmentId = nonEmptyText(extra.t3_environment);
  const projectId = nonEmptyText(extra.t3_project);
  const threadId = nonEmptyText(extra.t3_thread);
  if (environmentId === null || projectId === null || threadId === null) return null;
  return {
    environmentId,
    projectId,
    threadId,
    part: partNumber(extra.part),
  };
}

/** Extract the saved conversation reference from a `graph.view_node` answer, or `null`. */
export function conversationRefOf(
  view: Pick<GraphViewNodeOutput, "properties"> | null | undefined,
): SavedConversationRef | null {
  if (view == null) return null;
  const extra = view.properties.find((prop) => prop.key === "okf:extra")?.value;
  return conversationRefFromExtra(extra);
}

/**
 * Extract the T3 environment id from a `ThreadProjectVm` (`key` is `<environment>/<project.id>`).
 * Handles project ids that themselves contain `/`.
 */
export function environmentOfProject(project: Pick<ThreadProjectVm, "id" | "key">): string | null {
  const suffix = `/${project.id}`;
  if (project.id !== "" && project.key.endsWith(suffix)) {
    const env = project.key.slice(0, -suffix.length).trim();
    return env === "" ? null : env;
  }
  const slash = project.key.indexOf("/");
  if (slash <= 0) return null;
  const env = project.key.slice(0, slash).trim();
  return env === "" ? null : env;
}

/** Whether `ref` belongs to another machine's T3 rather than this device's connected T3. */
export function isOtherMachineConversation(
  ref: Pick<SavedConversationRef, "environmentId">,
  localEnvironmentId: string | null,
): boolean {
  return localEnvironmentId !== null && ref.environmentId !== localEnvironmentId;
}

/** Plain description of which machine's T3 holds `ref`. */
export function conversationOriginNote(
  ref: Pick<SavedConversationRef, "environmentId">,
  localEnvironmentId: string | null,
): string {
  return isOtherMachineConversation(ref, localEnvironmentId)
    ? `From another machine’s T3 (${ref.environmentId})`
    : "Kept from T3 Code on this device";
}
