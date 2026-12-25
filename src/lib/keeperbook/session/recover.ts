/**
 * A page as it is with everything this device kept of it (KB/AD-9, KB/AD-11): the drive's file, the pages the
 * journals stood on where the file may lack something of them, and the unsent acts done again on that.
 */
import { replay, together } from "../acts";
import type { KeptJournal } from "./journal-store";
import { isLater } from "./page-files";

/** The drive's file as it was read. */
export interface FileText {
  readonly revision: string;
  readonly contentId: string | null;
  readonly text: string;
}

export interface Recovered {
  readonly text: string;
  /** The version of the file that is in it. */
  readonly revision: string | null;
  /** It holds more than that version beside the unsent acts: nobody deleted what the file lacks. */
  readonly ahead: boolean;
}

/** `null` where neither the drive nor this device has anything of the page. */
export function recovered(file: FileText | null, kept: readonly KeptJournal[]): Recovered | null {
  let now: Recovered | null =
    file === null ? null : { text: file.text, revision: file.revision, ahead: false };
  for (const { text: stand } of kept) {
    if (stand === null) continue;
    if (now === null) {
      now = stand;
      continue;
    }
    const movedOn: boolean =
      stand.revision !== null && now.revision !== null && isLater(now.revision, stand.revision);
    const fileIsOlder: boolean =
      stand.revision !== null && (now.revision === null || isLater(stand.revision, now.revision));
    // The page stood on this very file, or on one before it: all it had beside the acts is there.
    if (!stand.ahead && !fileIsOlder) continue;
    // Nothing was written to the file since, so what the page had is newer in all of it.
    const holdsFile: boolean = stand.revision !== null && !movedOn && !now.ahead;
    const text: string = holdsFile ? stand.text : together(now.text, stand.text);
    now = { text, revision: now.revision, ahead: true };
  }
  if (now === null) return null;
  let { text } = now;
  for (const { head, text: stand, acts } of kept) {
    const given = head.handed.reduce((most, one) => Math.max(most, one.g), 0);
    const mayBeThere = (index: number) => stand?.ahead !== false || acts[index].g <= given;
    text = replay(
      text,
      acts.map(({ act }) => act),
      { mayBeThere },
    );
  }
  return { ...now, text };
}
