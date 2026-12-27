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
import type { ClaimedTextVm } from "@/lib/ipc/gen/ClaimedTextVm";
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
  UNKNOWN,
  untold,
} from "@/lib/kept-texts";

export const WORDS_AFTER_MS = 400;
export const WORDS_AT_LEAST_MS = 1_500;
export const ANSWERED_WITHIN_MS = 5_000;
/** Bound for an immediate shutdown flush, inside Rust's 3 s `WRITTEN_WITHIN`. */
export const STOP_ANSWERED_WITHIN_MS = 2_000;
const AGAIN_MS = 250;
const AGAIN_LATER_MS = 5_000;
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
function inTime<T>(answer: Promise<T>, within = ANSWERED_WITHIN_MS): Promise<T> {
  let late: ReturnType<typeof setTimeout>;
  const over = new Promise<never>((_, fail) => {
    late = setTimeout(
      () =>
        fail({
          message:
            "keeper cannot keep your unsaved text on this computer: the disk does not answer. Save the file, or copy your text.",
        }),
      within,
    );
  });
  return Promise.race([answer, over]).finally(() => clearTimeout(late));
}

export interface CloseReport {
  /** Everything there is to tell, told: settles once Rust has it, or could not take it. */
  tell(): Promise<void>;
  /** Immediate, version-safe send of the current snapshot bypassing any stuck report. */
  flushNow(within?: number): Promise<void>;
  /** The offered text and its acquisition token, for this window alone from now on; `null` where another one has it, or it is not as it was offered. */
  claim(offer: KeptTextVm, turn: Turn): Promise<ClaimedTextVm | null>;
  /** It is of no use here after all, and is offered again if `claimToken` still owns the claim. */
  unclaim(text: KeptTextVm, turn: Turn, claimToken: number): Promise<void>;
  stop(): void;
}

