/**
 * The connections of the drives under Sync on the map (graph-modules E11 S5, D-88): a row for each with
 * what is so now, and under it its last run, the files changed on two sides, what was not brought and what
 * is gone at the source. A chunk of its own that comes once the map has drawn.
 *
 * Every fact is Rust's; this words them. A connection's row says its drive's name in sight and keeps its
 * *Sync now* there, so two drives with a connection of one name are two rows a person tells apart before
 * the press (INV-1), and the stone says after it which drive was asked.
 */
import { useEffect } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type {
  PlaceReading,
  PlaceRow,
  PlaceTarget,
  PlaceTone,
} from "@/components/graph-journey/places/contract";
import {
  type ConnectionState,
  chosenWords,
  connectionState,
  hasTwoTexts,
  lastWords,
} from "@/lib/connections";
import { countLabel } from "@/lib/count-label";
import { connectionSyncNow, connectionsSubscribe, connectionsUnsubscribe } from "@/lib/ipc/client";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { ConnectionVm } from "@/lib/ipc/gen/ConnectionVm";
import type { DriveConnectionsVm } from "@/lib/ipc/gen/DriveConnectionsVm";
import { nodeLink } from "@/lib/links/keeper-link";
import { myDevicesSignal } from "./devices-signal";
import { type Followed, type FollowedOf, followedStore, giveFollowed, SAID_MS } from "./followed";
import { leadTo } from "./leads";
import { owedStore } from "./owed-deletes";
import { CONFLICTS_LISTED, type Heard, streamed, useSignal } from "./signals";
import { conflictId } from "./sync-conflict";
import { fileName, folderOf } from "./sync-state";
import { versionsWith } from "./two-versions";

export const connectionsSignal = streamed<ConnectionsVm>(
  "places.connections",
  { drives: [], shapes: [] },
  "What the drives follow outside keeper could not be read.",
  connectionsSubscribe,
  connectionsUnsubscribe,
);

/** The run a person asked for last, while the stone says so: for as long as it does of its own. */
interface Asked {
  domain: string;
  name: string;
}
const askedStore = createStore<{ last: Asked | null }>(() => ({ last: null }));
const tellAsked = (last: Asked): void => askedStore.setState({ last });

const TO_SETTINGS = leadTo({ to: "section", section: "connections" });

const LOOK: Record<ConnectionState["kind"], { tone: PlaceTone; icon: PlaceRow["icon"] }> = {
  unread: { tone: "warn", icon: "warning" },
  unknown: { tone: "quiet", icon: "clock" },
  running: { tone: "live", icon: "download" },
  late: { tone: "warn", icon: "warning" },
  waiting: { tone: "live", icon: "clock" },
  failed: { tone: "warn", icon: "warning" },
  idle: { tone: "quiet", icon: "clock" },
};

const THINGS = { one: "more", many: "more" };

/**
 * What a run told of, each leading to its file where that is here: every conflict, since each waits for
 * the person, and the first of many others.
 */
function findRows(
  { domain }: DriveConnectionsVm,
  { name, document }: ConnectionVm,
  of: "conflicts" | keyof typeof WORDS,
  finds: readonly ConnectionFindVm[],
  words: (find: ConnectionFindVm) => string,
  look: Pick<PlaceRow, "icon" | "tone">,
): PlaceRow[] {
  const base = { ...look, inset: true, drive: { domain } };
  /** The two texts and the choice between them, where there is one (D-95); else the file itself. */
  const pair = (find: ConnectionFindVm, title: string): PlaceTarget | null =>
    of === "conflicts" && hasTwoTexts(find)
      ? {
          to: "open",
          what: { module: "sync", id: conflictId(domain, name, find.entryId ?? ""), title },
        }
      : null;
  const id = `${of}:${domain}/${name}`;
  const target = document?.target ?? "";
  const listed = of === "conflicts" ? finds : finds.slice(0, CONFLICTS_LISTED);
  const rows = listed.map((find): PlaceRow => {
    const { path, entryId, file } = find;
    const below = folderOf(path);
    const folder = file?.folder ?? (below === "" ? target : `${target}/${below}`);
    const title = file?.name ?? fileName(path);
    return {
      ...base,
      // Nothing is asked of the person while a choice of theirs is on its way.
      ...(find.settle?.chosen == null ? {} : ({ tone: "live", icon: "clock" } as const)),
      id: `${id}/${entryId ?? path}`,
      title,
      detail: folder === "" ? words(find) : `${words(find)}, in ${folder}`,
      target:
        file === null
          ? undefined
          : (pair(find, title) ??
            leadTo(
              file.node === null
                ? {
                    to: "files",
                    domain,
                    drive: file.drive,
                    folder: file.folder,
                    entryId: file.entryId,
                  }
                : { to: "file", link: nodeLink(domain, file.node) },
            )),
    };
  });
  const left = finds.length - rows.length;
  if (left > 0 && of !== "conflicts") {
    rows.push({ ...base, id: `${id}/more`, title: `${countLabel(left, THINGS)} ${WORDS[of]}` });
  }
  return rows;
}

/**
 * What is so with a conflict, what matters most first, for a row has one line: the choice that is on its
 * way, why the last one settled nothing, else what it is.
 */
function conflictWords({ why, settle }: ConnectionFindVm): string {
  if (settle?.chosen != null) return chosenWords(settle.chosen);
  return settle?.again?.replace(/\.$/, "") ?? why ?? "Changed twice";
}

const WORDS = {
  skipped: "not brought",
  offered: "gone at the source",
};

