/**
 * Renaming and removing a saved state (D-125): a new name is `files.move`, a removal `files.delete`, and its
 * way back `files.reverse` of that event. What a file holds is never touched by any of them.
 *
 * The drive's server is asked first what became of the file last. So without a connection it is certain that
 * nothing was done, and where the answer of a change is lost it can be looked up. What nobody can say is told
 * as unknown, never as not done.
 */
import type { CoreClient } from "@/lib/core";
import { isCoreError } from "@/lib/core";
import { type FileEntry, pageFiles, refusalOf } from "@/lib/keeperbook/session/page-files";
import type { FileState } from "@/lib/stores/a2ui/saved-files";
import { fileName, nameSafe } from "@/lib/stores/a2ui/saved-names";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import { logSaved } from "@/lib/stores/a2ui/saved-states";
import { a2uiCall } from "@/lib/stores/a2ui-app";

/** What the server says last became of a file. */
export interface LastEvent {
  readonly event: string;
  /** `create`, `replace`, `move`, `delete`, `restore`. */
  readonly operation: string;
  /** The name it got by it. */
  readonly name: string | null;
}

/** What is asked of one drive here. */
export interface StateDrive {
  /** A folder as this device has it; `null` where there is none. */
  list(path: string): Promise<FileEntry[] | null>;
  last(entry: string): Promise<LastEvent | null>;
  rename(entry: string, path: string): Promise<void>;
  /** Removes this very version; the event of it. */
  remove(entry: string, revision: string): Promise<string | null>;
  reverse(event: string): Promise<void>;
}

type Bag = Record<string, unknown>;
const isBag = (value: unknown): value is Bag => typeof value === "object" && value !== null;
const textIn = (bag: unknown, key: string): string | null => {
  const value = isBag(bag) ? bag[key] : null;
  return typeof value === "string" ? value : null;
};

/** Events in one page of a history, and the most pages of one file's. */
const PAGE = 100;
const MOST_PAGES = 20;

export function stateDrive(
  client: CoreClient,
  { server, domain, drive }: Pick<DrivePlace, "server" | "domain" | "drive">,
): StateDrive {
  const target = { server, domain };
  const files = pageFiles(client, target);
  return {
    list: (path) => files.list({ drive, path }),
    async last(entry) {
      let found: LastEvent | null = null;
      let after = "0";
      for (let page = 0; page < MOST_PAGES; page += 1) {
        const asked = { target, entity: entry, after, limit: PAGE };
        const { events, scanned_through: through } = await client.call("files.history", asked);
        for (const item of events) {
          const event = isBag(item) ? textIn(item.event, "id") : null;
          const ops: unknown = isBag(item) ? item.ops : null;
          const op = Array.isArray(ops)
            ? ops.find((one) => textIn(one, "entity_id") === entry)
            : undefined;
          const operation = textIn(op, "operation");
          if (event === null || operation === null) continue;
          const name = isBag(op) ? textIn(op.after_value, "name") : null;
          found = { event, operation, name };
        }
        if (events.length < PAGE || through === after) break;
        after = through;
      }
      return found;
    },
    async rename(entry, path) {
      await client.call("files.move", { target, entry, to_drive: drive, to: path });
    },
    async remove(entry, revision) {
      const asked = { target, entry, expected_revision: revision };
      return textIn(await client.call("files.delete", asked), "event_id");
    },
    async reverse(event) {
      await client.call("files.reverse", { target, event_id: event });
    },
  };
}

/** Why a change was not made. */
export type WhyNot =
  /** The server was not reached, and nothing was sent. */
  | "offline"
  /** Something of keeper answered, and cannot say yet how the file stands; nothing was sent. */
  | "not_ready"
  /** This device's own copy of the drive could not be read. */
  | "unread"
  | "taken"
  /** The drive does not take such a name. */
  | "bad_name"
  | "gone"
  | "changed"
  /** The server has something newer, and this device does not know yet what. */
  | "behind"
  | "forbidden"
  | "not_held"
  | "outdated"
  | "refused";

