/** Per webview. Only counts and the quit question's fixed categories leave it. */
import { useLayoutEffect, useRef } from "react";
import type { KeptDraft } from "@/lib/kept-drafts";
import { followTexts, isUntouched, markPreAnswerEdit } from "@/lib/kept-texts";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

export type EditKind =
  | "file"
  | "page"
  | "node"
  | "comments"
  | "note"
  | "session"
  | "thread"
  | "message"
  | "attachments"
  | "transcript"
  | "recording"
  | "approval"
  | "rules"
  | "room";

/** What somebody still has to send or to make; the rest is text of something that is there. */
const UNSENT = new Set<EditKind>(["message", "attachments", "session", "approval", "room"]);

const held = new Map<symbol, { key: string | symbol; kind: EditKind }>();
const sessions = new Map<symbol, string>();
let kept: readonly KeptDraft[] = [];
let newSession = false;
let threads = 0;
const listeners = new Set<() => void>();

function changed() {
  for (const listener of listeners) listener();
}

/** An editor can hold changes outside the leaf store. Use its kept key to avoid double counting. */
export function useUnkeptFile(dirty: boolean, file?: string, kind: EditKind = "file") {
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

export function newSessionDraftChanged(dirty: boolean) {
  if (dirty === newSession) return;
  newSession = dirty;
  changed();
}

export function threadDraftsChanged(count: number) {
  if (threads === count) return;
  threads = count;
  changed();
}

export function editCounts() {
  const { drafts, comments } = leafDraftsStore.getState();
  const files = new Set<string | symbol>();
  const unsent = new Set<string | symbol>(sessions.values());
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
  const add = (key: string | symbol, kind: EditKind) => {
    kinds.add(kind);
    if (UNSENT.has(kind)) unsent.add(key);
    else files.add(key);
  };
  for (const { key, kind } of held.values()) add(key, kind);
  for (const draft of kept) {
    if (draft.kind === undefined) unsent.add(draft.key);
    else add(draft.key, draft.kind);
  }
  if (newSession || sessions.size) kinds.add("session");
  if (threads) kinds.add("thread");
  return {
    files: files.size,
    drafts: unsent.size + Number(newSession) + threads,
    kinds: [...kinds].sort(),
  };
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
