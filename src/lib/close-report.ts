/**
 * What this page tells keeper of the work it holds, for as long as the page is there
 * (`keeper/src/close_work.rs`): the counts of `close-edits.ts`, and the texts of `kept-texts.ts`.
 *
 * One report is under way at a time, so none overtakes another. A file that joins or leaves is told at
 * once; words are told after a pause in the typing, and while it goes on without one every
 * {@link WORDS_AT_LEAST_MS}. What the disk does not take is said to the person and tried again.
 *
 * No answer is waited for longer than {@link ANSWERED_WITHIN_MS}: one that never comes holds up nothing
 * that is typed after it. What it was asked with is sent again, by the same id and version, which Rust
 * takes twice as it takes it once.
 */
import { toast } from "sonner";
import { editCounts, followEdits } from "@/lib/close-edits";
import { draftsWritten, writeAllNow } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import {
  journeyClose,
  windowClaimText,
  windowEditsLook,
  windowEditsOpen,
  windowEditsTold,
  windowReportEdits,
  windowUnclaimText,
} from "@/lib/ipc/client";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import type { OpenedEditsVm } from "@/lib/ipc/gen/OpenedEditsVm";
import {
  heard,
  keptTextsStore,
  lookAtTexts,
  setOffers,
  type Turn,
  turnNow,
  untold,
} from "@/lib/kept-texts";

export const WORDS_AFTER_MS = 400;
export const WORDS_AT_LEAST_MS = 1_500;
export const ANSWERED_WITHIN_MS = 5_000;
const AGAIN_MS = 250;
const AGAIN_LATER_MS = 5_000;
/** How long the last turn has to write what waits, before its editors go down. */
const WRITTEN_WITHIN_MS = 1_500;
const KEPT_TOAST = "kept-text";
const UNREAD_TOAST = "kept-text-unread";
const STRANGERS_TOAST = "kept-text-strangers";

/** What a page holds, in one turn: another turn's counts are other ones, whatever they are. */
type Counts = ReturnType<typeof editCounts> & { turn: Turn };
const countsNow = (): Counts => ({ ...editCounts(), turn: turnNow() });
const same = (a: Counts | null, b: Counts) =>
  a !== null &&
  a.turn === b.turn &&
  a.files === b.files &&
  a.drafts === b.drafts &&
  a.kinds.join() === b.kinds.join();

/** `answer`, or a failure once it is not there in time. */
function inTime<T>(answer: Promise<T>): Promise<T> {
  let late: ReturnType<typeof setTimeout>;
  const over = new Promise<never>((_, fail) => {
    late = setTimeout(
      () =>
        fail({
          message:
            "keeper cannot keep your unsaved text on this computer: the disk does not answer. Save the file, or copy your text.",
        }),
      ANSWERED_WITHIN_MS,
    );
  });
  return Promise.race([answer, over]).finally(() => clearTimeout(late));
}

export interface CloseReport {
  /** Everything there is to tell, told: settles once Rust has it, or could not take it. */
  tell(): Promise<void>;
  /** The offered text, for this window alone from now on; `null` where another one has it, or it is not as it was offered. */
  claim(offer: KeptTextVm, turn: Turn): Promise<KeptTextVm | null>;
  /** It is of no use here after all, and is offered again. */
  unclaim(text: KeptTextVm, turn: Turn): Promise<void>;
  stop(): void;
}