/** Ask for a run, and say on the stone whose it is once it is asked for: a refusal is the act's to say. */
async function askNow(domain: string, name: string): Promise<string | null> {
  const refused = await connectionSyncNow(domain, name);
  if (refused === null) tellAsked({ domain, name });
  return refused;
}

function rowsOf(drive: DriveConnectionsVm, one: ConnectionVm): PlaceRow[] {
  const { domain, current } = drive;
  const { name, document, runs } = one;
  const id = `${domain}/${name}`;
  const state = connectionState(one, current);
  const under = { inset: true, drive: { domain } } as const;
  const warn = { tone: "warn", icon: "warning" } as const;
  const rows: PlaceRow[] = [
    {
      id: `connection:${id}`,
      title: name,
      detail: state.words,
      ...LOOK[state.kind],
      drive: { domain },
      namesDrive: true,
      actsStay: true,
      target: TO_SETTINGS,
      acts:
        document === null
          ? []
          : [
              {
                id: "now",
                label: "Sync now",
                icon: "sync",
                off: runs?.askOff ?? null,
                run: () => askNow(domain, name),
              },
            ],
    },
  ];
  if (one.targetMissing) {
    rows.push({
      ...under,
      ...warn,
      id: `target:${id}`,
      title: `No folder ${document?.target} in this drive`,
      detail: "Make it first. A runner never does.",
    });
  }
  if (runs === null) return rows;
  const { askRefused, last, found } = runs;
  if (askRefused !== null) {
    rows.push({
      ...under,
      ...warn,
      id: `asked:${id}`,
      title: "The run you asked for did not start",
      detail: askRefused,
    });
  }
  if (last !== null) {
    rows.push({
      ...under,
      id: `last:${id}`,
      title: "Last run",
      detail: lastWords(last),
      atMs: last.endedMs,
      ...(last.end === "failed" ? warn : { tone: "quiet", icon: "check" }),
    });
  }
  if (found === null) return rows;
  rows.push(
    ...findRows(drive, one, "conflicts", found.conflicts, conflictWords, {
      tone: "warn",
      icon: "conflict",
    }),
    ...findRows(drive, one, "offered", found.offered, () => "Gone at the source, kept here", {
      tone: "quiet",
      icon: "file",
    }),
    ...findRows(
      drive,
      one,
      "skipped",
      found.skipped,
      ({ why }) => (why === null ? "Not brought" : `Not brought: ${why}`),
      { tone: "quiet", icon: "file" },
    ),
  );
  if (found.more > 0) {
    rows.push({
      ...under,
      id: `more:${id}`,
      title: `${countLabel(found.more, THINGS)} the run did not list`,
      tone: "quiet",
      icon: "file",
    });
  }
  return rows;
}

const RUNS = { one: "connection", many: "connections" };
const CONFLICTS = { one: "conflict", many: "conflicts" };

/** What of the connections stands on the flag: who is missing, what failed, what waits for a choice. */
function readingOf(drives: readonly DriveConnectionsVm[]): PlaceReading | null {
  const all = drives.flatMap((drive) =>
    drive.connections.map((one) => ({ one, state: connectionState(one, drive.current) })),
  );
  const which = (kind: ConnectionState["kind"], word: string) => {
    const some = all.filter(({ state }) => state.kind === kind);
    if (some.length === 0) return null;
    return some.length === 1
      ? `${some[0].one.name} ${word}`
      : `${countLabel(some.length, RUNS)} ${word}`;
  };
  const trouble = which("late", "late") ?? which("failed", "failed");
  if (trouble !== null) return { tone: "warn", text: trouble, icon: "warning" };
  const conflicts = all
    .flatMap(({ one }) => one.runs?.found?.conflicts ?? [])
    .filter(({ settle }) => settle?.chosen == null).length;
  if (conflicts > 0) {
    return { tone: "warn", text: countLabel(conflicts, CONFLICTS), icon: "warning" };
  }
  const running = which("running", "running");
  return running === null ? null : { tone: "live", text: running, icon: "download" };
}

/** What the connections add to the Sync stone, of all drives or of some. */
export const followedOf =
  ({ value, failed }: Heard<ConnectionsVm>, asked: Asked | null = null): FollowedOf =>
  (domains): Followed => {
    const drives = (value?.drives ?? []).filter(
      ({ domain }) => domains === null || domains.includes(domain),
    );
    const told = asked !== null && (domains === null || domains.includes(asked.domain));
    return {
      rows: drives.flatMap((drive) => drive.connections.flatMap((one) => rowsOf(drive, one))),
      reading: readingOf(drives),
      note:
        [told ? `Asked for a run of ${asked.name} in ${asked.domain}.` : null, failed]
          .filter((part) => part !== null)
          .join(" ") || null,
    };
  };

/** Renders nothing: the Sync place puts what it says on its stone, the versions of a file that has two among it. */
export function SyncConnections() {
  const mine = useSignal(myDevicesSignal).value;
  const owed = useStore(owedStore);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the rows are made anew when a delete is sent or answered.
  useEffect(
    () => followedStore.setState({ versions: versionsWith(mine?.devices ?? []) }),
    [mine, owed],
  );
  const heard = useSignal(connectionsSignal);
  const asked = useStore(askedStore, ({ last }) => last);
  useEffect(() => giveFollowed(followedOf(heard, asked)), [heard, asked]);
  useEffect(() => {
    if (asked === null) return;
    const timer = setTimeout(() => askedStore.setState({ last: null }), SAID_MS);
    return () => clearTimeout(timer);
  }, [asked]);
  return null;
}