export type Outcome =
  /** `event`: by which it can be taken back. */
  | { readonly kind: "done"; readonly event: string | null }
  | { readonly kind: "not"; readonly why: WhyNot }
  /** It was asked for, and nobody can say now whether it was done. */
  | { readonly kind: "unknown" };

const DONE: Outcome = { kind: "done", event: null };
const not = (why: WhyNot): Outcome => ({ kind: "not", why });

/** What a refusal says; `null` where it says nothing certain: the answer was lost, or it was not the drive that spoke. */
function refused(error: unknown): WhyNot | null {
  if (!isCoreError(error)) return null;
  switch (refusalOf(error).kind) {
    case "offline":
      return null;
    case "exists":
      return "taken";
    case "gone":
      return "gone";
    case "changed":
      return "changed";
    case "forbidden":
      return "forbidden";
    case "not_held":
      return "not_held";
    case "outdated":
      return "outdated";
    case "not_understood":
      if (/^(name_refused|path_refused|bad_name)$/.test(error.reason)) return "bad_name";
      // A core from before knows no `expected_revision`.
      return /does not take|expected_revision/.test(`${error.reason} ${error.message}`)
        ? "outdated"
        : "refused";
    default:
      if (error.reason === "conflict") return "behind";
      return error.code === "INTERNAL" ? null : "refused";
  }
}

const fold = (name: string): string => name.normalize("NFC").toLowerCase();
const parted = (path: string): readonly [string, string] => {
  const at = path.lastIndexOf("/");
  return [path.slice(0, Math.max(0, at)), path.slice(at + 1)];
};

/** The time a file's name begins with, as it stands there. */
const TIME = /^\d{4}-\d{2}-\d{2}-\d{4}(?=[-.])/;
const TIME_LENGTH = "2026-12-26-0415".length;

/**
 * What the file `file` is called once its state is `name`: its time stays as it is, and the ending is that of
 * every saved state, by which its text is outside content to an agent.
 */
export function renamedFile(file: string, name: string): string {
  const made = fileName(new Date(0), name).slice(TIME_LENGTH);
  const time = TIME.exec(file)?.[0];
  return time === undefined ? made.replace(/^-/, "") : `${time}${made}`;
}

/** Whether anything of `name` can stand in a file's name. */
export const isAName = (name: string): boolean => nameSafe(name) !== "";

/** A look that failed says nothing of what was looked for; the log has why. */
const sawNothing = (error: unknown): null => {
  logSaved("a2ui.saved_look", error);
  return null;
};

/** How often, and how long apart, this device's copy of the drive is waited for. */
const LOOKS = 5;
const LOOK_MS = 300;

/** Waits a little until this device has what the server says: the list is read from its copy. */
async function follows(drive: StateDrive, folder: string, so: (there: FileEntry[]) => boolean) {
  for (let look = 0; look < LOOKS; look += 1) {
    const there = await drive.list(folder).catch(sawNothing);
    if (there !== null && so(there)) return;
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
  }
}

/**
 * Whether a refusal that can be asked again later is no lack of a connection: the server answered and this device
 * has not read enough yet (`history_unread`), or keeper itself is locked or still opening.
 */
const connected = (error: unknown): boolean =>
  isCoreError(error) &&
  ["history_unread", "locked", "not_open", "no_home", "unavailable"].includes(error.reason);

/** What the server says of `id` before anything is asked for; an outcome where there is nothing to ask. */
async function before(drive: StateDrive, id: string): Promise<LastEvent | null | Outcome> {
  try {
    return await drive.last(id);
  } catch (error: unknown) {
    // Nothing was sent yet.
    if (refusalOf(error).kind === "offline") return not(connected(error) ? "not_ready" : "offline");
    logSaved("a2ui.saved_history", error);
    return null;
  }
}

const isOutcome = (value: LastEvent | null | Outcome): value is Outcome =>
  value !== null && "kind" in value;

/** What this device has of a folder: what came from the server is so there. */
const here = async (drive: StateDrive, folder: string): Promise<readonly FileEntry[]> =>
  (await drive.list(folder).catch(sawNothing)) ?? [];

/** What last became of `id`, after an answer was lost; `null` where that cannot be asked either. */
const lookedUp = (drive: StateDrive, id: string): Promise<LastEvent | null> =>
  drive.last(id).catch(sawNothing);

