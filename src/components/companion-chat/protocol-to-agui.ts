/**
 * Protocol 2 → AG-UI event adapter (CV/AD-4, C2-REQ-11).
 *
 * Turns keeper's `companion.transcript` view models (`CompanionTranscriptVm`, decoded
 * from T3 Code orchestration protocol 2) into standard `@ag-ui/core` `Event`
 * objects so the chat view renders AG-UI events and stays decoupled from T3's
 * wire format.
 */
import { type Event as AgUiEvent, EventType, type Message } from "@ag-ui/core";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import type { TranscriptDeltaVm } from "@/lib/ipc/gen/TranscriptDeltaVm";
import type { TranscriptItemVm } from "@/lib/ipc/gen/TranscriptItemVm";
import { ERROR_ITEM_EVENT, PENDING_APPROVAL_EVENT } from "./agui-reducer";

function messagesFromItems(items: readonly TranscriptItemVm[]): Message[] {
  const messages: Message[] = [];
  for (const item of items) {
    switch (item.kind) {
      case "message":
        if (item.role === "user") {
          messages.push({
            id: item.id,
            role: "user",
            content: item.text,
            metadata: {
              inherited: item.inherited,
              attachments: item.attachments,
              atMs: item.atMs,
            },
          });
        } else {
          messages.push({
            id: item.id,
            role: "assistant",
            content: item.text,
            metadata: {
              streaming: item.streaming,
              inherited: item.inherited,
              attachments: item.attachments,
              atMs: item.atMs,
            },
          });
        }
        break;
      case "tool_call": {
        const { tool } = item;
        messages.push({
          id: `tool-host:${tool.id}`,
          role: "assistant",
          toolCalls: [
            {
              id: tool.id,
              type: "function",
              function: {
                name: tool.name,
                arguments: tool.title ?? "",
              },
              metadata: {
                title: tool.title,
                status: tool.status,
                atMs: tool.atMs,
              },
            },
          ],
        });
        if (
          tool.status === "completed" ||
          tool.status === "failed" ||
          tool.status === "cancelled"
        ) {
          messages.push({
            id: `tool-result:${tool.id}`,
            role: "tool",
            toolCallId: tool.id,
            content: tool.title ?? tool.name,
            error: tool.status === "failed" ? (tool.title ?? "Failed") : undefined,
          });
        }
        break;
      }
      case "error":
        messages.push({
          id: item.id,
          role: "activity",
          activityType: ERROR_ITEM_EVENT,
          content: { message: item.message, atMs: item.atMs },
        });
        break;
      case "pending_approval":
        // Pending approval travels via STATE_SNAPSHOT and CUSTOM so it never
        // appears as a message or approval button in the timeline.
        break;
    }
  }
  return messages;
}

/**
 * Stateful per-thread adapter converting protocol 2 `CompanionTranscriptVm` snapshots
 * and incremental deltas into standard `@ag-ui/core` events.
 */
export class Protocol2ToAgUiAdapter {
  /** Text length already emitted per message id (for whole-item updates). */
  private readonly seenText = new Map<string, string>();
  /** Messages currently open (between TEXT_MESSAGE_START and TEXT_MESSAGE_END). */
  private readonly openMessages = new Set<string>();
  /** Tool calls already started via TOOL_CALL_START. */
  private readonly startedTools = new Set<string>();
  /** Tool calls already closed via TOOL_CALL_END. */
  private readonly endedTools = new Set<string>();

  /** Convert one `companion.transcript` answer into ordered AG-UI events. */
  adapt(vm: CompanionTranscriptVm): AgUiEvent[] {
    const events: AgUiEvent[] = [];

    if (vm.reset) {
      this.seenText.clear();
      this.openMessages.clear();
      this.startedTools.clear();
      this.endedTools.clear();

      for (const item of vm.items) {
        if (item.kind === "message") {
          this.seenText.set(item.id, item.text);
          if (item.streaming) {
            this.openMessages.add(item.id);
          }
        } else if (item.kind === "tool_call") {
          this.startedTools.add(item.tool.id);
          if (
            item.tool.status === "completed" ||
            item.tool.status === "failed" ||
            item.tool.status === "cancelled"
          ) {
            this.endedTools.add(item.tool.id);
          }
        }
      }

      events.push({
        type: EventType.MESSAGES_SNAPSHOT,
        messages: messagesFromItems(vm.items),
      });

      events.push({
        type: EventType.STATE_SNAPSHOT,
        snapshot: {
          title: vm.title,
          runId: vm.runId,
          runPhase: vm.runPhase,
          live: vm.live,
          lastError: vm.lastError,
          pending: vm.pending,
        },
      });

      return events;
    }

    // Incremental batch: convert each protocol 2 delta into AG-UI events.
    for (const entry of vm.events) {
      this.adaptDelta(vm.threadId, entry.delta, events);
    }

    // Keep live/title/runPhase/pending metadata in sync after incremental deltas.
    events.push({
      type: EventType.STATE_SNAPSHOT,
      snapshot: {
        title: vm.title,
        runId: vm.runId,
        runPhase: vm.runPhase,
        live: vm.live,
        lastError: vm.lastError,
        pending: vm.pending,
      },
    });

    return events;
  }

