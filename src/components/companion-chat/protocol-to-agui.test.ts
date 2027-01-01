import { EventType } from "@ag-ui/core";
import { describe, expect, it } from "vitest";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import { INITIAL_CHAT_STATE, PENDING_APPROVAL_EVENT, reduceAgUiEvents } from "./agui-reducer";
import { Protocol2ToAgUiAdapter } from "./protocol-to-agui";

function baseVm(overrides: Partial<CompanionTranscriptVm> = {}): CompanionTranscriptVm {
  return {
    threadId: "t-1",
    title: "Harbor chat",
    sequence: 1,
    runId: "run-1",
    runPhase: "idle",
    lastError: null,
    pending: null,
    reset: false,
    live: true,
    items: [],
    events: [],
    ...overrides,
  };
}

describe("Protocol2ToAgUiAdapter + reduceAgUiEvents (CV/AD-4, C2-REQ-11)", () => {
  it("converts an opening snapshot with messages, tool calls and pending approval into AG-UI events", () => {
    const adapter = new Protocol2ToAgUiAdapter();
    const events = adapter.adapt(
      baseVm({
        reset: true,
        sequence: 10,
        runPhase: "waiting",
        pending: {
          requestId: "req-1",
          kind: "approval",
          label: "command",
          prompt: "rm -rf /tmp/build",
          atMs: 500,
        },
        items: [
          {
            kind: "message",
            id: "u1",
            role: "user",
            text: "Clean the build",
            streaming: false,
            atMs: 100,
            inherited: false,
            attachments: [],
          },
          {
            kind: "tool_call",
            tool: {
              id: "tc-1",
              name: "command_execution",
              title: "ls -la",
              status: "completed",
              atMs: 200,
            },
          },
          {
            kind: "message",
            id: "a1",
            role: "assistant",
            text: "Checking the directory first.",
            streaming: false,
            atMs: 300,
            inherited: false,
            attachments: [],
          },
        ],
      }),
    );

    expect(events.map((e) => e.type)).toEqual([
      EventType.MESSAGES_SNAPSHOT,
      EventType.STATE_SNAPSHOT,
    ]);

    const state = reduceAgUiEvents(INITIAL_CHAT_STATE, events);
    expect(state.title).toBe("Harbor chat");
    expect(state.runPhase).toBe("waiting");
    expect(state.pending?.requestId).toBe("req-1");
    expect(state.pending?.prompt).toBe("rm -rf /tmp/build");
    expect(state.entries).toHaveLength(3);
    expect(state.entries[0]).toMatchObject({
      kind: "message",
      role: "user",
      text: "Clean the build",
    });
    expect(state.entries[1]).toMatchObject({
      kind: "tool",
      id: "tc-1",
      name: "command_execution",
      title: "ls -la",
      status: "completed",
    });
    expect(state.entries[2]).toMatchObject({
      kind: "message",
      role: "assistant",
      text: "Checking the directory first.",
      streaming: false,
    });
  });

  it("streams incremental message_updated events into TEXT_MESSAGE_START/CONTENT/END", () => {
    const adapter = new Protocol2ToAgUiAdapter();
    let state = reduceAgUiEvents(
      INITIAL_CHAT_STATE,
      adapter.adapt(baseVm({ reset: true, sequence: 1, runPhase: "running" })),
    );

    const chunk1 = adapter.adapt(
      baseVm({
        sequence: 2,
        runPhase: "running",
        events: [
          {
            sequence: 2,
            delta: {
              kind: "message_updated",
              id: "m-stream",
              role: "assistant",
              text: "Hello ",
              streaming: true,
              atMs: 10,
            },
          },
        ],
      }),
    );
    expect(chunk1.map((e) => e.type)).toEqual([
      EventType.TEXT_MESSAGE_START,
      EventType.TEXT_MESSAGE_CONTENT,
      EventType.STATE_SNAPSHOT,
    ]);
    state = reduceAgUiEvents(state, chunk1);
    expect(state.entries[0]).toMatchObject({
      kind: "message",
      id: "m-stream",
      text: "Hello ",
      streaming: true,
    });

    const chunk2 = adapter.adapt(
      baseVm({
        sequence: 3,
        runPhase: "completed",
        events: [
          {
            sequence: 3,
            delta: {
              kind: "message_updated",
              id: "m-stream",
              role: "assistant",
              text: "Hello world!",
              streaming: false,
              atMs: 10,
            },
          },
          {
            sequence: 4,
            delta: { kind: "run_state", runId: "run-1", phase: "completed", error: null },
          },
        ],
      }),
    );
    expect(chunk2.map((e) => e.type)).toEqual([
      EventType.TEXT_MESSAGE_CONTENT,
      EventType.TEXT_MESSAGE_END,
      EventType.RUN_FINISHED,
      EventType.STATE_SNAPSHOT,
    ]);
    state = reduceAgUiEvents(state, chunk2);
    expect(state.entries[0]).toMatchObject({
      kind: "message",
      id: "m-stream",
      text: "Hello world!",
      streaming: false,
    });
    expect(state.runPhase).toBe("completed");
  });

  it("emits suffix-only deltas for whole-item message_updated events", () => {
    const adapter = new Protocol2ToAgUiAdapter();
    let state = reduceAgUiEvents(
      INITIAL_CHAT_STATE,
      adapter.adapt(baseVm({ reset: true, sequence: 1 })),
    );

    const first = adapter.adapt(
      baseVm({
        sequence: 2,
        runPhase: "running",
        events: [
          {
            sequence: 2,
            delta: {
              kind: "message_updated",
              id: "m-whole",
              role: "assistant",
              text: "Part 1. ",
              streaming: true,
              atMs: 10,
            },
          },
        ],
      }),
    );
    state = reduceAgUiEvents(state, first);

    const second = adapter.adapt(
      baseVm({
        sequence: 3,
        runPhase: "completed",
        events: [
          {
            sequence: 3,
            delta: {
              kind: "message_updated",
              id: "m-whole",
              role: "assistant",
              text: "Part 1. Part 2.",
              streaming: false,
              atMs: 20,
            },
          },
        ],
      }),
    );
    state = reduceAgUiEvents(state, second);
    expect(state.entries).toHaveLength(1);
    expect(state.entries[0]).toMatchObject({
      kind: "message",
      text: "Part 1. Part 2.",
      streaming: false,
    });
  });

  it("replaces message text when message_updated does not begin with previous text (redaction or correction)", () => {
    const adapter = new Protocol2ToAgUiAdapter();
    let state = reduceAgUiEvents(
      INITIAL_CHAT_STATE,
      adapter.adapt(baseVm({ reset: true, sequence: 1, runPhase: "running" })),
    );

    state = reduceAgUiEvents(
      state,
      adapter.adapt(
        baseVm({
          sequence: 2,
          runPhase: "running",
          events: [
            {
              sequence: 2,
              delta: {
                kind: "message_updated",
                id: "m-redact",
                role: "assistant",
                text: "Token is sk-part1",
                streaming: true,
                atMs: 10,
              },
            },
          ],
        }),
      ),
    );
    expect(state.entries[0]).toMatchObject({ kind: "message", text: "Token is sk-part1" });

    // Redaction replaces the token; text no longer starts with previous string.
    state = reduceAgUiEvents(
      state,
      adapter.adapt(
        baseVm({
          sequence: 3,
          runPhase: "running",
          events: [
            {
              sequence: 3,
              delta: {
                kind: "message_updated",
                id: "m-redact",
                role: "assistant",
                text: "Token is [REDACTED]",
                streaming: true,
                atMs: 20,
              },
            },
          ],
        }),
      ),
    );
    expect(state.entries[0]).toMatchObject({
      kind: "message",
      text: "Token is [REDACTED]",
      streaming: true,
    });

    // Subsequent streaming continues after replacement.
    state = reduceAgUiEvents(
      state,
      adapter.adapt(
        baseVm({
          sequence: 4,
          runPhase: "completed",
          events: [
            {
              sequence: 4,
              delta: {
                kind: "message_updated",
                id: "m-redact",
                role: "assistant",
                text: "Token is [REDACTED] — rotated.",
                streaming: false,
                atMs: 30,
              },
            },
          ],
        }),
      ),
    );
    expect(state.entries[0]).toMatchObject({
      kind: "message",
      text: "Token is [REDACTED] — rotated.",
      streaming: false,
    });
  });

  it("emits TOOL_CALL_START, TOOL_CALL_END, TOOL_CALL_RESULT and CUSTOM pending approval", () => {
    const adapter = new Protocol2ToAgUiAdapter();
    let state = reduceAgUiEvents(
      INITIAL_CHAT_STATE,
      adapter.adapt(baseVm({ reset: true, sequence: 1 })),
    );

    const toolStart = adapter.adapt(
      baseVm({
        sequence: 2,
        runPhase: "running",
        events: [
          {
            sequence: 2,
            delta: {
              kind: "tool_call_updated",
              tool: {
                id: "tc-9",
                name: "file_change",
                title: "Edit notes.md",
                status: "running",
                atMs: 100,
              },
            },
          },
        ],
      }),
    );
    expect(toolStart.some((e) => e.type === EventType.TOOL_CALL_START)).toBe(true);
    state = reduceAgUiEvents(state, toolStart);
    expect(state.entries[0]).toMatchObject({
      kind: "tool",
      status: "running",
      title: "Edit notes.md",
    });

    const toolDone = adapter.adapt(
      baseVm({
        sequence: 3,
        runPhase: "waiting",
        pending: {
          requestId: "req-9",
          kind: "approval",
          label: "file",
          prompt: "Write README.md",
          atMs: 110,
        },
        events: [
          {
            sequence: 3,
            delta: {
              kind: "tool_call_updated",
              tool: {
                id: "tc-9",
                name: "file_change",
                title: "Edit notes.md",
                status: "completed",
                atMs: 105,
              },
            },
          },
          {
            sequence: 4,
            delta: {
              kind: "pending_approval",
              pending: {
                requestId: "req-9",
                kind: "approval",
                label: "file",
                prompt: "Write README.md",
                atMs: 110,
              },
            },
          },
        ],
      }),
    );
    expect(toolDone.some((e) => e.type === EventType.TOOL_CALL_END)).toBe(true);
    expect(toolDone.some((e) => e.type === EventType.TOOL_CALL_RESULT)).toBe(true);
    expect(
      toolDone.some((e) => e.type === EventType.CUSTOM && e.name === PENDING_APPROVAL_EVENT),
    ).toBe(true);
    state = reduceAgUiEvents(state, toolDone);
    expect(state.entries[0]).toMatchObject({ kind: "tool", status: "completed" });
    expect(state.pending?.requestId).toBe("req-9");
  });

  it("preserves ChatViewState identity on idle incremental replies with unchanged metadata", () => {
    const adapter = new Protocol2ToAgUiAdapter();
    const pending = {
      requestId: "req-1",
      kind: "approval" as const,
      label: "file",
      prompt: "Write notes.md",
      atMs: 50,
    };
    const state = reduceAgUiEvents(
      INITIAL_CHAT_STATE,
      adapter.adapt(
        baseVm({
          reset: true,
          sequence: 5,
          runId: "run-5",
          runPhase: "waiting",
          pending,
        }),
      ),
    );

    const idleEvents = adapter.adapt(
      baseVm({
        reset: false,
        sequence: 5,
        runId: "run-5",
        runPhase: "waiting",
        pending: { ...pending },
        events: [],
      }),
    );
    const next = reduceAgUiEvents(state, idleEvents);
    expect(next).toBe(state);
  });
});