/**
 * Gives `state` another name. A name that is taken is told and not counted up, and a file that somebody moved,
 * renamed or removed meanwhile is left as it is.
 */
export async function renameState(
  drive: StateDrive,
  state: FileState,
  name: string,
): Promise<Outcome> {
  const [folder, file] = parted(state.path);
  const wanted = renamedFile(file, name);
  if (wanted === file) return DONE;
  const path = `${folder}/${wanted}`;
  const ours = (there: readonly FileEntry[]) => there.find(({ id }) => id === state.id);
  const taken = (there: readonly FileEntry[]) =>
    there.some((one) => one.id !== state.id && fold(one.name) === fold(wanted));
  const landed = (there: readonly FileEntry[]) => ours(there)?.path === path;

  let there: FileEntry[];
  try {
    there = (await drive.list(folder)) ?? [];
  } catch (error: unknown) {
    logSaved("a2ui.saved_rename", error);
    return not("unread");
  }
  // An earlier try, whose answer was lost.
  if (landed(there)) return DONE;
  const now = ours(there);
  if (now === undefined) return not("gone");
  if (now.path !== state.path) return not("changed");
  if (taken(there)) return not("taken");
  const last = await before(drive, state.id);
  if (isOutcome(last)) return last;
  if (last?.operation === "delete") return not("gone");
  const gotIt = (one: LastEvent | null) => one?.operation === "move" && one.name === wanted;
  if (!gotIt(last)) {
    try {
      await drive.rename(state.id, path);
      return DONE;
    } catch (error: unknown) {
      logSaved("a2ui.saved_rename", error);
      const why = refused(error);
      if (why !== null && why !== "behind") return not(why);
      if (why === "behind") {
        // The server's word for a conflict says not of what; this device hears of it soon.
        const moved = (there: readonly FileEntry[]) => ours(there)?.path !== state.path;
        await follows(drive, folder, (there) => taken(there) || moved(there));
        const again = await drive.list(folder).catch(sawNothing);
        if (again === null) return not("behind");
        if (taken(again)) return not("taken");
        return not(ours(again) === undefined ? "gone" : moved(again) ? "changed" : "behind");
      }
      const after = await lookedUp(drive, state.id);
      const done = gotIt(after) && after?.event !== last?.event;
      if (!done && !landed(await here(drive, folder))) return { kind: "unknown" };
    }
  }
  await follows(drive, folder, landed);
  return DONE;
}

/** Why `state` cannot be changed now, asked of the server without changing anything; `null` where it answers. */
export async function whyNotNow(
  drive: StateDrive,
  state: FileState,
): Promise<Exclude<Outcome, { kind: "done" }> | null> {
  const last = await before(drive, state.id);
  return isOutcome(last) && last.kind !== "done" ? last : null;
}

/** Removes `state`, as it is in the list and no later version of it. */
export async function removeState(drive: StateDrive, state: FileState): Promise<Outcome> {
  const last = await before(drive, state.id);
  if (isOutcome(last)) return last;
  if (last?.operation === "delete") return not("gone");
  try {
    return { kind: "done", event: await drive.remove(state.id, state.revision) };
  } catch (error: unknown) {
    logSaved("a2ui.saved_remove", error);
    const why = refused(error);
    if (why !== null) return not(why);
    const after = await lookedUp(drive, state.id);
    if (after?.operation !== "delete") return { kind: "unknown" };
    const [folder] = parted(state.path);
    await follows(drive, folder, (there) => there.every(({ id }) => id !== state.id));
    return { kind: "done", event: after.event };
  }
}

