/**
 * What the fixture's drives follow outside keeper (D-88), for `bun run dev`: the stream and the two
 * commands of `connections_ipc`. A viewing aid; the rules, the times and the sentences are Rust's
 * (`keeper_settings::connections`).
 *
 * `tgdrive` follows GitHub, whose last run left two files changed on two sides, and a source this keeper
 * does not know; `neuradrive` has a connection of the same name, whose runner is away; `makidrive`'s are
 * the operator's. `papers` follows Google both ways (D-95): a note and a PDF changed on two sides, each with
 * its outside text beside it, and a note changed here alone; a choice goes to its runner and comes to its end
 * some seconds later, or fails with `?connections=failing`. `letters` only brings. What is connected here is late a moment later, and `Sync now` runs it, unless its runner
 * is called anything but `runner-1`: that one never comes. `?connections=refused` has the server say that
 * the person owns no group's drive; `?connections=offline` has it out of reach.
 */
import type { ConnectionChange } from "@/lib/ipc/gen/ConnectionChange";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import type { ConnectionOriginVm } from "@/lib/ipc/gen/ConnectionOriginVm";
import type { ConnectionRefusedVm } from "@/lib/ipc/gen/ConnectionRefusedVm";
import type { ConnectionRunsVm } from "@/lib/ipc/gen/ConnectionRunsVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { ConnectionVm } from "@/lib/ipc/gen/ConnectionVm";
import type { DriveConnectionsVm } from "@/lib/ipc/gen/DriveConnectionsVm";
import VECTORS from "../syncular/connections.vectors.json";
import SETTINGS from "../syncular/settings.vectors.json";
import { leafEntryId } from "./river-fixture";
import { putOutside, revisionNow, settleOutside } from "./versions-fixture";

const param = new URLSearchParams(window.location.search).get("connections");

const HOUR = 3_600_000;
const HERE = "runner-1";

const github = (more: Partial<ConnectionDocumentVm> = {}): ConnectionDocumentVm => ({
  provider: "github",
  account: "ada",
  secret: null,
  include: ["ada/*", "byte-works/site@release"],
  branch: "default",
  direction: "in",
  every: "1d",
  runner: HERE,
  target: "files/code",
  keepDays: 7,
  trusted: false,
  ...more,
});

const noRuns = (): ConnectionRunsVm => ({
  open: null,
  last: null,
  noRun: "It has not run yet.",
  found: null,
  dueMs: Date.now(),
  due: true,
  lateSinceMs: null,
  askOff: null,
  askRefused: null,
});

const connection = (name: string, more: Partial<ConnectionVm>): ConnectionVm => ({
  name,
  document: github(),
  unread: null,
  targetMissing: false,
  said: null,
  runs: noRuns(),
  ...more,
});

const file = (folder: string, name: string) => ({
  drive: "main",
  folder,
  name,
  entryId: `e-${name}`,
  node: null,
});

const now = Date.now();

const google = (more: Partial<ConnectionDocumentVm> = {}): ConnectionDocumentVm =>
  github({
    provider: "google",
    secret: "op://connections/ada",
    include: ["folder:1XyZ"],
    branch: null,
    direction: "both",
    every: "1h",
    target: "files/papers",
    keepDays: null,
    ...more,
  });

/** Files of the river's fixture, so that the map leads to them: each by its node. */
const PAPER = { node: "f-2026-4", name: "Entry 5.md" };
const DECK = { node: "f-2026-2", name: "Harbor plan.pdf" };
const NOTE = { node: "f-2026-5", name: "Entry 6.md" };
const LETTER = { node: "f-2026-6", name: "Entry 7.md" };

