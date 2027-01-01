/**
 * Pure AG-UI event reducer for the companion chat view (CV/AD-4, C2-REQ-11).
 *
 * Consumes standard `@ag-ui/core` `Event` values only and knows nothing about
 * T3's protocol 2 wire format. Another agent server plugs in by supplying its
 * own adapter that emits `@ag-ui/core` events.
 */
import { type Event as AgUiEvent, contentToText, EventType, type Message } from "@ag-ui/core";

export type ChatRunPhase = "idle" | "running" | "waiting" | "completed" | "interrupted" | "failed";

export type ChatToolStatus = "pending" | "running" | "completed" | "failed" | "cancelled";

export interface ChatPendingApproval {
  requestId: string;
  kind: "approval" | "question";
  label: string | null;
  prompt: string | null;
  atMs: number;
}

export type ChatEntry =
  | {
      kind: "message";
      id: string;
      role: "user" | "assistant";
      text: string;
      streaming: boolean;
      inherited: boolean;
      attachments: string[];
    }
  | {
      kind: "tool";
      id: string;
      name: string;
      title: string | null;
      status: ChatToolStatus;
      args: string;
      result: string | null;
    }
  | {
      kind: "error";
      id: string;
      message: string;
    };

export interface ChatViewState {
  title: string;
  runId: string | null;
  runPhase: ChatRunPhase;
  live: boolean;
  lastError: string | null;
  pending: ChatPendingApproval | null;
  entries: ChatEntry[];
}

export const INITIAL_CHAT_STATE: ChatViewState = {
  title: "",
  runId: null,
  runPhase: "idle",
  live: false,
  lastError: null,
  pending: null,
  entries: [],
};

/** Name of the AG-UI `CUSTOM` event carrying a pending approval or question. */
export const PENDING_APPROVAL_EVENT = "companion.pending_approval";

/** Name of the AG-UI `CUSTOM` event carrying a non-fatal error item. */
export const ERROR_ITEM_EVENT = "companion.error_item";

/**
 * Name of the AG-UI `CUSTOM` event replacing an existing message's full text
 * (e.g. when redaction masks a split secret or T3 corrects earlier wording).
 */
export const MESSAGE_REPLACE_EVENT = "companion.message_replace";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function asRunPhase(value: unknown): ChatRunPhase | null {
  switch (value) {
    case "idle":
    case "running":
    case "waiting":
    case "completed":
    case "interrupted":
    case "failed":
      return value;
    default:
      return null;
  }
}

function asToolStatus(value: unknown): ChatToolStatus {
  switch (value) {
    case "pending":
    case "running":
    case "completed":
    case "failed":
    case "cancelled":
      return value;
    default:
      return "running";
  }
}

function parsePending(value: unknown): ChatPendingApproval | null {
  if (!isRecord(value)) return null;
  if (typeof value.requestId !== "string" || value.requestId.length === 0) return null;
  return {
    requestId: value.requestId,
    kind: value.kind === "question" ? "question" : "approval",
    label: typeof value.label === "string" ? value.label : null,
    prompt: typeof value.prompt === "string" ? value.prompt : null,
    atMs: typeof value.atMs === "number" ? value.atMs : 0,
  };
}

function entriesFromMessages(messages: readonly Message[]): ChatEntry[] {
  const entries: ChatEntry[] = [];
  const toolIndexById = new Map<string, number>();

  for (const msg of messages) {
    const meta = isRecord(msg.metadata) ? msg.metadata : {};
    if (msg.role === "user") {
      entries.push({
        kind: "message",
        id: msg.id,
        role: "user",
        text: contentToText(msg.content),
        streaming: false,
        inherited: meta.inherited === true,
        attachments: Array.isArray(meta.attachments)
          ? meta.attachments.filter((a): a is string => typeof a === "string")
          : [],
      });
    } else if (msg.role === "assistant") {
      if (typeof msg.content === "string" && (msg.content.length > 0 || !msg.toolCalls?.length)) {
        entries.push({
          kind: "message",
          id: msg.id,
          role: "assistant",
          text: msg.content,
          streaming: meta.streaming === true,
          inherited: meta.inherited === true,
          attachments: Array.isArray(meta.attachments)
            ? meta.attachments.filter((a): a is string => typeof a === "string")
            : [],
        });
      }
      if (Array.isArray(msg.toolCalls)) {
        for (const call of msg.toolCalls) {
          const callMeta = isRecord(call.metadata) ? call.metadata : {};
          const idx = entries.length;
          toolIndexById.set(call.id, idx);
          entries.push({
            kind: "tool",
            id: call.id,
            name: call.function.name,
            title: typeof callMeta.title === "string" ? callMeta.title : null,
            status: asToolStatus(callMeta.status),
            args: call.function.arguments,
            result: null,
          });
        }
      }
    } else if (msg.role === "tool") {
      const idx = toolIndexById.get(msg.toolCallId);
      const resultText = contentToText(msg.content);
      if (idx !== undefined) {
        const existing = entries[idx];
        if (existing?.kind === "tool") {
          entries[idx] = {
            ...existing,
            status: msg.error
              ? "failed"
              : existing.status === "running"
                ? "completed"
                : existing.status,
            result: msg.error ?? (resultText.length > 0 ? resultText : existing.result),
          };
        }
      }
    } else if (msg.role === "activity" && msg.activityType === ERROR_ITEM_EVENT) {
      const message = typeof msg.content.message === "string" ? msg.content.message : "";
      if (message.length > 0) {
        entries.push({ kind: "error", id: msg.id, message });
      }
    }
  }

  return entries;
}

