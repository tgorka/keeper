/**
 * What the person has not sent when the messages window leaves a chat or closes (E05-REQ-01): it asks
 * before anything is lost with it ({@link mayLeave}), and keeps the text ({@link leaveKeeping}).
 */
import { toast } from "sonner";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import { loadDraft, saveDraft } from "@/lib/ipc/client";
import type { RoomRef } from "@/lib/people/contract";
import { attachmentsStore } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { draftsStore } from "@/lib/stores/drafts";

/** What the window leaves: the chat it shows, for another one, or itself. */
export type Leaving = "chat" | "window";
/** What would be lost, or not known, if it left now. */
export type Unsent = "files" | "message";

/** The longest a message that is being sent is waited for before the person is asked. */
export const SENDING_MS = 3000;

/** What the person reads when a message failed after its chat was left. */
export const MESSAGE_NOT_SENT =
  "Your message was not sent: keeper couldn't send it after you left the chat. Its text waits there.";

export interface Question {
  unsent: Unsent;
  leaving: Leaving;
  /** `true` goes, `false` stays. */
  answer: (go: boolean) => void;
}

const questionStore = createStore<{ question: Question | null }>()(() => ({ question: null }));

/** The question the person has not answered yet. */
export function useQuestion(): Question | null {
  return useStore(questionStore, (s) => s.question);
}

/** Whether the window draws its chat. A page that crashed, or was taken down, does not. */
let drawn = false;

/**
 * The chat is drawn from here on, until the answered function is called. What is unsent can be asked
 * about only while it is: a page that crashed must never keep its window open, and the text it had is
 * saved by then, as its composer went.
 */
export function drawsTheChat(): () => void {
  drawn = true;
  return () => {
    drawn = false;
    questionStore.getState().question?.answer(true);
  };
}

function ask(unsent: Unsent, leaving: Leaving): Question & { answered: Promise<boolean> } {
  let resolve = (_go: boolean) => {};
  const answered = new Promise<boolean>((settle) => {
    resolve = settle;
  });
  const question: Question = {
    unsent,
    leaving,
    answer: (go) => {
      questionStore.setState((s) => (s.question === question ? { question: null } : s));
      resolve(go);
    },
  };
  questionStore.setState({ question });
  return { ...question, answered };
}

/** Files that were attached and not sent: in the tray, going out one after another, or still read. */
function hasUnsentFiles(): boolean {
  const { pending, reading } = attachmentsStore.getState();
  return pending.length > 0 || reading > 0;
}

const after = (ms: number) =>
  new Promise<"waiting">((resolve) => setTimeout(() => resolve("waiting"), ms));

/** The newest wish to leave: an older one that still waits, or is asked about, is given up for it. */
let newest = new AbortController();

function wish(): AbortSignal {
  newest.abort();
  questionStore.getState().question?.answer(false);
  newest = new AbortController();
  return newest.signal;
}

/** At once when `mine` is given up: whoever waits for it must be free for the next. */
const givenUp = (mine: AbortSignal) =>
  new Promise<"given up">((resolve) => {
    mine.addEventListener("abort", () => resolve("given up"), { once: true });
  });

/**
 * Whether the chat may be left this moment, nothing being lost with it. Text is not: it is kept, also
 * text that is being sent and fails ({@link leaveKeeping}). Where files are, ask {@link mayLeave}.
 */
export function leavesAtOnce(): boolean {
  wish();
  return !hasUnsentFiles();
}

/**
 * Whether the window may leave now, asking the person where something would be lost with it.
 *
 * A message being sent is waited for first. Until Rust answered, nobody knows whether its text is a
 * draft or was said: kept, a text that was sent would be offered again. One that failed keeps the window
 * open, and the composer says why. One that does not settle in time is the person's to decide, and the
 * question goes away when it settles after all.
 */
export async function mayLeave(leaving: Leaving): Promise<boolean> {
  const mine = wish();
  if (!drawn) return true;
  const { submitting } = composerStore.getState();
  if (submitting !== null) {
    let settled = await Promise.race([submitting, after(SENDING_MS), givenUp(mine)]);
    if (mine.aborted) return false;
    if (!drawn) return true;
    if (settled === "waiting" && leaving === "window") {
      const question = ask("message", leaving);
      const answer = await Promise.race([
        submitting.then((spent) => ({ spent })),
        question.answered.then((go) => ({ go })),
      ]);
      if ("go" in answer) {
        if (!answer.go) return false;
      } else {
        question.answer(false);
        settled = answer.spent;
      }
      if (mine.aborted) return false;
      if (!drawn) return true;
    }
    if (settled === false && leaving === "window") return false;
  }
  if (!hasUnsentFiles()) return true;
  const { answer, answered } = ask("files", leaving);
  // The last of them went out while the question stood: nothing is lost any more.
  const unhear = attachmentsStore.subscribe(() => {
    if (!hasUnsentFiles()) answer(true);
  });
  return await answered.finally(unhear);
}

/** Whether this window's composer has text of `room` that is written and not sent. */
function isWritten({ accountId, roomId }: RoomRef): boolean {
  // In this window the composer alone marks a draft: from a keystroke until it is sent or emptied.
  return draftsStore.getState().keys.has(`${accountId} ${roomId}`);
}

/**
 * The text that stands in `room`'s message field, or `null` when none does that this window has to
 * keep: text only read from the row is the row's, and text being put into a sent message is no draft.
 */
function standing(room: RoomRef): string | null {
  if (!isWritten(room) || composerStore.getState().pending?.mode === "edit") return null;
  // The room's own field: a thread's has none of the room's draft.
  const field = document.querySelector<HTMLTextAreaElement>(
    '[data-testid="composer-footer"] textarea',
  );
  return field?.value.trim() || null;
}

async function keep(room: RoomRef, text: string | null): Promise<void> {
  try {
    const kept = await loadDraft(room.accountId, room.roomId);
    if (text !== null && !kept && isWritten(room)) {
      await saveDraft(room.accountId, room.roomId, text);
    }
  } catch (raw: unknown) {
    logFailure("messages.keepUnsent")(raw);
  }
}

/** The text of chats that were left, while the core has not taken it yet. */
const keeping = new Set<Promise<void>>();

/** Settles once the core has taken all that is being kept now. */
export async function untilKept(): Promise<void> {
  await Promise.all(keeping);
}

/**
 * Run `leave`, which takes `room`'s composer away, and keep what stood there.
 *
 * The composer saves its text itself: shortly after a keystroke, and what was typed since when it goes.
 * That is not enough with two windows on one chat. They keep its draft in one row, so a message sent in
 * the main window takes away the text that was saved from here, and here it still stood: it is put back
 * when the row holds nothing. Other text in the row was written later, in the other window, and stays.
 *
 * A message still being sent is kept as well: it is a draft if it fails, and if it goes the composer
 * empties the row, also after its chat was left. That it failed is said, for nobody sees that composer any
 * more. A window that closes has waited already ({@link mayLeave}).
 *
 * The text is kept once the core has answered, so it has taken what the composer saved too. A window that
 * closes meanwhile waits for that ({@link untilKept}).
 */
export async function leaveKeeping(
  room: RoomRef,
  leaving: Leaving,
  leave: () => void,
): Promise<void> {
  const text = standing(room);
  const { submitting } = composerStore.getState();
  leave();
  const keeps = keep(room, text);
  keeping.add(keeps);
  await keeps.finally(() => keeping.delete(keeps));
  if (leaving === "chat" && text !== null && submitting !== null && !(await submitting)) {
    toast.error(MESSAGE_NOT_SENT);
  }
}