const conflict = (
  { node, name }: typeof PAPER,
  outside: ReturnType<typeof putOutside> | null,
): ConnectionFindVm => ({
  path: name,
  kind: outside === null ? "changed_here" : "changed_both",
  why:
    outside === null ? "Changed here, so the runner leaves it" : "Changed here and at the source",
  entryId: leafEntryId(node),
  file: { ...file("files/papers", name), entryId: leafEntryId(node), node },
  settle: {
    revision: revisionNow(leafEntryId(node)),
    outside,
    keeps: outside === null ? ["outside"] : ["here", "outside"],
    chosen: null,
    again: null,
  },
});

/** No runner acts on a choice for a repository yet, so there is none to make. */
const LEFT = { revision: "1", outside: null, keeps: [], chosen: null, again: null };

const ended = (more: Partial<ConnectionRunsVm> = {}): ConnectionRunsVm => ({
  ...noRuns(),
  noRun: null,
  due: false,
  dueMs: now + HOUR,
  last: {
    end: "partial",
    endedMs: now - HOUR / 2,
    why: null,
    told: null,
    counts: { added: 0, changed: 1, removed: 0, unchanged: 41, sent: 2 },
  },
  ...more,
});

const DRIVES: DriveConnectionsVm[] = [
  {
    domain: "tgdrive",
    displayName: "My drive",
    fixed: null,
    again: false,
    said: null,
    current: param !== "offline",
    connections: [
      connection("ada-notes", {
        document: null,
        unread: {
          sentence: "This keeper does not know this kind of source.",
          text: 'version = 1\nprovider = "notebook"\naccount = "ada"\ninclude = ["*"]\nrunner = "runner-1"\ntarget = "files/notebook"\n',
        },
      }),
      connection("code", {
        runs: {
          ...noRuns(),
          noRun: null,
          due: false,
          dueMs: now + 21 * HOUR,
          last: {
            end: "partial",
            endedMs: now - 3 * HOUR,
            why: null,
            told: null,
            counts: { added: 12, changed: 48, removed: 3, unchanged: 33_912, sent: 0 },
          },
          found: {
            endedMs: now - 3 * HOUR,
            conflicts: [
              {
                path: "app/src/main.rs",
                kind: "changed_here",
                why: "Changed here, so the runner leaves it",
                entryId: "e-main.rs",
                file: file("files/code/app/src", "main.rs"),
                settle: LEFT,
              },
              {
                path: "site/README.md",
                kind: "changed_both",
                why: "Changed here and at the source",
                entryId: "e-README.md",
                file: file("files/code/site", "README.md"),
                settle: LEFT,
              },
            ],
            skipped: [
              {
                path: "app/latest",
                kind: null,
                why: "it is a link",
                entryId: null,
                file: null,
                settle: null,
              },
            ],
            offered: [],
            more: 0,
          },
        },
      }),
      connection("letters", {
        document: google({ direction: "in", target: "files/letters" }),
        runs: ended({ dueMs: now + 2 * HOUR }),
      }),
      connection("papers", {
        document: google(),
        runs: ended({
          found: {
            endedMs: now - HOUR / 2,
            conflicts: [
              conflict(
                PAPER,
                putOutside(leafEntryId(PAPER.node), (text) =>
                  text.replace("A note", "A longer note").concat("\nWritten in the document.\n"),
                ),
              ),
              conflict(
                DECK,
                putOutside(leafEntryId(DECK.node), () => "data:application/pdf,outside"),
              ),
              conflict(NOTE, null),
            ],
            skipped: [],
            offered: [],
            more: 0,
          },
        }),
      }),
    ],
  },
  {
    domain: "neuradrive",
    displayName: "Makispace Board",
    fixed: null,
    again: false,
    said: null,
    current: param !== "offline",
    connections: [
      connection("code", {
        document: github({ account: "byte-works", include: ["byte-works/*"], runner: "runner-2" }),
        runs: {
          ...noRuns(),
          noRun: null,
          dueMs: now - 26 * HOUR,
          lateSinceMs: param === "offline" ? null : now - 2 * HOUR,
          last: {
            end: "done",
            endedMs: now - 50 * HOUR,
            why: null,
            told: null,
            counts: { added: 0, changed: 4, removed: 0, unchanged: 1_204, sent: 0 },
          },
        },
      }),
    ],
  },
  {
    domain: "makidrive",
    displayName: "Makispace",
    fixed: "Only the operator of your keeper server changes this drive's connections.",
    again: false,
    said: null,
    current: param !== "offline",
    connections: [],
  },
];

