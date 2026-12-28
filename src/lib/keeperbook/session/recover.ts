/**
 * A page as it is with everything this device kept of it (KB/AD-9, KB/AD-11): the drive's file, the pages the
 * journals stood on where the file may lack something of them, and the unsent acts done again on that.
 */
import {
  type Erased,
  erasedBetween,
  replay,
  together,
  without,
  withoutErased,
  withoutMoved,
} from "../acts";
import { wasGiven } from "./journal";
import type { Handed, JournalAct, JournalHead, KeptJournal, Stand } from "./journal-store";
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

/**
 * The journals without what the file is known to have had: bytes given to the drive that stand in its history. Done again,
 * those acts would bring back what somebody took out of the file since. `null` while nobody can say whether words came.
 */
export async function unlanded<T extends KeptJournal>(
  files: PageFiles,
  entryId: string,
  kept: readonly T[],
): Promise<T[] | null> {
  const named = kept.flatMap(({ head }) => head.handed.flatMap((one) => contentOf(one) ?? []));
  const landed = await files.had(entryId, named);
  if (landed === null)
    return kept.some(({ head, acts }) => givesWords(head, acts)) ? null : [...kept];
  if (landed.size === 0) return [...kept];
  return kept.map((one) => {
    const there = one.head.handed.filter((given) => landed.has(contentOf(given) ?? ""));
    const left = ({ g }: { g: number }) => !there.some((given) => g > given.since && g <= given.g);
    const handed = one.head.handed.filter((given) => !there.includes(given));
    return { ...one, head: { ...one.head, handed }, acts: one.acts.filter(left) };
  });
}

/**
 * Whether bytes that are out hold words typed into a box. A stroke or a picture is known by its id wherever it is met; of
 * words only the file's history can say that they came, when others wrote on in them.
 */
export const givesWords = (
  { handed }: Pick<JournalHead, "handed">,
  acts: readonly Pick<JournalAct, "g" | "act">[],
): boolean =>
  acts.some(
    ({ g, act }) =>
      handed.some((given) => g > given.since && g <= given.g) &&
      act.elements.some(
        ({ before, after }) => before !== null && after?.line.startsWith("<div") === true,
      ),
  );

/** What the drive calls bytes that were given to it; `null` where neither it nor this device said. */
export const contentOf = ({ contentId, digest }: Handed): string | null =>
  contentId ?? digest ?? null;

/** `null` where neither the drive nor this device has anything of the page. */
export function recovered(
  file: FileText | null,
  kept: readonly KeptJournal[],
  /** What the file lost since the versions the kept pages stood on ({@link goneSince}). */
  gone: Erased = {},
  /** In place of the file as it is: the page of a window that is open, with what that has beside the file. */
  open: Recovered | null = null,
): Recovered | null {
  let now: Recovered | null =
    open ??
    (file === null ? null : { text: file.text, revision: file.revision, ahead: false, erased: {} });
  // What any of the windows saw going does not come back out of the page another one had.
  const erased: Erased = Object.assign(
    { ...gone, ...open?.erased },
    ...kept.map(({ head, text }) => ({ ...text?.erased, ...head.erased })),
  );
  const used = new Set<KeptJournal>();
  for (const one of kept) {
    const { text: page } = one;
    if (page === null) continue;
    const stand = { ...page, text: without(page.text, erased) };
    if (now === null) {
      used.add(one);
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
    let baseText = now.text;
    if (!holdsFile && one.acts.length > 0) {
      const standActs = one.acts.map(({ g, act }) =>
        withoutErased(act, { ...(g <= one.head.within ? one.text?.erased : {}), ...erased }),
      );
      // Strip loose letters for boxes that `stand.text` will copy onto `now.text`, before `together` adds them.
      baseText = withoutMoved(now.text, standActs, {
        isThere: (index) =>
          one.acts[index].g > one.head.within ||
          !standActs[index].elements.some(
            ({ before, after, id }) =>
              before === null && after !== null && stand.text.includes(`id="${id}`),
          ),
      });
    }
    const text: string = holdsFile ? stand.text : together(baseText, stand.text, erased);
    used.add(one);
    now = { text, revision: now.revision, ahead: true, erased };
  }
  if (now === null) return null;
  /** The journals whose kept page is in the text: with it the acts that page held. */
  const again = (under: string, held: ReadonlySet<KeptJournal>): string =>
    kept.reduce((text, one) => {
      const { head, acts } = one;
      return replay(
        text,
        // The kept page was written with its first acts done: what was gone from it by then went after them.
        acts.map(({ g, act }) =>
          withoutErased(act, { ...(g <= head.within ? one.text?.erased : {}), ...head.erased }),
        ),
        {
          mayBeThere: (index) => wasGiven(head, acts[index].g),
          isThere: (index) => held.has(one) && acts[index].g <= head.within,
          writer: (index) => acts[index].by,
        },
      );
    }, under);
  const text = again(now.text, used);
  // The file and the unsent acts are all there is: it is not ahead of anything.
  const ahead = now.ahead && (file === null || again(file.text, new Set()) !== text);
  return { ...now, text, ahead };
}