/** Brings back what `event` removed. */
export async function bringBack(
  drive: StateDrive,
  state: FileState,
  event: string,
): Promise<Outcome> {
  const [folder, file] = parted(state.path);
  const back = ({ id }: FileEntry) => id === state.id;
  const last = await before(drive, state.id);
  if (isOutcome(last)) return last;
  // An earlier press, whose answer was lost.
  if (last === null || last.operation === "delete") {
    try {
      await drive.reverse(event);
      return DONE;
    } catch (error: unknown) {
      logSaved("a2ui.saved_back", error);
      const why = refused(error);
      if (why !== null && why !== "behind") return not(why);
      // Another press, or another device, may have brought it back meanwhile.
      const now = await lookedUp(drive, state.id);
      const done = now !== null && now.operation !== "delete";
      if (why === "behind" && !done) {
        const named = (there: readonly FileEntry[]) =>
          there.some((one) => !back(one) && fold(one.name) === fold(file));
        await follows(drive, folder, named);
        if (named(await here(drive, folder))) return not("taken");
        if (now !== null) return not("refused");
      }
      if (!done && !(await here(drive, folder)).some(back)) return { kind: "unknown" };
    }
  }
  await follows(drive, folder, (there) => there.some(back));
  return DONE;
}

/** Whether a removed state's bytes are off the disk, or go a little later. */
export type KeptOutcome =
  | { readonly kind: "done"; readonly later: boolean }
  | { readonly kind: "not"; readonly error: unknown }
  | { readonly kind: "unknown" };

/**
 * Removes a kept state, or a panel that could neither be drawn nor kept, from this device; nothing brings it
 * back. One that is gone already is removed.
 */
export async function removeKept(
  which: { readonly kept_id: string } | { readonly surface_id: string },
): Promise<KeptOutcome> {
  try {
    const { erasure_pending: pending } = await a2uiCall("a2ui.kept_remove", which);
    return { kind: "done", later: pending === true };
  } catch (error: unknown) {
    logSaved("a2ui.kept_remove", error);
    try {
      const { kept, left } = await a2uiCall("a2ui.kept_list", {});
      const there =
        "kept_id" in which
          ? kept.some(({ kept_id: id }) => id === which.kept_id)
          : left.some(({ surface_id: id }) => id === which.surface_id);
      return there ? { kind: "not", error } : { kind: "done", later: false };
    } catch (unseen: unknown) {
      logSaved("a2ui.kept_list", unseen);
      return { kind: "unknown" };
    }
  }
}

// ── In words ────────────────────────────────────────────────────────────────────────────────────

export type Act = "rename" | "remove" | "back";

const DID: Record<Act, string> = { rename: "renamed", remove: "deleted", back: "brought back" };

/** Why, where it takes a sentence of its own. That nothing was done is certain with each of them. */
const WHY: Record<Exclude<WhyNot, "taken" | "bad_name" | "gone" | "changed">, string> = {
  offline: "The drive cannot be reached right now.",
  not_ready: "keeper cannot tell yet how this file stands on the drive.",
  unread: "keeper could not read this drive.",
  behind: "The drive has something newer than this device.",
  forbidden: "The drive does not let you do this.",
  not_held: "The drive is not on this device any more.",
  outdated: "keeper’s service is older than this window. Restart keeper.",
  refused: "The drive refused it.",
};

/**
 * Why `act` was not done, or that nobody knows. `state`: what it is called where its row does not say it, in keeper's
 * bar or over the window.
 */
export function outcomeSentence(
  act: Act,
  outcome: Exclude<Outcome, { kind: "done" }>,
  state?: string,
): string {
  const did = DID[act];
  const which = state ?? "this state";
  if (outcome.kind === "unknown") {
    return `keeper got no clear answer, so it does not know whether ${which} was ${did}.`;
  }
  const not = state === undefined ? null : `${state} was not ${did}.`;
  switch (outcome.why) {
    case "taken":
      if (act === "back") {
        return `Another file has the name of ${which} now, so it cannot come back.`;
      }
      return not ? `${not} That name is taken.` : "This name is taken. Give it another one.";
    case "bad_name":
      return not
        ? `${not} The drive does not take that name.`
        : "The drive does not take this name. Give it another one.";
    case "gone":
      return `${state ?? "This state"} is not there any more. Somebody moved or removed it.`;
    case "changed":
      return `Somebody changed ${which} meanwhile. Nothing was ${did}.`;
    default: {
      const again = ["behind", "not_ready"].includes(outcome.why) ? " Try again in a moment." : "";
      return not
        ? `${not} ${WHY[outcome.why]}${again}`
        : `${WHY[outcome.why]} Nothing was ${did}.${again}`;
    }
  }
}