const SHAPES = [
  ...SETTINGS.credentialPatterns.map(({ regex }) => regex),
  ...VECTORS.credentialPatterns.map(({ pattern }) => pattern),
];

type Channel = { onmessage?: (vm: ConnectionsVm) => void };
const heard = new Map<string, Channel>();
const snapshot = (): ConnectionsVm => structuredClone({ drives: DRIVES, shapes: SHAPES });
const tell = () => {
  for (const channel of heard.values()) channel.onmessage?.(snapshot());
};

const driveOf = (domain: unknown) => DRIVES.find((drive) => drive.domain === domain);

function change(domain: unknown, one: ConnectionChange): ConnectionRefusedVm | null {
  const drive = driveOf(domain);
  if (drive === undefined) {
    return { key: null, sentence: "This drive is no longer on this device." };
  }
  if (param === "refused" && drive.domain === "neuradrive") {
    drive.fixed =
      "Only an owner of this drive changes its connections, and the server says you are none.";
    drive.again = true;
    return { key: null, sentence: drive.fixed };
  }
  const others = drive.connections.filter(({ name }) => name !== one.name);
  if (one.kind === "remove") {
    drive.connections = others;
    return null;
  }
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(one.name)) {
    const sentence = "A connection's name is a lowercase word of at most 32 characters.";
    return { key: "name", sentence };
  }
  if (one.kind === "add" && others.length < drive.connections.length) {
    return { key: "name", sentence: "This drive has a connection of this name already." };
  }
  if (others.some(({ document }) => document?.target === one.document.target)) {
    return { key: "target", sentence: "Another connection already writes this folder." };
  }
  if (one.document.include.length === 0) {
    return { key: "include", sentence: "It must list 1 to 500 things." };
  }
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(one.document.runner)) {
    const sentence = "It must be one machine's name, a lowercase word of at most 32 characters.";
    return { key: "runner", sentence };
  }
  const was = drive.connections.find(({ name }) => name === one.name);
  if (one.kind === "replace") {
    if (was === undefined) {
      return { key: null, sentence: "This connection was taken away meanwhile." };
    }
    if (was.document === null) {
      return {
        key: null,
        sentence: "This keeper cannot read what stands there, so it does not write over it.",
      };
    }
    if (JSON.stringify(was.document) !== JSON.stringify(one.was)) {
      return {
        key: null,
        sentence:
          "This connection was changed elsewhere meanwhile. Close the form to see how it stands, and make your change again.",
      };
    }
  }
  const next = connection(one.name, {
    ...was,
    document: one.document,
    said: param === "offline" ? "Waiting. It is saved when this device is online." : null,
  });
  drive.connections = [...others, next].sort((a, b) => (a.name < b.name ? -1 : 1));
  if (one.kind === "add") {
    setTimeout(() => {
      if (next.runs !== null && next.runs.open === null && next.runs.last === null) {
        next.runs.lateSinceMs = Date.now();
      }
      tell();
    }, 2_000);
  }
  return null;
}

