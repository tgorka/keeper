/**
 * What this page tells keeper of the work it holds, for as long as the page is there
 * (`keeper/src/close_work.rs`): the counts of `close-edits.ts`, and the texts of `kept-texts.ts`.
 *
 * One report is under way at a time, so none overtakes another. A file that joins or leaves is told at
 * once; words are told after a pause in the typing, and while it goes on without one every
 * {@link WORDS_AT_LEAST_MS}. Those that only their editor has are handed over just before (`hand-over.ts`).
 * What the disk does not take is said to the person and tried again.
 *
 * No answer is waited for longer than {@link ANSWERED_WITHIN_MS}: one that never comes holds up nothing
 * that is typed after it. What it was asked with is sent again, by the same id and version, which Rust
 * takes twice as it takes it once.
 */
import { toast } from "sonner";
import { countNow, editCounts, followEdits } from "@/lib/close-edits";
import {
  chatDraftRevision,
  draftsWritten,
  failedChatDrafts,
  followFailedChatDrafts,
  hasActiveChatWrites,
  lostWorkRevision,
  writeAllNow,
} from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { followTyping, handOver } from "@/lib/hand-over";
import {
  journeyClose,
  windowClaimText,
  windowEditsCounted,
  windowEditsLook,
  windowEditsOpen,
  windowEditsTold,
  windowReportEdits,
  windowUnclaimText,
} from "@/lib/ipc/client";
import type { ClaimedTextVm } from "@/lib/ipc/gen/ClaimedTextVm";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import type { FailedDraftVm } from "@/lib/ipc/gen/FailedDraftVm";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import type { OpenedEditsVm } from "@/lib/ipc/gen/OpenedEditsVm";
import type { ReportEditsVm } from "@/lib/ipc/gen/ReportEditsVm";
import { hasNewMountedEdits, mountedDraftSnapshot, rescueAllKeptDrafts } from "@/lib/kept-drafts";
import {
  heard,
  heardConfirmed,
  keptTextsStore,
  lookAtTexts,
  setOffers,
  type Turn,
  turnNow,
  UNKNOWN,
  type Untold,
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
  /** Active-turn kept-text failures, merged with active-turn chat draft failures for the alert banner. */
  let textFailedDrafts: FailedDraftVm[] = [];
  let textFailureFallback: unknown = null;

  const syncFailureBanner = () => {
    if (stopped) return;
    const activeTurn = turnNow();
    const combined = dedupFailedDrafts([...textFailedDrafts, ...failedChatDrafts(activeTurn)]);
    if (combined.length === 0 && textFailureFallback === null) {
      clearFailure();
      return;
    }
    notKept(combined, textFailureFallback);
  };

  const resetActiveTurnFailures = () => {
    textFailedDrafts = [];
    textFailureFallback = null;
    // Always dismiss the named infinite-duration Sonner toast on turn switch even when
    // `setOffers` already cleared `keptTextsStore.failure` / `failedDrafts`.
    clearFailure(true);
    syncFailureBanner();
  };

  const unfollowChatFailures = followFailedChatDrafts(syncFailureBanner);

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
    if (before !== answer.turn) resetActiveTurnFailures();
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
    // Synchronously switch turn, bump editors key, clear offers/drafts/failures and run turnIsOver().
    setOffers({ turn, texts: [], resetEditors: true });
    resetActiveTurnFailures();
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
    if (said.kind === "count") {
      // Counted in this very task, and nothing is written or begun for it.
      const { files, drafts } = countNow();
      return await windowEditsCounted(said.page, said.token, turnNow(), files, drafts);
    }
    const reason = said.kind === "locking" ? "lock" : "quit";
    const lostBefore = lostWorkRevision();
    numbered(said);
    // Synchronously snapshot every mounted dirty `useKeptDraft` editor (sessions, graph nodes,
    // recording notes, embedded files) before dispatching the flush so none stay page-only.
    rescueAllKeptDrafts();
    let beforeSnap = mountedDraftSnapshot();
    // Bound the ENTIRE shutdown/lock flush (writers + every turn's snapshot send) by ONE shared
    // deadline inside Rust's 3 s `WRITTEN_WITHIN`. Starting `writeAllNow(reason)` first invokes
    // every registered writer synchronously up to its first `await`, so dirty notes and recording
    // notes rescue synchronously BEFORE `flushTexts` snapshots `untold()`.
    const deadline = Date.now() + STOP_ANSWERED_WITHIN_MS;
    const remainingMs = () => Math.max(0, deadline - Date.now());
    const runBoundedWriting = () => {
      const writing = writeAllNow(reason).then(async (all) => (await draftsWritten()) && all);
      beforeChatRev = chatDraftRevision();
      return remainingMs() <= 0
        ? Promise.resolve(false)
        : inTime(writing, remainingMs()).then(
            (ok) => ok,
            () => false,
          );
    };
    let beforeChatRev = chatDraftRevision();
    const boundedWriting = runBoundedWriting();
    const confirmedIds = new Set<string>();
    const failedById = new Map<string, { turn: Turn; item: FailedDraftVm }>();
    const flushTexts = () =>
      sendSnapshotBy(said.page, deadline, confirmedIds, failedById).catch((error) => {
        logFailure("closeReport.tell")(error);
        return false;
      });
    const [firstDraftsOk, flushedFirst] = await Promise.all([boundedWriting, flushTexts()]);
    let draftsOk = firstDraftsOk;
    let flushed = flushedFirst;
    // Re-check both mounted `useKeptDraft` editors AND queued/debounced chat writers after
    // async IPC so any edit typed while IPC was in flight is flushed before confirming `all = true`.
    while (remainingMs() > 0) {
      const afterSnap = mountedDraftSnapshot();
      const mountedChanged = hasNewMountedEdits(beforeSnap, afterSnap);
      if (mountedChanged) {
        rescueAllKeptDrafts();
        beforeSnap = afterSnap;
      }
      const chatChanged = chatDraftRevision() !== beforeChatRev || hasActiveChatWrites();
      if (chatChanged && remainingMs() > 0) {
        draftsOk = (await runBoundedWriting()) && draftsOk;
      }
      const hasUntold = untold().length > 0;
      if (!mountedChanged && !chatChanged && (!flushed || !hasUntold)) break;
      if (hasUntold && remainingMs() > 0) {
        flushed = (await flushTexts()) && flushed;
        if (!flushed) break;
      }
      if (!draftsOk && !mountedChanged && !hasUntold) break;
    }
    const finalSnap = mountedDraftSnapshot();
    const missedEdit = hasNewMountedEdits(beforeSnap, finalSnap);
    if (missedEdit) rescueAllKeptDrafts();
    const missedChat = chatDraftRevision() !== beforeChatRev || hasActiveChatWrites();

    const activeTurn = turnNow();
    const failedMap = new Map<string, FailedDraftVm>();
    for (const [id, entry] of failedById) {
      // Only active-turn failures surface to the caller / UI so previous-turn titles never leak.
      if (
        entry.turn === activeTurn &&
        untold().some((of) => of.turn === activeTurn && of.texts.some((t) => t.id === id))
      ) {
        failedMap.set(id, entry.item);
      }
    }
    for (const of of untold()) {
      if (of.turn !== activeTurn) continue;
      for (const text of of.texts) {
        if (!failedMap.has(text.id)) {
          failedMap.set(text.id, {
            id: text.id,
            name: text.name,
            reason: "the disk did not confirm saving it",
          });
        }
      }
    }
    for (const chat of failedChatDrafts(activeTurn)) {
      failedMap.set(chat.id, chat);
    }
    const failedList = [...failedMap.values()];
    for (const item of failedList) confirmedIds.delete(item.id);
    const confirmedList = [...confirmedIds];
    const all =
      draftsOk &&
      lostWorkRevision() === lostBefore &&
      flushed &&
      !missedEdit &&
      !missedChat &&
      untold().length === 0 &&
      failedList.length === 0;
    if (failedList.length > 0) {
      await windowEditsTold(
        said.page,
        said.token,
        all,
        confirmedList.length > 0 ? confirmedList : undefined,
        failedList,
        activeTurn,
      );
    } else if (confirmedList.length > 0) {
      await windowEditsTold(said.page, said.token, all, confirmedList, undefined);
    } else {
      await windowEditsTold(said.page, said.token, all);
    }
  };

  /** What was not taken is told once more: soon, and then now and again. */
  const tellAgain = () => {
    failures += 1;
    clearTimeout(retry);
    if (!stopped) retry = setTimeout(tellSoon, failures === 1 ? AGAIN_MS : AGAIN_LATER_MS);
  };

  const applyAnswer = (
    of: Untold,
    answer: ReportEditsVm | undefined,
  ): {
    ok: boolean;
    confirmedIds: string[];
    failed: FailedDraftVm[];
    removalError: string | null;
  } => {
    if (answer === undefined) {
      heard(of);
      return {
        ok: true,
        confirmedIds: of.texts.map((text) => text.id),
        failed: [],
        removalError: null,
      };
    }
    const confirmed = new Set(answer.confirmedIds);
    const removalsOk = answer.removalError === null;
    heardConfirmed(of, confirmed, removalsOk);
    const failed: FailedDraftVm[] = [...answer.failed];
    const failedIds = new Set(failed.map((item) => item.id));
    for (const text of of.texts) {
      if (!confirmed.has(text.id) && !failedIds.has(text.id)) {
        failed.push({
          id: text.id,
          name: text.name,
          reason: "the disk did not confirm saving it",
        });
      }
    }
    return {
      ok: failed.length === 0 && removalsOk,
      confirmedIds: [...confirmed],
      failed,
      removalError: answer.removalError,
    };
  };

  const updateActiveTurnFailures = (
    failedByTurn: readonly { turn: Turn; item: FailedDraftVm }[],
    errorsByTurn: readonly { turn: Turn; error: unknown }[],
    seenTurns: ReadonlySet<Turn>,
  ) => {
    // Re-check `turnNow()` at the exact moment of publishing so a slow multi-turn report that
    // spanned a turn switch can never publish an earlier turn's titles into the new turn.
    const activeTurn = turnNow();
    const activeFailed = failedByTurn
      .filter((entry) => entry.turn === activeTurn)
      .map((entry) => entry.item);
    const activeError = errorsByTurn.find((entry) => entry.turn === activeTurn)?.error ?? null;
    const sawActiveTurn = seenTurns.has(activeTurn);
    const hasActiveUntold = untold().some(
      (of) =>
        of.turn === activeTurn &&
        (of.texts.length > 0 || of.ended.length > 0 || of.refused.length > 0),
    );
    if (activeFailed.length > 0 || activeError !== null) {
      textFailedDrafts = dedupFailedDrafts(activeFailed);
      textFailureFallback = activeError;
      syncFailureBanner();
    } else if (
      !hasActiveUntold &&
      (sawActiveTurn || textFailedDrafts.length > 0 || textFailureFallback !== null)
    ) {
      textFailedDrafts = [];
      textFailureFallback = null;
      syncFailureBanner();
    }
  };

  const sendSnapshotBy = async (
    currentPage: number,
    deadline: number,
    confirmedOut?: Set<string>,
    failedOut?: Map<string, { turn: Turn; item: FailedDraftVm }>,
  ): Promise<boolean> => {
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
    // for the active turn never starves an earlier turn's flush during shutdown or lock.
    told.sort((a, b) => Number(b.turn === turn) - Number(a.turn === turn));
    const failedByTurn: { turn: Turn; item: FailedDraftVm }[] = [];
    const errorsByTurn: { turn: Turn; error: unknown }[] = [];
    const seenTurns = new Set<Turn>();
    const settled = await Promise.allSettled(
      told.map(async (of) => {
        seq += 1;
        const mySeq = seq;
        // Rust goes by the counts of the present turn alone.
        const report = { page: currentPage, seq: mySeq, ...counts, ...of };
        const anything = of.texts.length + of.ended.length + of.refused.length > 0;
        let answer: ReportEditsVm | undefined;
        try {
          answer = await inTime(windowReportEdits(report), remaining);
        } catch (error) {
          logFailure("closeReport.report")(error);
          if (anything && of.turn === turnNow()) {
            seenTurns.add(of.turn);
            errorsByTurn.push({ turn: of.turn, error });
            const failed = failedFromError(of.texts, error);
            for (const item of failed) {
              failedByTurn.push({ turn: of.turn, item });
              failedOut?.set(item.id, { turn: of.turn, item });
            }
          }
          return false;
        }
        const isActive = of.turn === turnNow();
        if (isActive) seenTurns.add(of.turn);
        if (of.turn === turn && mySeq >= lastSeq) {
          lastSeq = mySeq;
          last = counts;
        }
        const applied = applyAnswer(of, answer);
        if (isActive) {
          for (const id of applied.confirmedIds) confirmedOut?.add(id);
          if (!applied.ok) {
            for (const item of applied.failed) {
              failedByTurn.push({ turn: of.turn, item });
              failedOut?.set(item.id, { turn: of.turn, item });
            }
            if (applied.removalError !== null) {
              errorsByTurn.push({ turn: of.turn, error: { message: applied.removalError } });
            }
          }
        }
        // They may be of whoever is here again, and are to be offered as they are now.
        if (of.turn !== turnNow() && of.texts.length > 0) lookLater(0);
        return applied.ok;
      }),
    );
    const isAll = settled.every((result) => result.status === "fulfilled" && result.value);
    updateActiveTurnFailures(failedByTurn, errorsByTurn, seenTurns);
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
    const failedByTurn: { turn: Turn; item: FailedDraftVm }[] = [];
    const errorsByTurn: { turn: Turn; error: unknown }[] = [];
    const seenTurns = new Set<Turn>();
    for (const of of told) {
      seq += 1;
      const mySeq = seq;
      const report = { page: currentPage, seq: mySeq, ...counts, ...of };
      const anything = of.texts.length + of.ended.length + of.refused.length > 0;
      let answer: ReportEditsVm | undefined;
      try {
        answer = await inTime(windowReportEdits(report), ANSWERED_WITHIN_MS);
      } catch (error) {
        logFailure("closeReport.report")(error);
        if (anything && of.turn === turnNow()) {
          seenTurns.add(of.turn);
          errorsByTurn.push({ turn: of.turn, error });
          for (const item of failedFromError(of.texts, error)) {
            failedByTurn.push({ turn: of.turn, item });
          }
        }
        isAll = false;
        continue;
      }
      const isActive = of.turn === turnNow();
      if (isActive) seenTurns.add(of.turn);
      if (of.turn === turn && mySeq >= lastSeq) {
        lastSeq = mySeq;
        last = counts;
      }
      const applied = applyAnswer(of, answer);
      if (!applied.ok) {
        if (isActive) {
          for (const item of applied.failed) {
            failedByTurn.push({ turn: of.turn, item });
          }
          if (applied.removalError !== null) {
            errorsByTurn.push({ turn: of.turn, error: { message: applied.removalError } });
          }
        }
        isAll = false;
      }
      if (of.turn !== turnNow() && of.texts.length > 0) lookLater(0);
    }
    updateActiveTurnFailures(failedByTurn, errorsByTurn, seenTurns);
    if (!isAll) {
      return tellAgain();
    }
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

  // By a clock of their own: a report of something else in between ends the pause above, and has none of these words.
  let typing: ReturnType<typeof setTimeout> | undefined;
  let typingOn: ReturnType<typeof setTimeout> | undefined;
  const typed = () => {
    clearTimeout(typing);
    clearTimeout(typingOn);
    typingOn = undefined;
    handOver();
    tellSoon();
  };
  const unfollowTyping = followTyping(() => {
    clearTimeout(typing);
    typing = setTimeout(typed, WORDS_AFTER_MS);
    typingOn ??= setTimeout(typed, WORDS_AT_LEAST_MS);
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
      for (const timer of [pause, latest, retry, again, typing, typingOn]) clearTimeout(timer);
      unfollow();
      unfollowTyping();
      unfollowChatFailures();
    },
  };
}

