/**
 * What a row of the list of saved states does (D-125): another name, removal, and the way back. Each is told
 * once and only as far as it is known; the list is read again after it, whatever came of it.
 */
import { useState } from "react";
import { coreClient } from "@/lib/core";
import type { FileState } from "@/lib/stores/a2ui/saved-files";
import { apart, nameSafe, readFileName } from "@/lib/stores/a2ui/saved-names";
import { whyNot } from "@/lib/stores/a2ui/saved-states";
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
} from "@/lib/stores/a2ui/state-acts";
import type { Say } from "./notice-line";
import { forgetSaved } from "./open-bars";
import { rowKey, type SavedRow } from "./use-panel-states";

export interface RowActs {
  /** One at a time. */
  readonly busy: boolean;
  /** Both answer why it was not done, for the row to say; `null` where the row has nothing more to say. */
  rename(row: FileState, name: string): Promise<string | null>;
  /** `next` gets the focus once `row` is gone. */
  remove(row: SavedRow, next: string | null): Promise<string | null>;
}

/** A name within keeper's own sentence. */
export const quoted = (name: string): string => `“${apart(name)}”`;

const LATER = " Its last traces leave the disk a little later.";
const NOBODY_KNOWS = "keeper did not hear whether it was deleted. Look at the list again.";

export function keptSentence(
  what: string,
  outcome: Awaited<ReturnType<typeof removeKept>>,
): { readonly done: string } | { readonly failed: string } {
  if (outcome.kind === "done") {
    return { done: `${what} is deleted from this device.${outcome.later ? LATER : ""}` };
  }
  if (outcome.kind === "unknown") return { failed: NOBODY_KNOWS };
  return { failed: whyNot(outcome.error, "keeper could not delete it.") };
}

export function useRowActs({
  reload,
  say,
  goTo,
}: {
  reload: () => Promise<unknown>;
  say: Say;
  /** Gives the focus to the row of that key, once the list is drawn. */
  goTo: (key: string | null) => void;
}): RowActs {
  const [busy, setBusy] = useState(false);
  const alone = async (run: () => Promise<string | null>): Promise<string | null> => {
    if (busy) return null;
    setBusy(true);
    try {
      return await run();
    } finally {
      setBusy(false);
    }
  };
  const driveOf = ({ place }: FileState) => stateDrive(coreClient(), place);

  /** Where the row is not what it was, or may not be, the list is read and the notice says why; else the row does. */
  const undone = async (
    act: Act,
    row: FileState,
    outcome: Exclude<Outcome, { kind: "done" }>,
  ): Promise<string | null> => {
    const stands = outcome.kind === "not" && !["gone", "changed", "behind"].includes(outcome.why);
    if (stands) return outcomeSentence(act, outcome);
    await reload();
    say({ text: outcomeSentence(act, outcome, quoted(row.name)) });
    goTo(rowKey(row));
    return null;
  };

  const back = async (row: FileState, event: string): Promise<void> => {
    const outcome = await bringBack(driveOf(row), row, event);
    await reload();
    if (outcome.kind === "done") {
      say({ text: `${quoted(row.name)} is back on ${row.place.label}.` });
      goTo(rowKey(row));
      return;
    }
    const again =
      outcome.kind === "unknown" || outcome.why === "offline"
        ? { undo: () => back(row, event), undoLabel: "Undo" }
        : {};
    say({ text: outcomeSentence("back", outcome, quoted(row.name)), ...again });
  };

  return {
    busy,
    rename: (row, name) =>
      alone(async () => {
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
    remove: (row, next) =>
      alone(async () => {
        if (row.from === "device") {
          const told = keptSentence(quoted(row.name), await removeKept({ kept_id: row.id }));
          await reload();
          if ("failed" in told) return told.failed;
          forgetSaved(row.id);
          say({ text: told.done });
          goTo(next);
          return null;
        }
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