export function startCloseReport(): CloseReport {
  let stopped = false;
  let seq = 0;
  let lastSeq = 0;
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
    const before = keptTextsStore.getState().turn;
    setOffers(answer);
    if (answer.strangers) strangers();
    else toast.dismiss(STRANGERS_TOAST);
    clearTimeout(again);
    if (answer.unread === null) {
      toast.dismiss(UNREAD_TOAST);
    } else {
      toast.error(answer.unread, { id: UNREAD_TOAST, duration: Number.POSITIVE_INFINITY });
      lookLater();
    }
    // Report counts for a new turn or fresh page number, without cancelling an active retry backoff.
    if ((before !== answer.turn || last === null) && failures === 0 && !same(last, countsNow())) {
      tellSoon();
    }
  };
  const lookLater = (after = AGAIN_LATER_MS) => {
    clearTimeout(again);
    if (!stopped) again = setTimeout(look, after);
  };
  /** Ask what waits here; asked again until it is answered. Independent of retry backoff. */
  const look = async () => {
    try {
      const of = await number();
      const asked = nextAnswer();
      const answer = await inTime(windowEditsLook(of));
      if (stopped || asked !== answers) return;
      if (turnTo(answer.turn)) {
        take(answer, answers);
      } else {
        take(answer, asked);
      }
    } catch (error) {
      logFailure("closeReport.look")(error);
      lookLater();
    }
  };

  /**
   * It is `turn` now. Conceal old recovery UI and tear down old editors synchronously before any
   * `await`, while snapshotting and flushing old-turn work in the background. Also invalidates
   * pending open/look replies from before this turn transition (including while initial open is pending)
   * and forces an `editors` bump so mounted pre-answer editors never leak words into the new turn.
   */
  const turnTo = (turn: Turn): boolean => {
    const { turn: before } = keptTextsStore.getState();
    if (before !== null && turn <= before) return false;
    if (before === null && turn <= UNKNOWN) return false;
    // Invalidate any pending open or earlier look reply.
    nextAnswer();
    // Kick off old-turn writers synchronously BEFORE bumping editors so each captures its snapshot.
    const flushing = writeAllNow().then(draftsWritten);
    // Synchronously switch turn, bump editors key, clear offers/drafts and run turnIsOver().
    setOffers({ turn, texts: [], resetEditors: true });
    // Flush old-turn untold work and new-turn counts in the background.
    tellSoon();
    void (async () => {
      try {
        await flushing;
      } catch (error) {
        logFailure("closeReport.turnFlush")(error);
      } finally {
        if (!stopped) tellSoon();
      }
    })();
    return true;
  };

  const word = async (said: EditsWordVm) => {
    if (stopped) return;
    if (said.kind === "look") {
      turnTo(said.turn);
      return await look();
    }
    numbered(said);
    // Bound the ENTIRE shutdown (writers + every turn's snapshot send) by ONE shared deadline
    // inside Rust's 3 s `WRITTEN_WITHIN`. Starting `writeAllNow()` first invokes every registered
    // writer synchronously up to its first `await`, so dirty notes and recording notes rescue
    // synchronously BEFORE `firstFlush` snapshots `untold()` — a hung save never blocks submission!
    const deadline = Date.now() + STOP_ANSWERED_WITHIN_MS;
    const remainingMs = () => Math.max(0, deadline - Date.now());
    const writing = writeAllNow().then(draftsWritten);
    const boundedWriting =
      remainingMs() <= 0
        ? Promise.resolve(false)
        : inTime(writing, remainingMs()).then(
            (ok) => ok,
            () => false,
          );
    const flushTexts = () =>
      sendSnapshotBy(said.page, deadline).catch((error) => {
        logFailure("closeReport.tell")(error);
        return false;
      });
    const [draftsOk, flushedBefore] = await Promise.all([boundedWriting, flushTexts()]);
    const flushedAfter =
      untold().length === 0
        ? flushedBefore
        : remainingMs() > 0
          ? (await flushTexts()) && flushedBefore
          : false;
    const all = draftsOk && flushedAfter && untold().length === 0;
    await windowEditsTold(said.page, said.token, all);
  };

  /** What was not taken is told once more: soon, and then now and again. */
  const tellAgain = () => {
    failures += 1;
    clearTimeout(retry);
    if (!stopped) retry = setTimeout(tellSoon, failures === 1 ? AGAIN_MS : AGAIN_LATER_MS);
  };

  const sendSnapshotBy = async (currentPage: number, deadline: number): Promise<boolean> => {
    lookAtTexts();
    const counts = countsNow();
    const { turn } = counts;
    const told = untold();
    if (!same(last, counts) && !told.some((of) => of.turn === turn)) {
      told.push({ turn, texts: [], ended: [], refused: [], loose: [] });
    }
    if (told.length === 0) return true;
    const remaining = deadline - Date.now();
    if (remaining <= 0) return false;
    // Dispatch every turn's snapshot in parallel under the single shared deadline so a hung reply
    // for the active turn never starves an earlier turn's flush during shutdown.
    told.sort((a, b) => Number(b.turn === turn) - Number(a.turn === turn));
    const settled = await Promise.allSettled(
      told.map(async (of) => {
        seq += 1;
        const mySeq = seq;
        // Rust goes by the counts of the present turn alone.
        const report = { page: currentPage, seq: mySeq, ...counts, ...of };
        const anything = of.texts.length + of.ended.length + of.refused.length > 0;
        try {
          await inTime(windowReportEdits(report), remaining);
        } catch (error) {
          logFailure("closeReport.report")(error);
          if (anything) notKept(error);
          return false;
        }
        if (of.turn === turn && mySeq >= lastSeq) {
          lastSeq = mySeq;
          last = counts;
        }
        heard(of);
        // They may be of whoever is here again, and are to be offered as they are now.
        if (of.turn !== turn && of.texts.length > 0) lookLater(0);
        return true;
      }),
    );
    const isAll = settled.every((result) => result.status === "fulfilled" && result.value);
    if (isAll && keptTextsStore.getState().failure !== null) {
      keptTextsStore.setState({ failure: null });
      toast.dismiss(KEPT_TOAST);
    }
    return isAll;
  };

  const one = async (currentPage: number) => {
    // Ordinary background reports give each turn its full timeout so one stuck turn cannot starve
    // another turn's report.
    lookAtTexts();
    const counts = countsNow();
    const { turn } = counts;
    const told = untold();
    if (!same(last, counts) && !told.some((of) => of.turn === turn)) {
      told.push({ turn, texts: [], ended: [], refused: [], loose: [] });
    }
    told.sort((a, b) => Number(b.turn === turn) - Number(a.turn === turn));
    let isAll = true;
    for (const of of told) {
      seq += 1;
      const mySeq = seq;
      const report = { page: currentPage, seq: mySeq, ...counts, ...of };
      const anything = of.texts.length + of.ended.length + of.refused.length > 0;
      try {
        await inTime(windowReportEdits(report), ANSWERED_WITHIN_MS);
      } catch (error) {
        logFailure("closeReport.report")(error);
        if (anything) notKept(error);
        isAll = false;
        continue;
      }
      if (of.turn === turn && mySeq >= lastSeq) {
        lastSeq = mySeq;
        last = counts;
      }
      heard(of);
      if (of.turn !== turn && of.texts.length > 0) lookLater(0);
    }
    if (isAll && told.length > 0 && keptTextsStore.getState().failure !== null) {
      keptTextsStore.setState({ failure: null });
      toast.dismiss(KEPT_TOAST);
    }
    if (!isAll) return tellAgain();
    failures = 0;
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

  const flushNow = async (within = STOP_ANSWERED_WITHIN_MS): Promise<void> => {
    if (stopped) return;
    if (page !== null) {
      await sendSnapshotBy(page, Date.now() + within);
      return;
    }
    await tell();
  };

  /** Deduplicate overlapping claims across mounts so an obsolete caller never unclaims an active claim. */
  const inFlightClaims = new Map<
    string,
    { promise: Promise<ClaimedTextVm | null>; owner: number }
  >();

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
    flushNow,
    claim: async ({ id, version }, turn) => {
      const claimKey = `${turn}\u0000${id}\u0000${version}`;
      let entry = inFlightClaims.get(claimKey);
      if (entry === undefined) {
        const currentEntry: { promise: Promise<ClaimedTextVm | null>; owner: number } = {
          promise: Promise.resolve(null),
          owner: 0,
        };
        currentEntry.promise = (async () => {
          try {
            // It may be one of this page's own that Rust has not heard of yet.
            if (untold().length > 0) await inTime(tell()).catch(logFailure("closeReport.tell"));
            return await inTime(windowClaimText(await number(), turn, id, version));
          } finally {
            if (inFlightClaims.get(claimKey) === currentEntry) inFlightClaims.delete(claimKey);
          }
        })();
        inFlightClaims.set(claimKey, currentEntry);
        entry = currentEntry;
      }
      entry.owner += 1;
      const myOwner = entry.owner;
      const result = await entry.promise;
      // If a newer mount/click joined while this claim was in flight, only the latest owner receives
      // the claim token; superseded callers get null and never send a duplicate unclaim.
      return entry.owner === myOwner ? result : null;
    },
    unclaim: async ({ id }, turn, claimToken) =>
      await windowUnclaimText(await number(), turn, id, claimToken),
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
export async function claimText(offer: KeptTextVm, turn: Turn): Promise<ClaimedTextVm | null> {
  return here === null ? null : await here.claim(offer, turn);
}

/** {@link CloseReport.unclaim}. */
export async function unclaimText(text: KeptTextVm, turn: Turn, claimToken: number): Promise<void> {
  await here?.unclaim(text, turn, claimToken);
}

/** Tell everything now, before this window goes; a Rust that does not answer holds it no longer than `within`. */
export async function tellBeforeClosing(within = 2_000): Promise<void> {
  if (here === null) return;
  await Promise.race([
    here.flushNow(within).catch(logFailure("closeReport.closing")),
    new Promise((done) => setTimeout(done, within)),
  ]);
}

/** What was discarded here is said before the window goes: the disk keeps what nobody speaks of. */
export async function closeThisWindow(): Promise<void> {
  await tellBeforeClosing();
  await journeyClose();
}