function errorSentence(error: unknown): string {
  const said = typeof error === "object" && error !== null && "message" in error && error.message;
  return typeof said === "string" && said.length > 0
    ? said
    : "keeper cannot keep your unsaved text.";
}

function failedFromError(texts: readonly KeptTextVm[], error: unknown): FailedDraftVm[] {
  const reason = errorSentence(error);
  return texts.map((text) => ({ id: text.id, name: text.name, reason }));
}

function dedupFailedDrafts(items: readonly FailedDraftVm[]): FailedDraftVm[] {
  const byId = new Map<string, FailedDraftVm>();
  for (const item of items) byId.set(item.id, item);
  return [...byId.values()];
}

function formatFailure(failed: readonly FailedDraftVm[], fallback: unknown): string {
  if (failed.length === 1) {
    const reason = failed[0].reason.replace(/\.+$/, "");
    return `keeper could not save your draft "${failed[0].name}": ${reason}. Copy your text before closing.`;
  }
  if (failed.length > 1) {
    const names = failed.map((item) => `"${item.name}"`).join(", ");
    const reason = failed[0].reason.replace(/\.+$/, "");
    return `keeper could not save drafts (${names}): ${reason}. Copy your text before closing.`;
  }
  return errorSentence(fallback);
}

function clearFailure(force = false) {
  const { failure, failedDrafts } = keptTextsStore.getState();
  if (force || failure !== null || failedDrafts.length > 0) {
    if (failure !== null || failedDrafts.length > 0) {
      keptTextsStore.setState({ failure: null, failedDrafts: [] });
    }
    toast.dismiss(KEPT_TOAST);
  }
}

/** While there is a disk that takes nothing, the person sees the exact failed draft name(s) and can still copy the text. */
function notKept(failed: readonly FailedDraftVm[], fallback: unknown) {
  const deduped = dedupFailedDrafts(failed);
  const failure = formatFailure(deduped, fallback);
  const prev = keptTextsStore.getState();
  const sameDrafts =
    prev.failedDrafts.length === deduped.length &&
    prev.failedDrafts.every(
      (item, index) =>
        item.id === deduped[index]?.id &&
        item.name === deduped[index]?.name &&
        item.reason === deduped[index]?.reason,
    );
  if (prev.failure === failure && sameDrafts) return;
  keptTextsStore.setState({ failure, failedDrafts: deduped });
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

/**
 * Tell everything now, also what only its editor has, before this window goes or the person is taken from it; a Rust that does not
 * answer holds it no longer than `within`.
 */
export async function tellBeforeClosing(within = 2_000): Promise<void> {
  if (here === null) return;
  handOver();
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