  private adaptDelta(threadId: string, delta: TranscriptDeltaVm, out: AgUiEvent[]): void {
    switch (delta.kind) {
      case "run_state": {
        const runId = delta.runId || "run";
        if (delta.phase === "running" || delta.phase === "waiting") {
          out.push({
            type: EventType.RUN_STARTED,
            threadId,
            runId,
          });
        } else if (delta.phase === "failed") {
          out.push({
            type: EventType.RUN_ERROR,
            message: delta.error ?? "The run failed.",
          });
        } else if (delta.phase === "interrupted") {
          out.push({
            type: EventType.RUN_FINISHED,
            threadId,
            runId,
            outcome: { type: "cancelled" },
          });
        } else if (delta.phase === "completed" || delta.phase === "idle") {
          out.push({
            type: EventType.RUN_FINISHED,
            threadId,
            runId,
            outcome: { type: "success" },
          });
        }
        break;
      }

      case "message_updated": {
        const role = delta.role === "user" ? "user" : "assistant";
        const prev = this.seenText.get(delta.id);
        if (prev === undefined) {
          out.push({
            type: EventType.TEXT_MESSAGE_START,
            messageId: delta.id,
            role,
          });
          this.openMessages.add(delta.id);
          if (delta.text.length > 0) {
            out.push({
              type: EventType.TEXT_MESSAGE_CONTENT,
              messageId: delta.id,
              delta: delta.text,
            });
          }
          this.seenText.set(delta.id, delta.text);
        } else if (delta.text.startsWith(prev) && delta.text.length > prev.length) {
          const suffix = delta.text.slice(prev.length);
          out.push({
            type: EventType.TEXT_MESSAGE_CONTENT,
            messageId: delta.id,
            delta: suffix,
          });
          this.seenText.set(delta.id, delta.text);
        }
        if (!delta.streaming && this.openMessages.has(delta.id)) {
          out.push({
            type: EventType.TEXT_MESSAGE_END,
            messageId: delta.id,
          });
          this.openMessages.delete(delta.id);
        }
        break;
      }

      case "text_delta": {
        const prev = this.seenText.get(delta.messageId);
        if (prev === undefined) {
          out.push({
            type: EventType.TEXT_MESSAGE_START,
            messageId: delta.messageId,
            role: "assistant",
          });
          this.openMessages.add(delta.messageId);
          this.seenText.set(delta.messageId, "");
        }
        if (delta.chunk.length > 0) {
          const current = this.seenText.get(delta.messageId) ?? "";
          // Avoid duplicating overlapping bytes if a delta repeats part of the prefix.
          const append =
            delta.offset < current.length
              ? delta.chunk.slice(Math.max(0, current.length - delta.offset))
              : delta.chunk;
          if (append.length > 0) {
            out.push({
              type: EventType.TEXT_MESSAGE_CONTENT,
              messageId: delta.messageId,
              delta: append,
            });
            this.seenText.set(delta.messageId, current + append);
          }
        }
        if (delta.done && this.openMessages.has(delta.messageId)) {
          out.push({
            type: EventType.TEXT_MESSAGE_END,
            messageId: delta.messageId,
          });
          this.openMessages.delete(delta.messageId);
        }
        break;
      }

      case "tool_call_updated": {
        const { tool } = delta;
        if (!this.startedTools.has(tool.id)) {
          this.startedTools.add(tool.id);
          out.push({
            type: EventType.TOOL_CALL_START,
            toolCallId: tool.id,
            toolCallName: tool.name,
            metadata: {
              title: tool.title,
              status: tool.status,
              atMs: tool.atMs,
            },
          });
          if (tool.title) {
            out.push({
              type: EventType.TOOL_CALL_ARGS,
              toolCallId: tool.id,
              delta: tool.title,
            });
          }
        } else {
          // Re-emit TOOL_CALL_START with updated metadata so status/title updates apply.
          out.push({
            type: EventType.TOOL_CALL_START,
            toolCallId: tool.id,
            toolCallName: tool.name,
            metadata: {
              title: tool.title,
              status: tool.status,
              atMs: tool.atMs,
            },
          });
        }
        const terminal =
          tool.status === "completed" || tool.status === "failed" || tool.status === "cancelled";
        if (terminal && !this.endedTools.has(tool.id)) {
          this.endedTools.add(tool.id);
          out.push({
            type: EventType.TOOL_CALL_END,
            toolCallId: tool.id,
            metadata: { status: tool.status },
          });
          out.push({
            type: EventType.TOOL_CALL_RESULT,
            messageId: `tool-result:${tool.id}`,
            toolCallId: tool.id,
            role: "tool",
            content: tool.title ?? tool.name,
            metadata: { status: tool.status },
          });
        }
        break;
      }

      case "pending_approval": {
        out.push({
          type: EventType.CUSTOM,
          name: PENDING_APPROVAL_EVENT,
          value: delta.pending,
        });
        break;
      }

      case "error": {
        out.push({
          type: EventType.CUSTOM,
          name: ERROR_ITEM_EVENT,
          value: {
            id: delta.id,
            message: delta.message,
            atMs: delta.atMs,
          },
        });
        break;
      }
    }
  }
}
