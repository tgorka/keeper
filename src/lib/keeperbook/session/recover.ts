/**
 * A page as it is with everything this device kept of it (KB/AD-9, KB/AD-11): the drive's file, the pages the
 * journals stood on where the file may lack something of them, and the unsent acts done again on that.
 */
import { type Erased, erasedBetween, replay, together, without } from "../acts";
import { wasGiven } from "./journal";
import type { KeptJournal, Stand } from "./journal-store";
import { isLater, type PageFiles } from "./page-files";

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
  /** What was seen to go from it. */
  readonly erased: Erased;
}

/**
 * What was taken out of the file since the versions that pages which ran ahead of it stood on. Without it nobody can tell a
 * stroke that is not saved yet from one that was erased, and it stays.
 */
export async function goneSince(
  files: PageFiles,
  entryId: string,
  file: FileText,
  stands: readonly (Pick<Stand, "revision" | "ahead"> | null)[],
): Promise<Erased> {
  const from = new Set(
    stands.flatMap((stand) =>
      stand?.ahead === true && stand.revision !== null && isLater(file.revision, stand.revision)
        ? [stand.revision]
        : [],
    ),
  );
  const gone: Erased[] = [];
  for (const revision of from) {
    const was = await files.textAt(entryId, revision);
    if (was !== null) gone.push(erasedBetween(was, file.text));
  }
  return Object.assign({}, ...gone);
}

/** `null` where neither the drive nor this device has anything of the page. */
export function recovered(
  file: FileText | null,
  kept: readonly KeptJournal[],
  /** What the file lost since the versions the kept pages stood on ({@link goneSince}). */
  gone: Erased = {},
): Recovered | null {
  let now: Recovered | null =
    file === null ? null : { text: file.text, revision: file.revision, ahead: false, erased: {} };
  // What any of the windows saw going does not come back out of the page another one had.
  const erased: Erased = Object.assign(
    { ...gone },
    ...kept.map(({ head, text }) => ({ ...text?.erased, ...head.erased })),
  );
  for (const { text: page } of kept) {
    if (page === null) continue;
    const stand = { ...page, text: without(page.text, erased) };
    if (now === null) {
      now = { ...stand, erased };
      continue;
    }
    now = { ...now, erased };
    const movedOn: boolean =
      stand.revision !== null && now.revision !== null && isLater(now.revision, stand.revision);
    const fileIsOlder: boolean =
      stand.revision !== null && (now.revision === null || isLater(stand.revision, now.revision));
    // The page stood on this very file, or on one before it: all it had beside the acts is there.
    if (!stand.ahead && !fileIsOlder) continue;
    // Nothing was written to the file since, so what the page had is newer in all of it.
    const holdsFile: boolean = stand.revision !== null && !movedOn && !now.ahead;
    const text: string = holdsFile ? stand.text : together(now.text, stand.text, erased);
    now = { text, revision: now.revision, ahead: true, erased };
  }
  if (now === null) return null;
  const again = (under: string): string =>
    kept.reduce(
      (text, { head, acts }) =>
        replay(
          text,
          acts.map(({ act }) => act),
          {
            mayBeThere: (index) => acts[index].g <= head.within || wasGiven(head, acts[index].g),
            writer: (index) => acts[index].by,
          },
        ),
      under,
    );
  const text = again(now.text);
  // The file and the unsent acts are all there is: it is not ahead of anything.
  const ahead = now.ahead && (file === null || again(file.text) !== text);
  return { ...now, text, ahead };
}
