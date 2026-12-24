/** A drive that follows one source with nothing to say, for tests that say one thing. */
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import type { ConnectionRunsVm } from "@/lib/ipc/gen/ConnectionRunsVm";
import type { ConnectionSettleVm } from "@/lib/ipc/gen/ConnectionSettleVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { ConnectionVm } from "@/lib/ipc/gen/ConnectionVm";
import type { DriveConnectionsVm } from "@/lib/ipc/gen/DriveConnectionsVm";
import CONNECTIONS from "../../syncular/connections.vectors.json";
import SETTINGS from "../../syncular/settings.vectors.json";

const HOUR = 3_600_000;
/** A noon nobody's time zone moves to another day by much. */
export const NOON = Date.UTC(2026, 11, 23, 12);

/** The shapes of a credential, as Rust sends them. */
export const SHAPES = [
  ...SETTINGS.credentialPatterns.map(({ regex }) => regex),
  ...CONNECTIONS.credentialPatterns.map(({ pattern }) => pattern),
];

export const documentFixture = (
  more: Partial<ConnectionDocumentVm> = {},
): ConnectionDocumentVm => ({
  provider: "github",
  account: "ada",
  secret: null,
  include: ["ada/*"],
  branch: "default",
  direction: "in",
  every: "1d",
  runner: "runner-1",
  target: "files/code",
  keepDays: 7,
  trusted: false,
  ...more,
});

/** The last run ended well three hours before {@link NOON}. */
export const runsFixture = (more: Partial<ConnectionRunsVm> = {}): ConnectionRunsVm => ({
  open: null,
  last: {
    end: "done",
    endedMs: NOON - 3 * HOUR,
    why: null,
    told: null,
    counts: { added: 3, changed: 1, removed: 0, unchanged: 900, sent: 0 },
  },
  noRun: null,
  found: null,
  dueMs: NOON + 21 * HOUR,
  due: false,
  lateSinceMs: null,
  askOff: null,
  askRefused: null,
  ...more,
});

/** `every = 1d`, and the last run ended 50 hours ago. */
export const lateFixture = (): ConnectionRunsVm => {
  const { last } = runsFixture();
  return runsFixture({
    last: last && { ...last, endedMs: NOON - 50 * HOUR },
    dueMs: NOON - 26 * HOUR,
    due: true,
    lateSinceMs: NOON - 2 * HOUR,
  });
};

export const connectionFixture = (more: Partial<ConnectionVm> = {}): ConnectionVm => ({
  name: "code",
  document: documentFixture(),
  unread: null,
  targetMissing: false,
  said: null,
  runs: runsFixture(),
  ...more,
});

export const findFixture = (path: string, more: Partial<ConnectionFindVm> = {}) => ({
  path,
  kind: null,
  why: null,
  entryId: null,
  file: null,
  settle: null,
  ...more,
});

export const followingFixture = (
  domain: string,
  connections: ConnectionVm[] = [connectionFixture()],
  more: Partial<DriveConnectionsVm> = {},
): DriveConnectionsVm => ({
  domain,
  displayName: domain,
  connections,
  fixed: null,
  again: false,
  said: null,
  current: true,
  ...more,
});

export const connectionsFixture = (...drives: DriveConnectionsVm[]): ConnectionsVm => ({
  drives,
  shapes: SHAPES,
});

/** A note changed on two sides, with the outside text beside it (graph-modules E12 S4). */
export const conflictFixture = (
  settle: Partial<ConnectionSettleVm> = {},
  more: Partial<ConnectionFindVm> = {},
): ConnectionFindVm => ({
  path: "Plan.md",
  kind: "changed_both",
  why: "Changed here and at the source",
  entryId: "e-plan",
  file: { drive: "main", folder: "files/papers", name: "Plan.md", entryId: "e-plan", node: null },
  settle: {
    revision: "4",
    outside: { entryId: "e-plan-outside", revision: "1" },
    keeps: ["here", "outside"],
    chosen: null,
    again: null,
    ...settle,
  },
  ...more,
});

/** What {@link conflictFixture} looks like while its choice waits for the runner. */
export const chosenFixture = (
  keep: "here" | "outside" = "outside",
): Partial<ConnectionSettleVm> => ({
  keeps: [],
  chosen: { keep, state: "waiting", runner: "runner-1", sinceMs: NOON },
});
