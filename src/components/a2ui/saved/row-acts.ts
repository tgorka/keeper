/**
 * What a row of the list of saved states does (D-125): another name, removal, and the way back. Each is told
 * once and only as far as it is known; the list is read again after it, whatever came of it.
 */
import { coreClient } from "@/lib/core";
import { A2UI_TYPED_OWNER_CHANGED_REASON, isA2uiCallError } from "@/lib/ipc/a2ui-call-error";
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
export type RowEnd = null | { readonly why: string } | "ask" | typeof HELD;

export interface RowActs {
  readonly busy: boolean;
  rename(row: FileState, name: string): Promise<RowEnd>;
  /** `next` gets the focus once `row` is gone. `asked`: the person said yes to what is lost by it. */
  remove(row: SavedRow, next: string | null, asked: boolean): Promise<RowEnd>;
}

/** A name within keeper's own sentence. */
export const quoted = (name: string): string => `“${apart(name)}”`;

const LATER = " Its last traces leave the disk a little later.";
const NOT_YOURS = "keeper could not delete it under the present sign-in. Nothing was deleted.";
const NOBODY_KNOWS = "keeper did not hear whether it was deleted. Look at the list again.";

export function keptSentence(
  what: string,
  outcome: Awaited<ReturnType<typeof removeKept>>,
): { readonly done: string } | { readonly failed: string } {
  if (outcome.kind === "done") {
    return { done: `${what} is deleted from this device.${outcome.later ? LATER : ""}` };
  }
  if (outcome.kind === "unknown") return { failed: NOBODY_KNOWS };
  // Not for the account in use to delete, or that changed just now: which of the two, nobody is told.
  if (isA2uiCallError(outcome.error) && outcome.error.reason === A2UI_TYPED_OWNER_CHANGED_REASON) {
    return { failed: NOT_YOURS };
  }
  return { failed: whyNot(outcome.error, "keeper could not delete it.") };
}

export function rowActs({
  gate,
  reload,
  say,
  goTo,
}: {
  gate: Gate;
  reload: () => Promise<unknown>;
  say: Say;
  /** Gives the focus to the row of that key, once the list is drawn. */
  goTo: (key: string | null) => void;
}): RowActs {
  const driveOf = ({ place }: FileState) => stateDrive(coreClient(), place);

  /** Where the row is not what it was, or may not be, the list is read and the notice says why; else the row does. */
  const undone = async (
    act: Act,
    row: FileState,
    outcome: Exclude<Outcome, { kind: "done" }>,
  ): Promise<RowEnd> => {
    const stands = outcome.kind === "not" && !["gone", "changed", "behind"].includes(outcome.why);
    if (stands) return { why: outcomeSentence(act, outcome) };
    await reload();
    say({ text: outcomeSentence(act, outcome, quoted(row.name)) });
    goTo(rowKey(row));
    return null;
  };

  /** What `Undo` does; the notice runs it, in the gate as everything else. */
  const back = async (row: FileState, event: string): Promise<void> => {
    const outcome = await bringBack(driveOf(row), row, event);
    await reload();
    if (outcome.kind === "done") {
      say({ text: `${quoted(row.name)} is back on ${row.place.label}.` });
      goTo(rowKey(row));
      return;
    }
    // It may do another time: with a connection, or once that other file has another name.
    const again =
      outcome.kind === "unknown" ||
      ["offline", "not_ready", "unread", "behind", "taken"].includes(outcome.why);
    say({
      text: outcomeSentence("back", outcome, quoted(row.name)),
      ...(again && { undo: () => back(row, event), undoLabel: "Undo" }),
    });
  };

  /** Whether a file that nobody was asked about may go at once: only from a drive that is the person's alone now. */
  const goesAtOnce = async (row: FileState): Promise<RowEnd | "yes"> => {
    const whose = await whoseNow(coreClient(), row.place).catch((error: unknown) => {
      logSaved("a2ui.saved_places", error);
      return "unknown" as const;
    });
    if (whose === "own") return "yes";
    if (whose === "unknown") {
      // Without a connection there is nothing to ask about.
      const not = await whyNotNow(driveOf(row), row);
      if (not !== null) return undone("remove", row, not);
    }
    return "ask";
  };

  return {
    busy: gate.busy,
    rename: (row, name) =>
      gate.alone(async () => {
        if (nameSafe(name) === nameSafe(row.name)) {
          goTo(rowKey(row));
          return null;
        }
        const outcome = await renameState(driveOf(row), row, name);
        if (outcome.kind !== "done") return undone("rename", row, outcome);
        // As the file has it: a long name is cut.
        const file = renamedFile(row.path.slice(row.path.lastIndexOf("/") + 1), name);
        const { name: next } = readFileName(file);
        await reload();
        say({ text: `${quoted(row.name)} is now called ${quoted(next)}.` });
        goTo(rowKey(row));
        return null;
      }),
    remove: (row, next, asked) =>
      gate.alone(async () => {
        if (row.from === "device") {
          const told = keptSentence(quoted(row.name), await removeKept({ kept_id: row.id }));
          await reload();
          if ("failed" in told) return { why: told.failed };
          forgetSaved(row.id);
          say({ text: told.done });
          goTo(next);
          return null;
        }
        const go = asked ? "yes" : await goesAtOnce(row);
        if (go !== "yes") return go;
        const outcome = await removeState(driveOf(row), row);
        if (outcome.kind !== "done") return undone("remove", row, outcome);
        const { event } = outcome;
        await reload();
        say({
          text: `${quoted(row.name)} is deleted from ${row.place.label}.`,
          ...(event !== null && { undo: () => back(row, event), undoLabel: "Undo" }),
        });
        goTo(next);
        return null;
      }),
  };
}
