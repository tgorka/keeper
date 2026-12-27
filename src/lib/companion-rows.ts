/**
 * What a list of conversations is made of, wherever keeper draws one: the Companion place on the map and
 * the agents' sidebar beside the companion's own client. The order is the companion's; nothing here
 * decides one.
 */
import { formatRoomTimestamp } from "@/lib/format-time";
import type { LinkedMachineVm } from "@/lib/ipc/gen/LinkedMachineVm";
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { ThreadProjectVm } from "@/lib/ipc/gen/ThreadProjectVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { plain } from "@/lib/people/people";
import { organizeConversation } from "@/lib/stores/companion";

export const titleOf = ({ title }: ThreadRowVm) => title.trim() || "Untitled conversation";
export const projectTitleOf = ({ title, folder }: ThreadProjectVm) =>
  title.trim() || folder || "Untitled project";

export interface ProjectBucket {
  project: ThreadProjectVm;
  rows: ThreadRowVm[];
}

/** Group rows by project key, placing pinned projects first while keeping shelf order. */
export function groupByProject(threads: readonly ThreadRowVm[]): ProjectBucket[] {
  const byKey = new Map<string, ProjectBucket>();
  for (const row of threads) {
    const bucket = byKey.get(row.project.key);
    if (bucket !== undefined) bucket.rows.push(row);
    else byKey.set(row.project.key, { project: row.project, rows: [row] });
  }
  const buckets = [...byKey.values()];
  return buckets.sort(
    (a, b) => (a.project.pinnedAtMs !== null ? 0 : 1) - (b.project.pinnedAtMs !== null ? 0 : 1),
  );
}

export type ProjectChunk =
  | { kind: "group"; group: NonNullable<ThreadRowVm["group"]>; rows: ThreadRowVm[] }
  | { kind: "row"; row: ThreadRowVm };

/** Gather a project's threads by T3's group at each group's highest-priority member. */
export function groupByT3Group(rows: readonly ThreadRowVm[]): ProjectChunk[] {
  const chunks: ProjectChunk[] = [];
  const byId = new Map<string, Extract<ProjectChunk, { kind: "group" }>>();
  for (const row of rows) {
    if (row.group === null) {
      chunks.push({ kind: "row", row });
      continue;
    }
    const existing = byId.get(row.group.id);
    if (existing !== undefined) {
      existing.rows.push(row);
    } else {
      const chunk: Extract<ProjectChunk, { kind: "group" }> = {
        kind: "group",
        group: row.group,
        rows: [row],
      };
      byId.set(row.group.id, chunk);
      chunks.push(chunk);
    }
  }
  return chunks;
}

/** What a conversation does, in words: colour never says it alone. */
export function says(row: ThreadRowVm, nowMs: number): string | null {
  switch (row.state) {
    case "needs_you":
      return row.needs === "approval"
        ? "Needs your approval"
        : row.needs === "question"
          ? "Asks you a question"
          : "Needs you";
    case "working":
      return row.subagents === 0
        ? "Working"
        : `Working with ${row.subagents} ${row.subagents === 1 ? "helper" : "helpers"}`;
    case "snoozed":
      return row.snoozedUntilMs === null
        ? "Snoozed"
        : `Snoozed until ${formatRoomTimestamp(row.snoozedUntilMs, nowMs)}`;
    case "failed":
      return row.error === null ? "Failed" : `Failed: ${row.error}`;
    default:
      return null;
  }
}

/** What the companion calls the machine of a row; `null` for this device. */
export const machineOf = ({ machine }: Pick<ThreadRowVm, "machine">): string | null =>
  machine.here ? null : plain(machine.label.trim()) || "Another machine";

/** From when a row is, where its machine does not answer for it. */
export const asOf = ({ machine }: Pick<ThreadRowVm, "machine">, nowMs: number): string | null =>
  machine.oldMs === null ? null : `as of ${formatRoomTimestamp(machine.oldMs, nowMs)}`;

/** What is the matter with a machine's rows, and from when they are; `null` while all is well. */
export function machineSays(machine: LinkedMachineVm, nowMs: number): string | null {
  const { sentence, heardAtMs, complete, label } = machine;
  if (sentence === null) {
    return complete ? null : `There are more conversations on ${plain(label)} than are shown.`;
  }
  const from =
    heardAtMs === null
      ? "keeper has no list of it yet."
      : `Its list is from ${formatRoomTimestamp(heardAtMs, nowMs)}.`;
  return `${plain(sentence)} ${from}`;
}

/** That other machines are left out, and what to do about it; `null` while none is. */
export const othersSay = ({ others }: Pick<ThreadsPageVm, "others">): string | null => {
  if (others.sentence === null) return null;
  return others.access === "on"
    ? others.sentence
    : `${others.sentence} You can show them in Settings › Companion.`;
};

/** How long what was done with a conversation is said, with a way back. */
export const UNDO_MS = 8_000;

/** What an act that takes a conversation off its shelf did, in a word. */
export const DID: Partial<Record<OrganizeChange, string>> = {
  settle: "Settled",
  archive: "Archived",
};

/** Put `row` back as it was before `change`: settling takes a pin and a snooze away too. */
export async function takeBack(row: ThreadRowVm, change: OrganizeChange): Promise<string | null> {
  const back = change === "archive" ? "unarchive" : row.pinned ? "pin" : "unsettle";
  const until = change === "archive" ? null : row.snoozedUntilMs;
  let refused = await organizeConversation(row, back);
  if (refused === null && until !== null && until > Date.now()) {
    refused = await organizeConversation(row, "snooze", until);
  }
  return refused;
}