export function startCloseReport(): CloseReport {
  let stopped = false;
  let seq = 0;
  let last: Counts | null = null;
  let failures = 0;
  let running: Promise<void> | null = null;
  let more = false;
  let pause: ReturnType<typeof setTimeout> | undefined;
  let latest: ReturnType<typeof setTimeout> | undefined;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let again: ReturnType<typeof setTimeout> | undefined;

  /** This page's number with Rust; `null` until it is known. What waits on the disk is another question. */
  let page: number | null = null;
  let opening: Promise<number> | null = null;
  const number = (): Promise<number> => {
    if (page !== null) return Promise.resolve(page);
    opening ??= (async () => {
      const asked = nextAnswer();
      try {
        const opens = windowEditsOpen((said) => {
          word(said).catch(logFailure("closeReport.word"));
        });
        const answer = await inTime(opens).catch((error: unknown) => {
          // The newest number Rust gave is the one it knows this page by, also where it comes late. What
          // it said of the turn may be over by then, and is asked for anew.
          opens.then((late) => {
            numbered(late);
            return look();
          }, logFailure("closeReport.open"));
          throw error;
        });
        numbered(answer);
        take(answer, asked);
        return page ?? answer.page;
      } finally {
        // One that failed is not remembered: whoever needs the number next asks again.
        opening = null;
      }
    })();
    return opening;
  };

  const numbered = ({ page: given }: { page: number }) => {
    if (page !== null && given <= page) return;
    page = given;
    // This number has said nothing yet, whatever was told under another.
    last = null;
  };

  /** Answers may overtake each other. The one asked for last is how things are. */
  let answers = 0;
  const nextAnswer = () => {
    answers += 1;
    return answers;
  };
  const take = (answer: OpenedEditsVm, asked: number) => {
    // Turns only grow: one of an earlier turn was on its way when the next began.
    if (stopped || asked !== answers || answer.turn < turnNow()) return;
    setOffers(answer);
    if (answer.strangers) strangers();
    else toast.dismiss(STRANGERS_TOAST);
    clearTimeout(again);
    if (answer.unread === null) {
      toast.dismiss(UNREAD_TOAST);
      return;
    }
    toast.error(answer.unread, { id: UNREAD_TOAST, duration: Number.POSITIVE_INFINITY });
    lookLater();
  };
  const lookLater = (after = AGAIN_LATER_MS) => {
    clearTimeout(again);
    if (!stopped) again = setTimeout(look, after);
  };
  /** Ask what waits here; asked again until it is answered. */
  const look = async () => {
    try {
      const of = await number();
      const asked = nextAnswer();
      const answer = await inTime(windowEditsLook(of));
      await turnTo(answer.turn);
      take(answer, asked);
    } catch (error) {
      logFailure("closeReport.look")(error);
      lookLater();
    }
    await tell().catch(logFailure("closeReport.tell"));
  };

  /**
   * It is `turn` now. The last one's editors go down whatever becomes of any answer: whose turn it is, is
   * known. What they still wait to write is written before, and told as their own turn's: a disk that hangs
   * holds them no longer than this.
   */
  const turnTo = async (turn: Turn) => {
    const { turn: before } = keptTextsStore.getState();
    if (before === null || turn <= before) return;
    await Promise.race([
      Promise.allSettled([writeAllNow().then(draftsWritten), tell()]).then(tell),
      new Promise((done) => setTimeout(done, WRITTEN_WITHIN_MS)),
    ]).catch(logFailure("closeReport.turn"));
    if (stopped || turn <= turnNow()) return;
    setOffers({ turn, texts: [] });
  };

  const word = async (said: EditsWordVm) => {
    if (stopped) return;
    if (said.kind === "look") {
      await turnTo(said.turn);
      return await look();
    }
    numbered(said);
    // Every write is waited for, and none hangs on another: keeper ends once this page has said that it is
    // done. Whether all of it was written Rust hears too, and a person who quits is asked where not.
    const [drafts] = await Promise.allSettled([writeAllNow().then(draftsWritten), tell()]);
    // A note that takes no words has them kept by now, and that is to be told.
    await tell().catch(logFailure("closeReport.tell"));
    const all = drafts.status === "fulfilled" && drafts.value && untold().length === 0;
    await windowEditsTold(said.page, said.token, all);
  };

  /** What was not taken is told once more: soon, and then now and again. */
  const tellAgain = () => {
    failures += 1;
    clearTimeout(retry);
    if (!stopped) retry = setTimeout(tellSoon, failures === 1 ? AGAIN_MS : AGAIN_LATER_MS);
  };

  const one = async (page: number) => {
    lookAtTexts();
    const counts = countsNow();
    const { turn } = counts;
    const told = untold();
    if (!same(last, counts) && !told.some((of) => of.turn === turn)) {
      told.push({ turn, texts: [], ended: [], refused: [], loose: [] });
    }
    // Whoever is here now first, and what is refused of one turn holds up no other's.
    told.sort((a, b) => Number(b.turn === turn) - Number(a.turn === turn));
    let isAll = true;
    for (const of of told) {
      seq += 1;
      // Rust goes by the counts of the present turn alone.
      const report = { page, seq, ...counts, ...of };
      const anything = of.texts.length + of.ended.length + of.refused.length > 0;
      try {
        await inTime(windowReportEdits(report));
      } catch (error) {
        logFailure("closeReport.report")(error);
        if (anything) notKept(error);
        isAll = false;
        continue;
      }
      if (of.turn === turn) last = counts;
      heard(of);
      // They may be of whoever is here again, and are to be offered as they are now.
      if (of.turn !== turn && of.texts.length > 0) lookLater(0);
    }
    if (!isAll) return tellAgain();
    failures = 0;
    if (told.length > 0 && keptTextsStore.getState().failure !== null) {
      keptTextsStore.setState({ failure: null });
      toast.dismiss(KEPT_TOAST);
    }
  };

  const tell = (): Promise<void> => {
    clearTimeout(pause);
    clearTimeout(latest);
    clearTimeout(retry);
    latest = undefined;
    more = true;
    running ??= (async () => {
      try {
        while (more && !stopped) {
          more = false;
          await one(await number());
        }
      } catch (error) {
        // Not even a number yet: what there is to tell waits here, and is tried again.
        tellAgain();
        throw error;
      } finally {
        running = null;
      }
    })();
    return running;
  };
  const tellSoon = () => {
    tell().catch(logFailure("closeReport.tell"));
  };

  // The first report also where there is nothing: until it comes the window is unknown.
  tellSoon();

  // A single render may move text from one place to another. Never send the
  // transient zero between its two layout effects.
  let scheduled = false;
  const unfollow = followEdits(() => {
    if (scheduled) return;
    scheduled = true;
    queueMicrotask(() => {
      scheduled = false;
      if (stopped) return;
      const changed = lookAtTexts();
      if (changed === "files" || !same(last, countsNow())) {
        tellSoon();
        return;
      }
      if (changed === "nothing") return;
      clearTimeout(pause);
      pause = setTimeout(tellSoon, WORDS_AFTER_MS);
      latest ??= setTimeout(tellSoon, WORDS_AT_LEAST_MS);
    });
  });

  return {
    tell,
    claim: async ({ id, version }, turn) => {
      // It may be one of this page's own that Rust has not heard of yet.
      if (untold().length > 0) await inTime(tell()).catch(logFailure("closeReport.tell"));
      return await inTime(windowClaimText(await number(), turn, id, version));
    },
    unclaim: async ({ id }, turn) => await windowUnclaimText(await number(), turn, id),
    stop: () => {
      stopped = true;
      for (const timer of [pause, latest, retry, again]) clearTimeout(timer);
      unfollow();
    },
  };
}

