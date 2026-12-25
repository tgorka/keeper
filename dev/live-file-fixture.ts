/**
 * Two-person live collaborative file fixture for `dev/mock-shell.ts` (story 6.6).
 *
 * When a text file opens in the mock shell, another person ("Marta Kowalska") joins alongside the
 * local editor with a live cursor, selection, and periodic collaborative edits so the live bar,
 * remote carets, selections, and checkpoint save can be inspected in a real browser.
 */
import { riverLeafText } from "./river-fixture";

interface MockLivePeer {
  actor_id: string;
  client_id: string;
  display_name: string;
  anchor: number | null;
  head: number | null;
  updated_at_ms: number;
}

interface MockLiveSession {
  entryId: string;
  liveKey: string;
  text: string;
  savedText: string;
  baseRevision: string;
  docVersion: number;
  lastAppliedEditId: number;
  undoStack: string[];
  redoStack: string[];
  peers: MockLivePeer[];
  listeners: Set<(ev: Record<string, unknown>) => void>;
  timer: ReturnType<typeof setInterval> | null;
  step: number;
}

const sessions = new Map<string, MockLiveSession>();

function getOrCreate(
  domain: string,
  entryId: string,
  unsaved?: { base_text?: string; draft_text?: string } | null,
): MockLiveSession {
  const existing = sessions.get(entryId);
  if (existing !== undefined) return existing;

  const base =
    riverLeafText(entryId) ?? "# Shared note\n\nTwo people can edit this file together.\n";
  const initial =
    unsaved?.draft_text && unsaved.draft_text !== unsaved.base_text ? unsaved.draft_text : base;
  const session: MockLiveSession = {
    entryId,
    liveKey: `${domain}/${entryId}`,
    text: initial,
    savedText: base,
    baseRevision: "1",
    docVersion: 1,
    lastAppliedEditId: 0,
    undoStack: [],
    redoStack: [],
    peers: [
      {
        actor_id: "person-marta",
        client_id: "dev-marta",
        display_name: "Marta Kowalska",
        anchor: Math.min(18, initial.length),
        head: Math.min(34, initial.length),
        updated_at_ms: Date.now(),
      },
    ],
    listeners: new Set(),
    timer: null,
    step: 0,
  };
  sessions.set(entryId, session);
  return session;
}

function broadcast(session: MockLiveSession, textChanged: boolean): void {
  const ev = {
    kind: "sync",
    entry_id: session.entryId,
    doc_version: session.docVersion,
    last_applied_edit_id: session.lastAppliedEditId,
    text: textChanged ? session.text : null,
    base_revision: session.baseRevision,
    dirty: session.text !== session.savedText,
    role: "editor",
    can_undo: session.undoStack.length > 0,
    can_redo: session.redoStack.length > 0,
    no_eligible_writer: false,
    link_state: "connected",
    outbox_pending: 0,
    peers: session.peers,
    refused_code: null,
    message: null,
  };
  for (const fn of session.listeners) {
    fn(ev);
  }
}