function syncNow(domain: unknown, name: unknown): string | null {
  const one = driveOf(domain)?.connections.find((each) => each.name === name);
  if (one?.document == null || one.runs == null) return "This keeper cannot read this connection.";
  if (one.runs.askOff !== null) return one.runs.askOff;
  const { runs } = one;
  const { runner } = one.document;
  runs.open = { state: "waiting", asked: true, runner, sinceMs: Date.now() };
  runs.askOff = `A run waits for ${runner} already.`;
  runs.due = true;
  runs.lateSinceMs = null;
  tell();
  if (runner !== HERE) return null;
  setTimeout(() => {
    runs.open = { state: "running", asked: true, runner, sinceMs: Date.now() };
    runs.askOff = "A run is under way.";
    tell();
  }, 1_500);
  setTimeout(() => {
    runs.open = null;
    runs.askOff = null;
    runs.noRun = null;
    runs.due = false;
    runs.dueMs = one.document?.every === "manual" ? null : Date.now() + 24 * HOUR;
    runs.last = {
      end: "done",
      endedMs: Date.now(),
      why: null,
      told: null,
      counts: { added: 300, changed: 0, removed: 0, unchanged: 0, sent: 0 },
    };
    tell();
  }, 5_000);
  return null;
}

/** The person's choice, as the runner takes it up and ends it. */
function keep(domain: unknown, name: unknown, entryId: string, side: "here" | "outside") {
  const one = driveOf(domain)?.connections.find((each) => each.name === name);
  const found = one?.runs?.found;
  const at = found?.conflicts.find((each) => each.entryId === entryId);
  if (one?.document == null || one.runs == null || found == null || at?.settle == null) {
    return "This conflict is over: no run names it any more.";
  }
  const { runs } = one;
  const { settle } = at;
  const { keeps } = settle;
  const { runner } = one.document;
  const chosen = (state: "sending" | "waiting" | "running") => {
    settle.keeps = [];
    settle.again = null;
    settle.chosen = { keep: side, state, runner, sinceMs: Date.now() };
    if (state !== "sending") runs.open = { state, asked: true, runner, sinceMs: Date.now() };
    tell();
  };
  chosen("sending");
  setTimeout(() => chosen("waiting"), 600);
  setTimeout(() => chosen("running"), 4_000);
  setTimeout(() => {
    runs.open = null;
    if (param === "failing") {
      settle.chosen = null;
      settle.keeps = keeps;
      settle.again =
        "The run failed. The runner could not sign in to the source. Google wants the account to sign in again.";
    } else {
      found.conflicts = found.conflicts.filter((each) => each !== at);
      settleOutside(entryId, side);
    }
    tell();
  }, 7_000);
  return null;
}

/** Where a file of the rig is from: Rust's answer (`keeper_settings::connections::origin`). */
function origin(entryId: string): ConnectionOriginVm | null {
  const letter = entryId === leafEntryId(LETTER.node);
  if (!letter && ![PAPER, DECK, NOTE].some(({ node }) => leafEntryId(node) === entryId))
    return null;
  const name = letter ? "letters" : "papers";
  const one = DRIVES[0].connections.find((each) => each.name === name);
  const conflicts = one?.runs?.found?.conflicts ?? [];
  return structuredClone({
    provider: "google",
    connection: name,
    copy: true,
    url: `https://docs.google.com/document/d/${entryId}/edit`,
    sends: !letter,
    stays: null,
    conflict: conflicts.find((each) => each.entryId === entryId) ?? null,
  });
}

let last = 0;
export const connectionsMockHandlers: Record<
  string,
  (payload: Record<string, unknown>) => unknown
> = {
  connections_subscribe: ({ channel }) => {
    last += 1;
    const id = `connections-${last}`;
    heard.set(id, channel as Channel);
    (channel as Channel).onmessage?.(snapshot());
    return id;
  },
  connections_unsubscribe: ({ subscriptionId }) => {
    heard.delete(String(subscriptionId));
    return null;
  },
  connection_change: ({ domain, change: one }) => {
    const why = change(domain, one as ConnectionChange);
    tell();
    return why;
  },
  connection_sync_now: ({ domain, name }) => syncNow(domain, name),
  connection_keep: ({ domain, name, entryId, keep: side }) =>
    keep(domain, name, String(entryId), side === "here" ? "here" : "outside"),
  connection_origin: ({ entryId }) => origin(String(entryId)),
};