/** While there is a disk that takes nothing, the person can still save, or copy the text. */
function notKept(error: unknown) {
  const said = typeof error === "object" && error !== null && "message" in error && error.message;
  const failure = typeof said === "string" ? said : "keeper cannot keep your unsaved text.";
  if (keptTextsStore.getState().failure === failure) return;
  keptTextsStore.setState({ failure });
  toast.error(failure, { id: KEPT_TOAST, duration: Number.POSITIVE_INFINITY });
}

/** Whoever wrote it may be the one who reads this, and is told how to come to it: nothing more is known. */
function strangers() {
  toast.info(
    "This computer keeps an unsaved text, and keeper does not know whose it is. It is offered while nobody is signed in to the agents server.",
    { id: STRANGERS_TOAST, duration: 20_000 },
  );
}

let here: CloseReport | null = null;
let users = 0;

/** The one report of this page, for as long as anybody uses it. */
export function shareCloseReport(): () => void {
  users += 1;
  here ??= startCloseReport();
  return () => {
    users -= 1;
    // A strict render mounts twice in one turn: that is one page still.
    queueMicrotask(() => {
      if (users > 0) return;
      here?.stop();
      here = null;
    });
  };
}

/** {@link CloseReport.claim}, before an editor changes. */
export async function claimText(offer: KeptTextVm, turn: Turn): Promise<KeptTextVm | null> {
  return here === null ? null : await here.claim(offer, turn);
}

/** {@link CloseReport.unclaim}. */
export async function unclaimText(text: KeptTextVm, turn: Turn): Promise<void> {
  await here?.unclaim(text, turn);
}

/** Tell everything now, before this window goes; a Rust that does not answer holds it no longer than `within`. */
export async function tellBeforeClosing(within = 2_000): Promise<void> {
  if (here === null) return;
  await Promise.race([
    here.tell().catch(logFailure("closeReport.closing")),
    new Promise((done) => setTimeout(done, within)),
  ]);
}

/** What was discarded here is said before the window goes: the disk keeps what nobody speaks of. */
export async function closeThisWindow(): Promise<void> {
  await tellBeforeClosing();
  await journeyClose();
}
