/**
 * What a row of the list of saved states does (D-125): another name, removal, and the way back. Each is told
 * once and only as far as it is known; the list is read again after it, whatever came of it.
 */
import { coreClient } from "@/lib/core";
import { A2UI_TYPED_OWNER_CHANGED_REASON, isA2uiCallError } from "@/lib/ipc/a2ui-call-error";
import { type Owner, ownerNow, principalNow } from "@/lib/keeperbook/session/principal";
import { oweNode } from "@/lib/stores/a2ui/nodes-owed";
import { nodeChanged, panelFollows } from "@/lib/stores/a2ui/panel-nodes";
import type { FileState } from "@/lib/stores/a2ui/saved-files";
import { apart, nameSafe, readFileName } from "@/lib/stores/a2ui/saved-names";
import { whoseNow } from "@/lib/stores/a2ui/saved-places";
import { logSaved, whyNot } from "@/lib/stores/a2ui/saved-states";
import {
  type Act,
  bringBack,
  type Outcome,
  outcomeSentence,
  removeKept,
  removeState,
  renamedFile,
  renameState,
  stateDrive,
  whyNotNow,
} from "@/lib/stores/a2ui/state-acts";
import type { Gate, HELD } from "./gate";
import type { Say } from "./notice-line";
import { forgetSaved } from "./open-bars";
import { rowKey, type SavedRow } from "./use-panel-states";

/**
 * What a row shows of the end of its act: why it was not done, that it has to be asked first after all, or nothing
 * more (`null`). `HELD`: another act runs, and nothing was begun.
 */
export type RowEnd = null | Refused | "ask" | typeof HELD;

export interface Refused {
  readonly why: string;
  /** The same where the row does not stand there any more to say it: it names the state. */
  readonly late: string;
}

export interface RowActs {
  readonly busy: boolean;
  rename(row: FileState, name: string): Promise<RowEnd>;
  /** `next` gets the focus once `row` is gone. `asked`: the person said yes to what is lost by it. */
  remove(row: SavedRow, next: string | null, asked: boolean): Promise<RowEnd>;
}

/** A name within keeper's own sentence. */
export const quoted = (name: string): string => `“${apart(name)}”`;

/** How long the end of an act waits for the graph's word on its node; after that the edit goes on by itself. */
const NODE_MS = 1_500;

/** Changes the node of `row` with its file: whether the graph said no in that time. */
async function nodeRefused(
  row: FileState,
  to: Parameters<typeof nodeChanged>[3],
  owner: Owner,
): Promise<boolean> {
  if (owner.principal === null || !owner.still() || !row.place.hasGraph) return false;
  if (row.node !== null && row.node.lifecycle !== "active") return false;
  if (to !== "gone" && row.node?.title === to.title.trim()) return false;
  const folder = row.path.slice(0, row.path.lastIndexOf("/"));
  const changed = nodeChanged(
    coreClient(),
    row.place,
    row.node?.id ?? null,
    to,
    { folder, entryId: row.id },
    owner,
  );
  const late = new Promise<boolean>((resolve) => setTimeout(() => resolve(true), NODE_MS));
  const ok = await Promise.race([changed, late]);
  return owner.still() && !ok;
}

const LATER = " Its last traces leave the disk a little later.";
const NOT_YOURS = "keeper could not delete it under the present sign-in.";

/** What became of `what`, a kept state or a panel that could not be kept. */
export function keptSentence(
  what: string,
  outcome: Awaited<ReturnType<typeof removeKept>>,
): { readonly done: string } | Refused {
  if (outcome.kind === "done") {
    return { done: `${what} is deleted from this device.${outcome.later ? LATER : ""}` };
  }
  if (outcome.kind === "unknown") {
    const heard = (which: string) =>
      `keeper did not hear whether ${which} was deleted. Look at the list again.`;
    return { why: heard("it"), late: heard(what) };
  }
  // Not for the account in use to delete, or that changed just now: which of the two, nobody is told.
  const { error } = outcome;
  const yours = !isA2uiCallError(error) || error.reason !== A2UI_TYPED_OWNER_CHANGED_REASON;
  const why = yours ? whyNot(error, "keeper could not delete it.") : NOT_YOURS;
  return { why: `${why} Nothing was deleted.`, late: `${what} was not deleted. ${why}` };
}

/** That a deletion nobody was asked about was not made, where the question for it has no row to stand at. */
export const askedFirst = (row: FileState): string =>
  `${quoted(row.name)} was not deleted: keeper asks first now, for others may read ${row.place.label}.`;