export function liveFileCall(operation: string, rawInput: unknown): unknown {
  const input = (rawInput ?? {}) as Record<string, unknown>;
  const target = (input.target ?? {}) as { domain?: string };
  const domain = target.domain ?? "alpha";
  const entryId = String(input.entry_id ?? "");

  if (operation === "files.live_join") {
    const unsaved = input.unsaved as { base_text?: string; draft_text?: string } | null | undefined;
    const session = getOrCreate(domain, entryId, unsaved);
    return {
      status: "live",
      role: "editor",
      live_key: session.liveKey,
      text: session.text,
      base_revision: session.baseRevision,
      dirty: session.text !== session.savedText,
      can_undo: session.undoStack.length > 0,
      can_redo: session.redoStack.length > 0,
      no_eligible_writer: false,
      link_state: "connected",
      peers: session.peers,
      doc_version: session.docVersion,
      message: null,
    };
  }

  const session = sessions.get(entryId);
  if (session === undefined) {
    if (operation === "files.live_leave") {
      return {
        text: "",
        saved_text: "",
        dirty: false,
        base_revision: "1",
        closed: true,
        message: null,
      };
    }
    return undefined;
  }

  if (operation === "files.live_edit") {
    const splices = (input.splices ?? []) as Array<{ from: number; to: number; insert: string }>;
    const editId = Number(input.client_edit_id ?? 0);
    if (editId > session.lastAppliedEditId) {
      session.lastAppliedEditId = editId;
    }
    if (splices.length > 0) {
      session.undoStack.push(session.text);
      session.redoStack = [];
      let next = session.text;
      for (const s of splices) {
        const from = Math.max(0, Math.min(next.length, s.from));
        const to = Math.max(from, Math.min(next.length, s.to));
        next = next.slice(0, from) + s.insert + next.slice(to);
      }
      session.text = next;
      session.docVersion += 1;
    }
    return {
      doc_version: session.docVersion,
      last_applied_edit_id: session.lastAppliedEditId,
      accepted: true,
      text: session.text,
      dirty: session.text !== session.savedText,
      can_undo: session.undoStack.length > 0,
      can_redo: session.redoStack.length > 0,
      flushed: Boolean(input.flush),
      outbox_pending: 0,
      refused_code: null,
      message: null,
    };
  }

  if (operation === "files.live_undo") {
    const prev = session.undoStack.pop();
    const changed = prev !== undefined;
    if (prev !== undefined) {
      session.redoStack.push(session.text);
      session.text = prev;
      session.docVersion += 1;
    }
    return {
      changed,
      text: session.text,
      doc_version: session.docVersion,
      last_applied_edit_id: session.lastAppliedEditId,
      dirty: session.text !== session.savedText,
      can_undo: session.undoStack.length > 0,
      can_redo: session.redoStack.length > 0,
      message: null,
    };
  }

  if (operation === "files.live_redo") {
    const next = session.redoStack.pop();
    const changed = next !== undefined;
    if (next !== undefined) {
      session.undoStack.push(session.text);
      session.text = next;
      session.docVersion += 1;
    }
    return {
      changed,
      text: session.text,
      doc_version: session.docVersion,
      last_applied_edit_id: session.lastAppliedEditId,
      dirty: session.text !== session.savedText,
      can_undo: session.undoStack.length > 0,
      can_redo: session.redoStack.length > 0,
      message: null,
    };
  }

  if (operation === "files.live_presence") {
    return { published: true };
  }

  if (operation === "files.live_checkpoint") {
    session.savedText = session.text;
    session.baseRevision = String(Number(session.baseRevision) + 1);
    return {
      checkpointed: true,
      merged_outside: false,
      base_revision: session.baseRevision,
      text: session.text,
      doc_version: session.docVersion,
      last_applied_edit_id: session.lastAppliedEditId,
      dirty: false,
      no_eligible_writer: false,
      message: null,
    };
  }

  if (operation === "files.live_leave") {
    if (session.timer !== null) {
      clearInterval(session.timer);
      session.timer = null;
    }
    const ans = {
      text: session.text,
      saved_text: session.savedText,
      dirty: session.text !== session.savedText,
      closed: true,
      message: null,
    };
    sessions.delete(entryId);
    return ans;
  }

  return undefined;
}

export function liveFileWatch(
  rawInput: unknown,
  emit: (event: Record<string, unknown>) => void,
): () => void {
  const input = (rawInput ?? {}) as Record<string, unknown>;
  const target = (input.target ?? {}) as { domain?: string };
  const entryId = String(input.entry_id ?? "");
  const session = getOrCreate(target.domain ?? "alpha", entryId);
  session.listeners.add(emit);

  // Move Marta's cursor & add a single collaborative note once so visual inspection shows live
  // co-editing with cursors and selections in real time.
  if (session.timer === null) {
    session.timer = setInterval(() => {
      session.step += 1;
      const len = session.text.length;
      if (session.step === 1 && !session.text.includes("— Marta")) {
        const note = "\n\n(Marta: sprawdziłam ten akapit — wygląda dobrze!)";
        session.text += note;
        session.docVersion += 1;
        session.peers[0] = {
          ...session.peers[0],
          anchor: Math.max(0, session.text.length - note.length + 2),
          head: session.text.length,
          updated_at_ms: Date.now(),
        };
        broadcast(session, true);
      } else {
        const head = len > 12 ? (session.step * 7) % Math.max(1, len - 4) : len;
        session.peers[0] = {
          ...session.peers[0],
          anchor: Math.max(0, head - 8),
          head,
          updated_at_ms: Date.now(),
        };
        broadcast(session, false);
      }
    }, 1500);
  }

  return () => {
    session.listeners.delete(emit);
    if (session.listeners.size === 0 && session.timer !== null) {
      clearInterval(session.timer);
      session.timer = null;
    }
  };
}
