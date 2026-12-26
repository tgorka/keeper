/** Per webview. Only the two counts leave it. */
import { useLayoutEffect, useRef } from "react";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

const held = new Map<symbol, string | symbol>();
const sessions = new Map<symbol, string>();
let kept: string[] = [];
let newSession = false;
const listeners = new Set<() => void>();

function changed() {
  for (const listener of listeners) listener();
}

/** A standalone editor or a Keeperbook page holds changes outside the leaf store. */
export function useUnkeptFile(dirty: boolean, file?: string) {
  const id = useRef(Symbol());
  useLayoutEffect(() => {
    if (!dirty) return;
    const key = id.current;
    held.set(key, file ?? key);
    changed();
    return () => {
      held.delete(key);
      changed();
    };
  }, [dirty, file]);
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
    if (dirty === sessions.has(id.current)) return;
    if (dirty) sessions.set(id.current, key);
    else sessions.delete(id.current);
    changed();
  };
}

export function keptDraftsChanged(keys: Iterable<string>) {
  kept = [...keys];
  changed();
}

export function newSessionDraftChanged(dirty: boolean) {
  if (dirty === newSession) return;
  newSession = dirty;
  changed();
}

export function editCounts() {
  const { drafts, comments } = leafDraftsStore.getState();
  const files = new Set([...Object.keys(drafts), ...Object.keys(comments), ...held.values()]);
  return {
    files: files.size,
    drafts: new Set([...kept, ...sessions.values()]).size + Number(newSession),
  };
}

export function followEdits(listener: () => void) {
  listeners.add(listener);
  const stop = leafDraftsStore.subscribe(listener);
  return () => {
    stop();
    listeners.delete(listener);
  };
}