export function rowActs({
  gate,
  reload,
  say,
  goTo,
  hide,
  renamed,
}: {
  gate: Gate;
  reload: () => Promise<unknown>;
  say: Say;
  /** Gives the focus to the row of that key, once the list is drawn; `lost`: only where it is nowhere. */
  goTo: (key: string | null, lost?: "lost") => void;
  /** Takes a row out of the list before that is read again; `false`: it may be seen. */
  hide: (key: string, gone: boolean) => void;
  /** `row` has another name by now, which the list does not know until it is read again. */
  renamed: (row: SavedRow) => void;
}): RowActs {
  /** Reads the list again, after the sentence and out of the gate: neither waits for an answer that may not come. */
  const follow = (key?: string) =>
    void reload().then(() => {
      if (key !== undefined) goTo(key, "lost");
    });
  /** The panel's page and, for what is `back`, its node; then the list is read again. */
  const pageToo = (row: FileState, owner: Owner, back: readonly string[] = []) => {
    if (owner.principal === null || !owner.still()) return;
    const folder = row.path.slice(0, row.path.lastIndexOf("/"));
    void panelFollows(coreClient(), row.place, folder, back, undefined, owner).then(() =>
      owner.still() ? reload() : undefined,
    );
  };
  const driveOf = ({ place }: FileState) => stateDrive(coreClient(), place);

  /** Where the row is not what it was, or may not be, the list is read and the notice says why; else the row does. */
  const undone = async (
    act: Act,
    row: FileState,
    outcome: Exclude<Outcome, { kind: "done" }>,
  ): Promise<RowEnd> => {
    const stands = outcome.kind === "not" && !["gone", "changed", "behind"].includes(outcome.why);
    const late = outcomeSentence(act, outcome, quoted(row.name));
    if (stands) return { why: outcomeSentence(act, outcome), late };
    say({ text: late });
    goTo(rowKey(row));
    follow(rowKey(row));
    return null;
  };

  /** What `Undo` does; the notice runs it, in the gate as everything else. */
  const back = async (row: FileState, event: string, by: string | null): Promise<void> => {
    if (principalNow() !== by) return;
    const owner = ownerNow();
    // Never owe/ask for a node on Undo when the state was merged or had no node inside an archived folder.
    const revives =
      row.place.hasGraph &&
      row.node?.lifecycle !== "merged" &&
      (!row.folderArchived || row.node !== null);
    const outcome = await bringBack(driveOf(row), row, event);
    if (outcome.kind === "done" && revives) {
      oweNode(row.id, [], { principal: owner.principal, revive: true });
    }
    if (!owner.still()) return;
    // Where nobody can say whether it is back, the list shows what is read.
    if (outcome.kind !== "not") hide(rowKey(row), false);
    if (outcome.kind === "done") {
      follow(rowKey(row));
      pageToo(row, owner, revives ? [row.id] : []);
      say({ text: `${quoted(row.name)} is back on ${row.place.label}.` });
      return;
    }
    follow(rowKey(row));
    // It may do another time: with a connection, or once that other file has another name.
    const again =
      outcome.kind === "unknown" ||
      ["offline", "not_ready", "unread", "behind", "taken"].includes(outcome.why);
    say({
      text: outcomeSentence("back", outcome, quoted(row.name)),
      ...(again && { undo: () => back(row, event, by), undoLabel: "Undo" }),
    });
  };

  /** Whether a file that nobody was asked about may go at once: only from a drive that is the person's alone now. */
  const goesAtOnce = async (row: FileState, owner: Owner): Promise<RowEnd | "yes"> => {
    const whose = await whoseNow(coreClient(), row.place).catch((error: unknown) => {
      logSaved("a2ui.saved_places", error);
      return "unknown" as const;
    });
    if (!owner.still()) return null;
    if (whose === "own") return "yes";
    if (whose === "unknown") {
      // Without a connection there is nothing to ask about.
      const not = await whyNotNow(driveOf(row), row);
      if (!owner.still()) return null;
      if (not !== null) return undone("remove", row, not);
    }
    return "ask";
  };

  return {
    busy: gate.busy,
    rename: (row, name) =>
      gate.alone(async () => {
        const owner = ownerNow();
        if (nameSafe(name) === nameSafe(row.name)) {
          goTo(rowKey(row));
          return null;
        }
        const outcome = await renameState(driveOf(row), row, name);
        if (!owner.still()) return null;
        if (outcome.kind !== "done") return undone("rename", row, outcome);
        // As the file has it: a long name is cut.
        const file = renamedFile(row.path.slice(row.path.lastIndexOf("/") + 1), name);
        const { name: next } = readFileName(file);
        const refused = await nodeRefused(row, { title: next }, owner);
        if (!owner.still()) return null;
        const old = refused ? " The graph still has its old name." : "";
        say({ text: `${quoted(row.name)} is now called ${quoted(next)}.${old}` });
        pageToo(row, owner);
        renamed(row);
        goTo(rowKey(row));
        follow(rowKey(row));
        return null;
      }),
    remove: (row, next, asked) =>
      gate.alone(async () => {
        const owner = ownerNow();
        if (row.from === "device") {
          const told = keptSentence(quoted(row.name), await removeKept({ kept_id: row.id }));
          if (!owner.still()) return null;
          follow();
          if (!("done" in told)) return told;
          forgetSaved(row.id);
          say({ text: told.done });
          hide(rowKey(row), true);
          goTo(next);
          return null;
        }
        const go = asked ? "yes" : await goesAtOnce(row, owner);
        if (!owner.still()) return null;
        if (go !== "yes") return go;
        const outcome = await removeState(driveOf(row), row);
        if (!owner.still()) return null;
        if (outcome.kind !== "done") return undone("remove", row, outcome);
        const { event } = outcome;
        const refused = await nodeRefused(row, "gone", owner);
        if (!owner.still()) return null;
        const still = refused ? " The graph still shows it." : "";
        pageToo(row, owner);
        const by = owner.principal;
        say({
          text: `${quoted(row.name)} is deleted from ${row.place.label}.${still}`,
          ...(event !== null && { undo: () => back(row, event, by), undoLabel: "Undo" }),
        });
        hide(rowKey(row), true);
        goTo(next);
        follow();
        return null;
      }),
  };
}
