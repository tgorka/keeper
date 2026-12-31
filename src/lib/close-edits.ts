/** Per webview. Only counts and the quit question's fixed categories leave it. */
import { useLayoutEffect, useRef } from "react";
import type { KeptDraft } from "@/lib/kept-drafts";
import { followTexts, isUntouched, markPreAnswerEdit, onDisk } from "@/lib/kept-texts";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { unansweredFields } from "@/lib/typed-fields";
import { type EditKind, notOnDisk } from "@/lib/work-at-close";

/** What somebody still has to send or to make; the rest is text of something that is there. */
const UNSENT = new Set<EditKind>([
  "message",
  "attachments",
  "session",
  "thread",
  "approval",
  "room",
  "dictation",
]);

const held = new Map<symbol, { key: unknown; kind: EditKind }>();
const sessions = new Map<symbol, string>();
let kept: readonly KeptDraft[] = [];
let newSession = false;
let threads: readonly string[] = [];
const listeners = new Set<() => void>();

function changed() {
  for (const listener of listeners) listener();
}

/** The key of what an editor reports, by its kind, though it keeps none of it: its field is counted by `typed-fields.ts` as well. */
export const IN_A_FIELD = Symbol("in a field");

/** An editor can hold changes outside the leaf store. Its kept text has the same key, so that it is counted once. */
export function useUnkeptFile(dirty: boolean, file?: unknown, kind: EditKind = "file") {
  const id = useRef(Symbol());
  if (dirty) markPreAnswerEdit();
  useLayoutEffect(() => {
    if (!dirty) return;
    markPreAnswerEdit();
    const editor = id.current;
    held.set(editor, { key: file ?? editor, kind });
    changed();
    return () => {
      held.delete(editor);
      changed();
    };
  }, [dirty, file, kind]);
}

/** A composer reports on typing, including before a link takes its editor away. */
export function useSessionDraft(key: string) {
  const id = useRef(Symbol());
  useLayoutEffect(() => {
    const editor = id.current;
    return () => {
      if (sessions.delete(editor)) changed();
    };
  }, []);
  return (dirty: boolean) => {
    if (dirty) markPreAnswerEdit();
    if (dirty === sessions.has(id.current)) return;
    if (dirty) sessions.set(id.current, key);
    else sessions.delete(id.current);
    changed();
  };
}

export function keptDraftsChanged(values: Iterable<KeptDraft>) {
  kept = [...values];
  changed();
}

export function keptDrafts() {
  return kept;
}

/** What the words of a new agent session are kept and counted as. */
export const NEW_SESSION = "new session";

export function newSessionDraftChanged(dirty: boolean) {
  if (dirty === newSession) return;
  newSession = dirty;
  changed();
}

/** The threads in which something stands that is not sent, by the key of its text. */
export function threadDraftsChanged(keys: readonly string[]) {
  if (threads.length === keys.length && threads.every((key, at) => key === keys[at])) return;
  threads = keys;
  changed();
}

/** What this page reports as it changes: the quit question names it. */
function reported() {
  const { drafts, comments } = leafDraftsStore.getState();
  const files = new Set<unknown>();
  const unsent = new Set<unknown>(sessions.values());
  const kinds = new Set<EditKind>();
  // Only a local edit sets wroteRef in the live editor. Peer text came
  // through the replica and does not depend on this view staying alive.
  // One that came back from the disk and is as it was costs nothing: the disk has it.
  for (const [key, draft] of Object.entries(drafts)) {
    if (draft.others !== true && !isUntouched(key)) files.add(key);
  }
  for (const key of Object.keys(comments)) {
    files.add(key);
    kinds.add("comments");
  }
  const add = (key: unknown, kind: EditKind) => {
    kinds.add(kind);
    if (UNSENT.has(kind)) unsent.add(key);
    else files.add(key);
  };
  for (const { key, kind } of held.values()) add(key, kind);
  for (const draft of kept) {
    if (draft.kind === undefined) unsent.add(draft.key);
    else add(draft.key, draft.kind);
  }
  if (newSession) unsent.add(NEW_SESSION);
  for (const key of threads) unsent.add(key);
  if (newSession || sessions.size) kinds.add("session");
  if (threads.length > 0) kinds.add("thread");
  return { files, unsent, kinds };
}

export function editCounts() {
  const { files, unsent, kinds } = reported();
  return { files: files.size, drafts: unsent.size, kinds: [...kinds].sort() };
}

/**
 * What this page has at this moment that is not safe on this disk, for `keeper-cli app safe-to-close`. Words count from the first
 * letter until the disk has said that it has them, whatever the page reports of them for the quit question; what is in no text, as
 * a file that is not sent, counts while it is here. It writes nothing and changes nothing.
 */
export function countNow(): { files: number; drafts: number } {
  const here = notOnDisk();
  const { files, unsent } = reported();
  // Words that were typed since it had them are among `here`.
  for (const key of onDisk()) {
    files.delete(key);
    unsent.delete(key);
  }
  const fields = unansweredFields();
  if (fields > 0) files.delete(IN_A_FIELD);
  for (const { key, kind } of here) {
    if (files.has(key) || unsent.has(key)) continue;
    if (kind === undefined || UNSENT.has(kind)) unsent.add(key);
    else files.add(key);
  }
  return { files: files.size, drafts: unsent.size + fields };
}

export function followEdits(listener: () => void) {
  listeners.add(listener);
  const stop = leafDraftsStore.subscribe(listener);
  // Also a text that is in no store here: one that came late, or that was let go of.
  const stopTexts = followTexts(listener);
  return () => {
    stop();
    stopTexts();
    listeners.delete(listener);
  };
}
