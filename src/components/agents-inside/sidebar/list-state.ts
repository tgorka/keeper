/**
 * What the agents' sidebar shows of the conversations, over plain values, and where the person left it:
 * the open list, the search, what is folded and how far it is scrolled come back with it (design.md,
 * state 2), for as long as this window lives.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import {
  groupByProject,
  groupByT3Group,
  machineOf,
  type ProjectBucket,
  projectTitleOf,
  titleOf,
} from "@/lib/companion-rows";
import { type Conversation, conversationKey, isFresh } from "@/lib/conversation-key";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadState } from "@/lib/ipc/gen/ThreadState";
import { plain } from "@/lib/people/people";

/** A list or a conversation's details in the tree's place. */
export type Panel =
  | {
      kind:
        | "needs"
        | "working"
        | "machines"
        | "workflows"
        | "saved"
        | "settled"
        | "archived"
        | "filter";
    }
  /** `row` as it was when it was opened: it may stand far down a shelf that is not read so far. */
  | { kind: "thread"; row: ThreadRowVm };

export interface ListState {
  /** What was opened over the tree, the last one shown. */
  stack: readonly Panel[];
  query: string;
  states: readonly ThreadState[];
  tags: readonly string[];
  /** By project or group: whether it is open. One the person never met is in none. */
  open: Readonly<Record<string, boolean>>;
  /** The row the arrow keys stand on. */
  cursor: string | null;
  /** How many of an opened shelf the person asked for. */
  wanted: number;
}

const START: ListState = {
  stack: [],
  query: "",
  states: [],
  tags: [],
  open: {},
  cursor: null,
  wanted: 100,
};

/** Live sidebar scroll offset kept outside Zustand state so scrolling never wakes store subscribers. */
let sidebarScroll = 0;
export const readSidebarScroll = (): number => sidebarScroll;
export const writeSidebarScroll = (top: number): void => {
  sidebarScroll = top;
};

export const listStore = createStore<ListState>()(() => START);
export const useList = <T>(select: (state: ListState) => T): T => useStore(listStore, select);
export const resetListForTest = (): void => {
  sidebarScroll = 0;
  listStore.setState(START, true);
};

export const openPanel = (panel: Panel): void => {
  sidebarScroll = 0;
  listStore.setState(({ stack }) => ({ stack: [...stack, panel] }));
};
/** One list instead of whatever stood there. */
export const showList = (panel: Panel): void => {
  sidebarScroll = 0;
  listStore.setState({ stack: [panel] });
};
export const setSearchQuery = (query: string): void => {
  sidebarScroll = 0;
  listStore.setState({ query, stack: [] });
};
export const closePanel = (): void =>
  listStore.setState(({ stack }) => ({ stack: stack.slice(0, -1) }));
export const clearSearch = (): void => listStore.setState({ query: "", states: [], tags: [] });
export const setOpen = (id: string, open: boolean): void =>
  listStore.setState((state) => ({ open: { ...state.open, [id]: open } }));

const toggled = <T>(list: readonly T[], one: T): T[] =>
  list.includes(one) ? list.filter((other) => other !== one) : [...list, one];
export const toggleState = (one: ThreadState): void =>
  listStore.setState(({ states }) => ({ states: toggled(states, one) }));
export const toggleTag = (one: string): void =>
  listStore.setState(({ tags }) => ({ tags: toggled(tags, one) }));

/** What the companion wrote, for a person to read: a sign that hides or turns letters is seen. */
export const threadTitle = (row: ThreadRowVm): string => plain(titleOf(row));
export const projectTitle = (project: ThreadRowVm["project"]): string =>
  plain(projectTitleOf(project));

/** What is so now, before what was so when a machine that does not answer last did. */
const freshFirst = (rows: ThreadRowVm[]): ThreadRowVm[] => [
  ...rows.filter(isFresh),
  ...rows.filter((row) => !isFresh(row)),
];

/** What waits longest for an answer stands where the companion put it, requests to approve first. */
export function needingRows(rows: readonly ThreadRowVm[]): ThreadRowVm[] {
  const needs = rows.filter((row) => row.state === "needs_you");
  const approvals = needs.filter((row) => row.needs === "approval");
  return freshFirst([...approvals, ...needs.filter((row) => row.needs !== "approval")]);
}

export const workingRows = (rows: readonly ThreadRowVm[]): ThreadRowVm[] =>
  freshFirst(rows.filter((row) => row.state === "working"));

/** How many of `rows` are so now, and how many are from an older list: these are never counted as live. */
export function counted(rows: readonly ThreadRowVm[]): { now: number; older: number } {
  const now = rows.filter(isFresh).length;
  return { now, older: rows.length - now };
}

/** Each conversation once: a page read twice may bring one again. */
export function once(...lists: (readonly ThreadRowVm[])[]): ThreadRowVm[] {
  const met = new Map<string, ThreadRowVm>();
  for (const row of lists.flat()) {
    const key = conversationKey(row);
    if (!met.has(key)) met.set(key, row);
  }
  return [...met.values()];
}

const DIACRITICS = /\p{M}/gu;
/** `ł` has no parts to take apart. */
const folded = (text: string): string =>
  text.normalize("NFD").replace(DIACRITICS, "").toLowerCase().replace(/ł/g, "l");