function samePending(left: ChatPendingApproval | null, right: ChatPendingApproval | null): boolean {
  if (left === right) return true;
  if (left === null || right === null) return false;
  return (
    left.requestId === right.requestId &&
    left.kind === right.kind &&
    left.label === right.label &&
    left.prompt === right.prompt &&
    left.atMs === right.atMs
  );
}

/** Reduce a single `@ag-ui/core` event into the next immutable {@link ChatViewState}. */
export function reduceAgUiEvent(state: ChatViewState, event: AgUiEvent): ChatViewState {
  switch (event.type) {
    case EventType.MESSAGES_SNAPSHOT:
      return {
        ...state,
        entries: entriesFromMessages(event.messages),
      };

    case EventType.STATE_SNAPSHOT: {
      if (!isRecord(event.snapshot)) return state;
      const snap = event.snapshot;
      const title = typeof snap.title === "string" ? snap.title : state.title;
      const runId =
        typeof snap.runId === "string" ? snap.runId : snap.runId === null ? null : state.runId;
      const runPhase = asRunPhase(snap.runPhase) ?? state.runPhase;
      const live = typeof snap.live === "boolean" ? snap.live : state.live;
      const lastError =
        typeof snap.lastError === "string"
          ? snap.lastError
          : snap.lastError === null
            ? null
            : state.lastError;
      const pending = "pending" in snap ? parsePending(snap.pending) : state.pending;
      const pendingUnchanged = samePending(pending, state.pending);
      if (
        title === state.title &&
        runId === state.runId &&
        runPhase === state.runPhase &&
        live === state.live &&
        lastError === state.lastError &&
        pendingUnchanged
      ) {
        return state;
      }
      return {
        ...state,
        title,
        runId,
        runPhase,
        live,
        lastError,
        pending: pendingUnchanged ? state.pending : pending,
      };
    }

    case EventType.RUN_STARTED:
      return {
        ...state,
        runId: event.runId,
        runPhase: state.pending !== null ? "waiting" : "running",
        lastError: null,
      };

    case EventType.RUN_FINISHED: {
      const outcomeType = isRecord(event.outcome) ? event.outcome.type : undefined;
      const runPhase: ChatRunPhase =
        outcomeType === "cancelled"
          ? "interrupted"
          : outcomeType === "interrupt"
            ? "waiting"
            : "completed";
      return {
        ...state,
        runId: event.runId,
        runPhase,
      };
    }

    case EventType.RUN_ERROR:
      return {
        ...state,
        runPhase: "failed",
        lastError: event.message,
      };

    case EventType.TEXT_MESSAGE_START: {
      const role: "user" | "assistant" = event.role === "user" ? "user" : "assistant";
      const existingIdx = state.entries.findIndex(
        (entry) => entry.kind === "message" && entry.id === event.messageId,
      );
      if (existingIdx !== -1) {
        const next = [...state.entries];
        const current = next[existingIdx];
        if (current?.kind === "message") {
          next[existingIdx] = { ...current, streaming: role === "assistant" };
        }
        return { ...state, entries: next };
      }
      return {
        ...state,
        entries: [
          ...state.entries,
          {
            kind: "message",
            id: event.messageId,
            role,
            text: "",
            streaming: role === "assistant",
            inherited: false,
            attachments: [],
          },
        ],
      };
    }

    case EventType.TEXT_MESSAGE_CONTENT: {
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "message" && entry.id === event.messageId,
      );
      if (idx === -1) {
        return {
          ...state,
          entries: [
            ...state.entries,
            {
              kind: "message",
              id: event.messageId,
              role: "assistant",
              text: event.delta,
              streaming: true,
              inherited: false,
              attachments: [],
            },
          ],
        };
      }
      const next = [...state.entries];
      const current = next[idx];
      if (current?.kind === "message") {
        next[idx] = { ...current, text: current.text + event.delta };
      }
      return { ...state, entries: next };
    }

    case EventType.TEXT_MESSAGE_END: {
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "message" && entry.id === event.messageId,
      );
      if (idx === -1) return state;
      const next = [...state.entries];
      const current = next[idx];
      if (current?.kind === "message") {
        next[idx] = { ...current, streaming: false };
      }
      return { ...state, entries: next };
    }

    case EventType.TEXT_MESSAGE_CHUNK: {
      const messageId = event.messageId;
      if (!messageId) return state;
      const delta = event.delta ?? "";
      const role: "user" | "assistant" = event.role === "user" ? "user" : "assistant";
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "message" && entry.id === messageId,
      );
      if (idx === -1) {
        return {
          ...state,
          entries: [
            ...state.entries,
            {
              kind: "message",
              id: messageId,
              role,
              text: delta,
              streaming: role === "assistant",
              inherited: false,
              attachments: [],
            },
          ],
        };
      }
      const next = [...state.entries];
      const current = next[idx];
      if (current?.kind === "message") {
        next[idx] = { ...current, text: current.text + delta };
      }
      return { ...state, entries: next };
    }

    case EventType.TOOL_CALL_START: {
      const meta = isRecord(event.metadata) ? event.metadata : {};
      const title = typeof meta.title === "string" ? meta.title : null;
      const status = asToolStatus(meta.status);
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "tool" && entry.id === event.toolCallId,
      );
      if (idx !== -1) {
        const next = [...state.entries];
        const current = next[idx];
        if (current?.kind === "tool") {
          next[idx] = {
            ...current,
            name: event.toolCallName,
            title: title ?? current.title,
            status,
          };
        }
        return { ...state, entries: next };
      }
      return {
        ...state,
        entries: [
          ...state.entries,
          {
            kind: "tool",
            id: event.toolCallId,
            name: event.toolCallName,
            title,
            status,
            args: "",
            result: null,
          },
        ],
      };
    }

    case EventType.TOOL_CALL_ARGS: {
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "tool" && entry.id === event.toolCallId,
      );
      if (idx === -1) return state;
      const next = [...state.entries];
      const current = next[idx];
      if (current?.kind === "tool") {
        next[idx] = { ...current, args: current.args + event.delta };
      }
      return { ...state, entries: next };
    }

    case EventType.TOOL_CALL_END: {
      const meta = isRecord(event.metadata) ? event.metadata : {};
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "tool" && entry.id === event.toolCallId,
      );
      if (idx === -1) return state;
      const next = [...state.entries];
      const current = next[idx];
      if (current?.kind === "tool") {
        const status =
          typeof meta.status === "string"
            ? asToolStatus(meta.status)
            : current.status === "running" || current.status === "pending"
              ? "completed"
              : current.status;
        next[idx] = { ...current, status };
      }
      return { ...state, entries: next };
    }

    case EventType.TOOL_CALL_RESULT: {
      const meta = isRecord(event.metadata) ? event.metadata : {};
      const idx = state.entries.findIndex(
        (entry) => entry.kind === "tool" && entry.id === event.toolCallId,
      );
      if (idx === -1) return state;
      const next = [...state.entries];
      const current = next[idx];
      if (current?.kind === "tool") {
        const resultText = contentToText(event.content);
        next[idx] = {
          ...current,
          status:
            typeof meta.status === "string"
              ? asToolStatus(meta.status)
              : current.status === "running"
                ? "completed"
                : current.status,
          result: resultText.length > 0 ? resultText : current.result,
        };
      }
      return { ...state, entries: next };
    }

    case EventType.CUSTOM: {
      if (event.name === PENDING_APPROVAL_EVENT) {
        const pending = parsePending(event.value);
        return {
          ...state,
          pending,
          runPhase:
            pending !== null
              ? "waiting"
              : state.runPhase === "waiting"
                ? "running"
                : state.runPhase,
        };
      }
      if (event.name === ERROR_ITEM_EVENT && isRecord(event.value)) {
        const id =
          typeof event.value.id === "string" ? event.value.id : `err-${state.entries.length}`;
        const message = typeof event.value.message === "string" ? event.value.message : "";
        if (message.length === 0) return state;
        if (state.entries.some((entry) => entry.kind === "error" && entry.id === id)) {
          return { ...state, lastError: message };
        }
        return {
          ...state,
          lastError: message,
          entries: [...state.entries, { kind: "error", id, message }],
        };
      }
      if (event.name === MESSAGE_REPLACE_EVENT && isRecord(event.value)) {
        const messageId = typeof event.value.messageId === "string" ? event.value.messageId : "";
        const text = typeof event.value.text === "string" ? event.value.text : "";
        const role: "user" | "assistant" = event.value.role === "user" ? "user" : "assistant";
        const streaming = event.value.streaming === true;
        if (messageId.length === 0) return state;
        const idx = state.entries.findIndex(
          (entry) => entry.kind === "message" && entry.id === messageId,
        );
        if (idx === -1) {
          return {
            ...state,
            entries: [
              ...state.entries,
              {
                kind: "message",
                id: messageId,
                role,
                text,
                streaming,
                inherited: false,
                attachments: [],
              },
            ],
          };
        }
        const next = [...state.entries];
        const current = next[idx];
        if (current?.kind === "message") {
          next[idx] = { ...current, text, streaming };
        }
        return { ...state, entries: next };
      }
      return state;
    }

    default:
      return state;
  }
}

export function reduceAgUiEvents(
  state: ChatViewState,
  events: readonly AgUiEvent[],
): ChatViewState {
  let next = state;
  for (const event of events) {
    next = reduceAgUiEvent(next, event);
  }
  return next;
}
