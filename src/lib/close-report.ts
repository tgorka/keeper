/**
 * What this page tells keeper of the work it holds, for as long as the page is there
 * (`keeper/src/close_work.rs`): the counts of `close-edits.ts`, and the texts of `kept-texts.ts`.
 *
 * One report is under way at a time, so none overtakes another. A file that joins or leaves is told at
 * once; words are told after a pause in the typing, and while it goes on without one every
 * {@link WORDS_AT_LEAST_MS}. What the disk does not take is said to the person and tried again.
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
const AGAIN_MS = 250;
const AGAIN_LATER_MS = 5_000;
/** How long the last turn has to write what waits, before its editors go down. */
const WRITTEN_WITHIN_MS = 1_500;
const KEPT_TOAST = "kept-text";
const UNREAD_TOAST = "kept-text-unread";
const STRANGERS_TOAST = "kept-text-strangers";

type Counts = ReturnType<typeof editCounts>;
const same = (a: Counts | null, b: Counts) =>
  a !== null && a.files === b.files && a.drafts === b.drafts && a.kinds.join() === b.kinds.join();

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
        const answer = await windowEditsOpen((said) => {
          word(said).catch(logFailure("closeReport.word"));
        });
        page ??= answer.page;
        take(answer, asked);
        return page;
      } finally {
        // One that failed is not remembered: whoever needs the number next asks again.
        opening = null;
      }
    })();
    return opening;
  };

  /** Answers may overtake each other. The one asked for last is how things are. */
  let answers = 0;
  const nextAnswer = () => {
    answers += 1;
    return answers;
  };
  const take = (answer: OpenedEditsVm, asked: number) => {
    if (stopped || asked !== answers) return;
    // What was told of another turn Rust has forgotten: it hears the counts again, whatever they are.
    if (answer.turn !== keptTextsStore.getState().turn) last = null;
    setOffers(answer);
    if (answer.strangers) strangers();
    else toast.dismiss(STRANGERS_TOAST);
    clearTimeout(again);
    if (answer.unread === null) {
      toast.dismiss(UNREAD_TOAST);
      return;
    }
    toast.error(answer.unread, { id: UNREAD_TOAST, duration: Number.POSITIVE_INFINITY });
    again = setTimeout(() => {
      look().catch(logFailure("closeReport.look"));
    }, AGAIN_LATER_MS);
  };
  const look = async () => {
    const of = await number();
    const asked = nextAnswer();
    const answer = await windowEditsLook(of);
    if (answer.turn !== keptTextsStore.getState().turn) {
      // The editors go down with this answer. What they still wait to write is written before, and told
      // as their own turn's: a disk that hangs holds them no longer than this.
      await Promise.race([
        Promise.allSettled([writeAllNow().then(draftsWritten), tell()]).then(tell),
        new Promise((done) => setTimeout(done, WRITTEN_WITHIN_MS)),
      ]).catch(logFailure("closeReport.turn"));
    }
    take(answer, asked);
    await tell();
  };

  const word = async (said: EditsWordVm) => {
    if (stopped) return;
    if (said.kind === "look") return await look();
    page ??= said.page;
    // Every write is waited for, and none hangs on another: keeper ends once this page has said that it is
    // done. Whether all of it was written Rust hears too, and a person who quits is asked where not.
    const [drafts] = await Promise.allSettled([writeAllNow().then(draftsWritten), tell()]);
    // A note that takes no words has them kept by now, and that is to be told.
    await tell().catch(logFailure("closeReport.tell"));
    const all = drafts.status === "fulfilled" && drafts.value && untold().length === 0;
    await windowEditsTold(said.page, said.token, all);
  };

  const one = async (page: number) => {
    lookAtTexts();
    const counts = editCounts();
    const turn = turnNow();
    const told = untold();
    if (!same(last, counts) && !told.some((of) => of.turn === turn)) {
      told.push({ turn, texts: [], ended: [], refused: [] });
    }
    for (const of of told) {
      seq += 1;
      // Rust goes by the counts of the present turn alone.
      const report = { page, seq, ...counts, ...of };
      const anything = of.texts.length + of.ended.length + of.refused.length > 0;
      try {
        await windowReportEdits(report);
      } catch (error) {
        logFailure("closeReport.report")(error);
        failures += 1;
        if (anything) notKept(error);
        if (!stopped) retry = setTimeout(tell, failures === 1 ? AGAIN_MS : AGAIN_LATER_MS);
        return;
      }
      if (of.turn === turn) last = counts;
      heard(of);
    }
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
        if (!stopped) retry = setTimeout(tellSoon, AGAIN_LATER_MS);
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
      if (changed === "files" || !same(last, editCounts())) {
        tellSoon();
        return;
      }
      if (changed === "nothing") return;
      clearTimeout(pause);
      pause = setTimeout(tellSoon, WORDS_AFTER_MS);
      latest ??= setTimeout(tellSoon, WORDS_AT_LEAST_MS);
    });
  });

  // What the person discards of what waits is in no editor, and is told at once too.
  const unfollowOffers = keptTextsStore.subscribe((now, before) => {
    if (now.offers !== before.offers && untold().length > 0) tellSoon();
  });

  return {
    tell,
    claim: async ({ id, version }, turn) =>
      await windowClaimText(await number(), turn, id, version),
    unclaim: async ({ id }, turn) => await windowUnclaimText(await number(), turn, id),
    stop: () => {
      stopped = true;
      for (const timer of [pause, latest, retry, again]) clearTimeout(timer);
      unfollow();
      unfollowOffers();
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