/** The conversations every word of the search stands in: title, project, group or tag. */
export function matching(
  rows: readonly ThreadRowVm[],
  { query, states, tags }: Pick<ListState, "query" | "states" | "tags">,
): ThreadRowVm[] {
  const words = folded(query).split(/\s+/).filter(Boolean);
  return rows.filter((row) => {
    if (states.length > 0 && !states.includes(row.state)) return false;
    if (tags.length > 0 && !tags.every((tag) => row.tags.some((own) => own.trim() === tag)))
      return false;
    if (words.length === 0) return true;
    const { title, folder } = row.project;
    const text = folded(
      [
        titleOf(row),
        title,
        folder ?? "",
        row.group?.name ?? "",
        machineOf(row) ?? "",
        ...row.tags,
      ].join("\n"),
    );
    return words.every((word) => text.includes(word));
  });
}

export const tagsIn = (rows: readonly ThreadRowVm[]): string[] =>
  [...new Set(rows.flatMap((row) => row.tags.map((tag) => tag.trim())))].filter(Boolean).sort();

// ── The tree ─────────────────────────────────────────────────────────────────────────────────

export type TreeItem =
  | {
      kind: "project" | "group";
      id: string;
      level: number;
      title: string;
      count: number;
      open: boolean;
    }
  | { kind: "thread"; id: string; level: number; row: ThreadRowVm };

export const projectId = (key: string) => `project:${key}`;
export const groupId = (key: string, group: string) => `group:${key}:${group}`;
export const threadItemId = (row: Conversation) => `thread:${conversationKey(row)}`;

const goesOn = (rows: readonly ThreadRowVm[]) =>
  rows.some(({ state }) => state === "needs_you" || state === "working" || state === "failed");

/**
 * How each project and group not met yet stands at first: open where something goes on, or where there is
 * one project alone. It is decided once, so nothing folds or unfolds under the person's hand.
 */
export function firstMet(
  rows: readonly ThreadRowVm[],
  open: ListState["open"],
): Record<string, boolean> {
  const met: Record<string, boolean> = {};
  const projects = groupByProject(rows);
  for (const { project, rows: own } of projects) {
    const id = projectId(project.key);
    if (!(id in open)) met[id] = projects.length === 1 || goesOn(own);
    for (const chunk of groupByT3Group(own)) {
      if (chunk.kind !== "group") continue;
      const group = groupId(project.key, chunk.group.id);
      if (!(group in open)) met[group] = goesOn(chunk.rows);
    }
  }
  return met;
}

const thread = (row: ThreadRowVm, level: number): TreeItem => ({
  kind: "thread",
  id: threadItemId(row),
  level,
  row,
});

function projectItems({ project, rows }: ProjectBucket, open: ListState["open"]): TreeItem[] {
  const id = projectId(project.key);
  const isOpen = open[id] ?? false;
  // Every row of a project is on one machine: its key names it.
  const machine = machineOf(rows[0]);
  const title = projectTitle(project);
  const head: TreeItem = {
    kind: "project",
    id,
    level: 1,
    title: machine === null ? title : `${title} · ${machine}`,
    count: rows.length,
    open: isOpen,
  };
  if (!isOpen) return [head];
  const chunks = groupByT3Group(rows);
  // The groups stand first, and what is in none of them under them.
  return [
    head,
    ...chunks.flatMap((chunk): TreeItem[] => {
      if (chunk.kind === "row") return [];
      const group = groupId(project.key, chunk.group.id);
      const groupOpen = open[group] ?? false;
      return [
        {
          kind: "group",
          id: group,
          level: 2,
          title: plain(chunk.group.name),
          count: chunk.rows.length,
          open: groupOpen,
        },
        ...(groupOpen ? chunk.rows.map((row) => thread(row, 3)) : []),
      ];
    }),
    ...chunks.flatMap((chunk) => (chunk.kind === "row" ? [thread(chunk.row, 2)] : [])),
  ];
}

/** Every line of the tree that is on screen now, from the top. */
export const treeOf = (rows: readonly ThreadRowVm[], open: ListState["open"]): TreeItem[] =>
  groupByProject(rows).flatMap((bucket) => projectItems(bucket, open));

/** What must be open for `row` to be seen. */
export const pathTo = ({ project, group }: ThreadRowVm): string[] => [
  projectId(project.key),
  ...(group === null ? [] : [groupId(project.key, group.id)]),
];

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** An age for the narrow end of a row: `now`, `8m`, `2h`, `3d`, `5w`. */
export function shortAge(ms: number, now: number): string {
  const age = Math.max(0, now - ms);
  if (age < MINUTE) return "now";
  if (age < HOUR) return `${Math.floor(age / MINUTE)}m`;
  if (age < DAY) return `${Math.floor(age / HOUR)}h`;
  if (age < 14 * DAY) return `${Math.floor(age / DAY)}d`;
  return `${Math.floor(age / (7 * DAY))}w`;
}

/** Until when a snooze lasts, as a person chooses it. */
export function snoozeChoices(now: number): { id: string; label: string; untilMs: number }[] {
  const at = (days: number) => {
    const morning = new Date(now);
    morning.setDate(morning.getDate() + days);
    return morning.setHours(9, 0, 0, 0);
  };
  const monday = (8 - new Date(now).getDay()) % 7 || 7;
  return [
    { id: "hours", label: "Snooze for 3 hours", untilMs: now + 3 * HOUR },
    { id: "tomorrow", label: "Snooze until tomorrow, 9:00", untilMs: at(1) },
    // On a Sunday tomorrow is Monday already.
    ...(monday === 1
      ? []
      : [{ id: "monday", label: "Snooze until Monday, 9:00", untilMs: at(monday) }]),
  ];
}
