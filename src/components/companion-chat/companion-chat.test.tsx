import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { countNow } from "@/lib/close-edits";
import { writeAllNow } from "@/lib/draft-writes";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import { CompanionChat, type CompanionChatHandle, UNKNOWN_CHAT_AUDIENCE } from "./companion-chat";
import {
  clearAllChatDraftsForTest,
  clearAppliedHandovers,
  clearChatDraft,
  clearPendingSend,
} from "./draft-storage";

// Node 25+ defines a global `localStorage` without `--localstorage-file` that shadows jsdom's.
const jsdomWindow = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (
  typeof window !== "undefined" &&
  typeof window.localStorage?.getItem !== "function" &&
  jsdomWindow?.localStorage
) {
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: jsdomWindow.localStorage,
  });
}

const mockCall = vi.hoisted(() => vi.fn());
const mockCompanionOpen = vi.hoisted(() => vi.fn(async () => true));

vi.mock("@/lib/core", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/core")>();
  return {
    ...actual,
    coreClient: () => ({
      call: mockCall,
      watch: vi.fn(),
      describe: vi.fn(),
    }),
  };
});

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    companionOpen: mockCompanionOpen,
  };
});

function snapshotVm(overrides: Partial<CompanionTranscriptVm> = {}): CompanionTranscriptVm {
  return {
    threadId: "t-chat",
    title: "Harbor plan",
    sequence: 10,
    runId: "run-1",
    runPhase: "idle",
    lastError: null,
    pending: null,
    reset: true,
    live: true,
    items: [],
    events: [],
    ...overrides,
  };
}

/** Deferred promise for scripted long-poll responses. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("CompanionChat (story 2.4)", () => {
  beforeEach(() => {
    mockCall.mockReset();
    mockCompanionOpen.mockClear();
    clearAllChatDraftsForTest();
    clearPendingSend("t-chat");
    clearAppliedHandovers("t-chat");
  });

  afterEach(() => {
    cleanup();
    clearAllChatDraftsForTest();
    clearPendingSend("t-chat");
    clearAppliedHandovers("t-chat");
  });

  it("streams text deltas, folds tool calls to a line, shows audience and supports stop", async () => {
    const poll1 = deferred<CompanionTranscriptVm>();
    const poll2 = deferred<CompanionTranscriptVm>();
    let transcriptCalls = 0;

    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript") {
        transcriptCalls += 1;
        if (transcriptCalls === 1) {
          return Promise.resolve(
            snapshotVm({
              runPhase: "running",
              items: [
                {
                  kind: "message",
                  id: "u1",
                  role: "user",
                  text: "Summarize the harbor file",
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
                    title: "Read 60-sessions/harbor.md",
                    status: "completed",
                    atMs: 105,
                  },
                },
              ],
            }),
          );
        }
        if (transcriptCalls === 2) return poll1.promise;
        return poll2.promise;
      }
      if (op === "companion.stop") {
        return Promise.resolve({ sequence: 20, input });
      }
      return Promise.reject(new Error(`unexpected op ${op}`));
    });

    render(<CompanionChat threadId="t-chat" />);

    // Audience line stands above the first message (CV/AD-8) and never claims privacy while unknown.
    expect(screen.getByTestId("companion-chat-audience")).toHaveTextContent(UNKNOWN_CHAT_AUDIENCE);
    await waitFor(() => {
      expect(screen.getByText("Summarize the harbor file")).toBeInTheDocument();
    });
    expect(screen.getByTestId("companion-chat-status")).toHaveTextContent("Working…");

    // Tool call is folded to a single line by default, expandable on click.
    const toolButton = screen.getByRole("button", { name: /Read 60-sessions\/harbor\.md/ });
    expect(toolButton).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toolButton);
    expect(toolButton).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText(/Tool: command_execution/)).toBeInTheDocument();

    // Stop button dispatches companion.stop while running.
    fireEvent.click(screen.getByTestId("companion-chat-stop"));
    await waitFor(() => {
      expect(mockCall).toHaveBeenCalledWith(
        "companion.stop",
        expect.objectContaining({ threadId: "t-chat", commandId: expect.any(String) }),
      );
    });

    // Deliver streaming whole-message updates over long poll.
    poll1.resolve(
      snapshotVm({
        reset: false,
        sequence: 11,
        runPhase: "running",
        events: [
          {
            sequence: 11,
            delta: {
              kind: "message_updated",
              id: "a1",
              role: "assistant",
              text: "First paragraph of the answer.",
              streaming: true,
              atMs: 110,
            },
          },
        ],
      }),
    );

    await waitFor(() => {
      expect(screen.getByText("First paragraph of the answer.")).toBeInTheDocument();
    });
    expect(screen.getByTestId("companion-chat-assistant-message")).toHaveAttribute(
      "data-streaming",
      "true",
    );

    poll2.resolve(
      snapshotVm({
        reset: false,
        sequence: 12,
        runPhase: "completed",
        events: [
          {
            sequence: 12,
            delta: {
              kind: "message_updated",
              id: "a1",
              role: "assistant",
              text: "First paragraph of the answer. Second sentence.",
              streaming: false,
              atMs: 110,
            },
          },
        ],
      }),
    );

    // Keep subsequent polls pending so the loop rests.
    mockCall.mockImplementation((op: string) => {
      if (op === "companion.transcript") return new Promise(() => {});
      return Promise.resolve({});
    });

    await waitFor(() => {
      expect(
        screen.getByText("First paragraph of the answer. Second sentence."),
      ).toBeInTheDocument();
    });
    expect(screen.getByTestId("companion-chat-assistant-message")).toHaveAttribute(
      "data-streaming",
      "false",
    );
  });

  it("renders a pending approval ONLY as a link into T3's own window, never an approve button", async () => {
    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(
          snapshotVm({
            runPhase: "waiting",
            pending: {
              requestId: "req-42",
              kind: "approval",
              label: "command",
              prompt: "git push origin main",
              atMs: 500,
            },
          }),
        );
      }
      return new Promise(() => {});
    });

    render(<CompanionChat threadId="t-chat" />);

    const banner = await screen.findByTestId("companion-chat-pending");
    expect(banner).toHaveTextContent("Approval needed in T3 Code");
    expect(banner).toHaveTextContent("git push origin main");

    // Never an approve/accept/decline/allow button inside keeper.
    for (const forbidden of [/approve/i, /accept/i, /decline/i, /allow/i, /deny/i]) {
      expect(screen.queryByRole("button", { name: forbidden })).toBeNull();
    }

    // Link opens T3's own window at this thread.
    fireEvent.click(screen.getByRole("button", { name: /Open in T3 Code/i }));
    await waitFor(() => {
      expect(mockCompanionOpen).toHaveBeenCalledWith({ threadId: "t-chat" });
    });
  });

  it("treats model and tool text strictly as data: zero HTML markup, links shown safely as text", async () => {
    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(
          snapshotVm({
            items: [
              {
                kind: "tool_call",
                tool: {
                  id: "tc-xss",
                  name: "<b>tool</b>",
                  title: '<img src="https://evil.example/p.png" onerror="alert(1)">',
                  status: "completed",
                  atMs: 100,
                },
              },
              {
                kind: "message",
                id: "a-xss",
                role: "assistant",
                text: '<script>alert("xss")</script>\n\nSee [docs](https://example.org/doc) and <a href="javascript:alert(1)">click</a>.',
                streaming: false,
                atMs: 110,
                inherited: false,
                attachments: [],
              },
            ],
          }),
        );
      }
      return new Promise(() => {});
    });

    const { container } = render(<CompanionChat threadId="t-chat" />);

    await waitFor(() => {
      expect(screen.getByTestId("companion-chat-assistant-message")).toBeInTheDocument();
    });

    // Zero rendered HTML tags from model/tool output.
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("a")).toBeNull();
    expect(container.querySelector("b")).toBeNull();

    // Characters and link URL remain readable as data.
    expect(container.textContent).toContain('<script>alert("xss")</script>');
    expect(container.textContent).toContain("https://example.org/doc");
    expect(container.textContent).toContain('<img src="https://evil.example/p.png"');
  });

  it("never auto-sends a draft, persists drafts across restart, and reuses one commandId on retry", async () => {
    let sendCalls = 0;
    const sentInputs: Array<Record<string, unknown>> = [];

    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(snapshotVm());
      }
      if (op === "companion.transcript") {
        return new Promise(() => {});
      }
      if (op === "companion.send") {
        sendCalls += 1;
        sentInputs.push(input);
        if (sendCalls === 1) {
          return Promise.reject({
            code: "UNAVAILABLE",
            reason: "not_running",
            message: "Connection dropped",
            retryable: true,
          });
        }
        return Promise.resolve({
          commandId: input.commandId,
          messageId: input.messageId,
          sequence: 55,
        });
      }
      return Promise.reject(new Error(`unexpected ${op}`));
    });

    // 1. Mount with an initialDraft: MUST NOT send automatically (INV-2, CV/AD-3).
    const firstRender = render(
      <CompanionChat threadId="t-chat" initialDraft="Prefilled comment draft" />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("companion-chat-input")).toHaveValue("Prefilled comment draft");
    });
    expect(sentInputs).toHaveLength(0);

    // 2. Edit draft, unmount and remount (restart): draft survives and still is NOT sent.
    fireEvent.change(screen.getByTestId("companion-chat-input"), {
      target: { value: "Survives restart" },
    });
    firstRender.unmount();

    render(<CompanionChat threadId="t-chat" />);
    await waitFor(() => {
      expect(screen.getByTestId("companion-chat-input")).toHaveValue("Survives restart");
    });
    expect(sentInputs).toHaveLength(0);

    // 3. Explicit Send fails on first attempt -> draft stays, Retry reuses the EXACT same commandId.
    fireEvent.click(screen.getByTestId("companion-chat-send"));
    await waitFor(() => {
      expect(screen.getByTestId("companion-chat-send-error")).toHaveTextContent(
        "Connection dropped",
      );
    });
    expect(screen.getByTestId("companion-chat-input")).toHaveValue("Survives restart");

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      expect(screen.getByTestId("companion-chat-input")).toHaveValue("");
    });

    expect(sentInputs).toHaveLength(2);
    expect(sentInputs[0]?.commandId).toBeTruthy();
    expect(sentInputs[1]?.commandId).toBe(sentInputs[0]?.commandId);
    expect(sentInputs[1]?.messageId).toBe(sentInputs[0]?.messageId);
    expect(sentInputs[1]?.text).toBe("Survives restart");
  });

  it("clears only what was sent and keeps text typed while a send is in flight", async () => {
    const send1 = deferred<{ commandId: string; messageId: string; sequence: number }>();
    const send2 = deferred<{ commandId: string; messageId: string; sequence: number }>();
    let sendCount = 0;

    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(snapshotVm());
      }
      if (op === "companion.transcript") return new Promise(() => {});
      if (op === "companion.send") {
        sendCount += 1;
        return sendCount === 1 ? send1.promise : send2.promise;
      }
      return Promise.reject(new Error(`unexpected ${op}`));
    });

    render(<CompanionChat threadId="t-chat" />);
    const input = await screen.findByTestId("companion-chat-input");

    // Case 1: user appends text after the sent message while it is in flight.
    fireEvent.change(input, { target: { value: "First message" } });
    fireEvent.click(screen.getByTestId("companion-chat-send"));
    fireEvent.change(input, { target: { value: "First message\nSecond thought" } });

    send1.resolve({ commandId: "c1", messageId: "c1", sequence: 20 });
    await waitFor(() => {
      expect(input).toHaveValue("Second thought");
    });

    // Case 2: user replaces the draft completely while a send is in flight.
    fireEvent.click(screen.getByTestId("companion-chat-send"));
    fireEvent.change(input, { target: { value: "Completely new draft" } });

    send2.resolve({ commandId: "c2", messageId: "c2", sequence: 21 });
    await waitFor(() => {
      expect(screen.getByTestId("companion-chat-send")).not.toBeDisabled();
    });
    expect(input).toHaveValue("Completely new draft");
  });

  it("puts initialDraft below a saved draft once and never twice for the same hand-over", async () => {
    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(snapshotVm());
      }
      return new Promise(() => {});
    });

    // Pre-existing saved draft on this thread.
    window.localStorage.setItem("keeper:companion-chat-draft:t-chat", "Saved thought");

    const view = render(
      <CompanionChat threadId="t-chat" initialDraft="Comment from line 4: clarify berth width" />,
    );
    const input = await screen.findByTestId("companion-chat-input");
    expect(input).toHaveValue("Saved thought\n\nComment from line 4: clarify berth width");

    // Re-rendering or remounting with the same hand-over never appends it twice.
    view.rerender(
      <CompanionChat threadId="t-chat" initialDraft="Comment from line 4: clarify berth width" />,
    );
    expect(input).toHaveValue("Saved thought\n\nComment from line 4: clarify berth width");

    view.unmount();
    render(
      <CompanionChat threadId="t-chat" initialDraft="Comment from line 4: clarify berth width" />,
    );
    expect(await screen.findByTestId("companion-chat-input")).toHaveValue(
      "Saved thought\n\nComment from line 4: clarify berth width",
    );
  });

  it("lets a host (story 1.5) hand text to an already-mounted chat via draftHandover prop or ref handle", async () => {
    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(snapshotVm());
      }
      return new Promise(() => {});
    });

    const chatRef = createRef<CompanionChatHandle>();
    const view = render(<CompanionChat ref={chatRef} threadId="t-chat" />);
    const input = await screen.findByTestId("companion-chat-input");

    fireEvent.change(input, { target: { value: "Draft in progress" } });

    // 1. Prop-based hand-over places text below the current draft once per id.
    view.rerender(
      <CompanionChat
        ref={chatRef}
        threadId="t-chat"
        draftHandover={{ id: "ho-1", text: "From file comment #1" }}
      />,
    );
    expect(input).toHaveValue("Draft in progress\n\nFrom file comment #1");

    // Same id again on rerender is ignored.
    view.rerender(
      <CompanionChat
        ref={chatRef}
        threadId="t-chat"
        draftHandover={{ id: "ho-1", text: "From file comment #1" }}
      />,
    );
    expect(input).toHaveValue("Draft in progress\n\nFrom file comment #1");

    // 2. Imperative ref hand-over also places text below and deduplicates by handoverId.
    act(() => {
      chatRef.current?.handOverDraft("From imperative comment #2", "ho-2");
      chatRef.current?.handOverDraft("From imperative comment #2", "ho-2");
    });
    expect(input).toHaveValue(
      "Draft in progress\n\nFrom file comment #1\n\nFrom imperative comment #2",
    );
  });

  it("auto-follows newest streamed text at the bottom, stays put when scrolled up, and jumps back down", async () => {
    const poll1 = deferred<CompanionTranscriptVm>();
    const poll2 = deferred<CompanionTranscriptVm>();
    let calls = 0;

    mockCall.mockImplementation((op: string) => {
      if (op === "companion.transcript") {
        calls += 1;
        if (calls === 1) return Promise.resolve(snapshotVm({ runPhase: "running" }));
        if (calls === 2) return poll1.promise;
        if (calls === 3) return poll2.promise;
        return new Promise(() => {});
      }
      return Promise.resolve({});
    });

    render(<CompanionChat threadId="t-chat" />);
    const timeline = await screen.findByTestId("companion-chat-timeline");

    // Simulate a scrollable timeline container.
    let scrollHeight = 500;
    Object.defineProperty(timeline, "clientHeight", { configurable: true, get: () => 200 });
    Object.defineProperty(timeline, "scrollHeight", {
      configurable: true,
      get: () => scrollHeight,
    });
    timeline.scrollTop = 300; // at bottom (500 - 300 - 200 === 0)

    // New streamed message arrives while at bottom -> follows to the new scrollHeight.
    scrollHeight = 800;
    poll1.resolve(
      snapshotVm({
        reset: false,
        sequence: 11,
        runPhase: "running",
        events: [
          {
            sequence: 11,
            delta: {
              kind: "message_updated",
              id: "a-scroll",
              role: "assistant",
              text: "First streamed paragraph.",
              streaming: true,
              atMs: 100,
            },
          },
        ],
      }),
    );

    await waitFor(() => {
      expect(screen.getByText("First streamed paragraph.")).toBeInTheDocument();
      // It follows in an effect, which may come after the text is in the page.
      expect(timeline.scrollTop).toBe(800);
    });
    expect(screen.queryByTestId("companion-chat-scroll-bottom")).toBeNull();

    // User scrolls up away from the bottom.
    timeline.scrollTop = 120;
    fireEvent.scroll(timeline);
    expect(screen.getByTestId("companion-chat-scroll-bottom")).toBeInTheDocument();

    // More streamed text arrives -> scrollTop stays where the user left it.
    scrollHeight = 1200;
    poll2.resolve(
      snapshotVm({
        reset: false,
        sequence: 12,
        runPhase: "completed",
        events: [
          {
            sequence: 12,
            delta: {
              kind: "message_updated",
              id: "a-scroll",
              role: "assistant",
              text: "First streamed paragraph. More text arrived.",
              streaming: false,
              atMs: 200,
            },
          },
        ],
      }),
    );

    await waitFor(() => {
      expect(screen.getByText("First streamed paragraph. More text arrived.")).toBeInTheDocument();
    });
    expect(timeline.scrollTop).toBe(120);

    // Clicking the jump-to-latest button scrolls back to the bottom and hides itself.
    fireEvent.click(screen.getByTestId("companion-chat-scroll-bottom"));
    expect(timeline.scrollTop).toBe(1200);
    expect(screen.queryByTestId("companion-chat-scroll-bottom")).toBeNull();
  });

  it("never claims privacy when keeping is unknown, names device + T3 + model provider when not kept, names drive & readers when kept, and updates live (C1-REQ-17)", async () => {
    const { companionSettingsSaid, resetCompanionForTest } = await import("@/lib/stores/companion");
    const { companionSettings, companionStatus, companionPage, companionThread } = await import(
      "../../../dev/companion-fixture"
    );
    resetCompanionForTest(true);

    // 1. Unknown when companion.settings fails -> NEVER claims "private".
    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(
          snapshotVm({
            items: [
              {
                kind: "message",
                id: "m-1",
                role: "assistant",
                text: "First message",
                streaming: false,
                atMs: 100,
                inherited: false,
                attachments: [],
              },
            ],
          }),
        );
      }
      if (op === "companion.transcript") return new Promise(() => {});
      if (op === "companion.settings") {
        return Promise.reject(new Error("settings unavailable"));
      }
      if (op === "companion.threads") {
        return Promise.resolve(
          companionPage([companionThread("t-chat", { title: "Harbor plan" })]),
        );
      }
      return Promise.resolve({});
    });

    const view = render(<CompanionChat threadId="t-chat" />);
    const audience = screen.getByTestId("companion-chat-audience");
    await waitFor(() => {
      expect(audience.textContent?.toLowerCase()).toContain("does not know");
    });
    expect(audience.textContent?.toLowerCase()).not.toContain("private");

    // Audience stands above first message, and composer stays below it.
    const firstMsg = await screen.findByTestId("companion-chat-assistant-message");
    const composer = screen.getByTestId("companion-chat-input");
    expect(
      audience.compareDocumentPosition(firstMsg) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      audience.compareDocumentPosition(composer) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // 2. Keeping turned ON (all projects in harbor drive) while chat is open -> updates at once.
    const keptSettings = companionSettings(companionStatus(null), {
      choices: [
        {
          scope: "all",
          projectId: null,
          projectTitle: null,
          drive: "d-harbor",
          readersSeen: ["ada", "bo", "scout"],
          sinceMs: 10,
          stopped: null,
        },
      ],
    });
    act(() => {
      companionSettingsSaid(keptSettings);
    });
    await waitFor(() => {
      expect(audience).toHaveTextContent("Kept in harbor: read by Ada, Bo and Scout (agent).");
    });
    expect(
      audience.compareDocumentPosition(composer) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // 3. Keeping turned OFF while chat is open -> updates at once to device + T3 + model provider.
    const unkeptSettings = companionSettings(companionStatus("no_consent"), { choices: [] });
    act(() => {
      companionSettingsSaid(unkeptSettings);
    });
    await waitFor(() => {
      expect(audience.textContent).toMatch(/this device/i);
      expect(audience.textContent).toMatch(/T3 Code/i);
      expect(audience.textContent).toMatch(/model provider/i);
    });

    // 4. Kept in a drive whose readers are unknown (readers: null) -> never claims "private".
    const unknownReadersSettings = companionSettings(companionStatus(null), {
      choices: [
        {
          scope: "all",
          projectId: null,
          projectTitle: null,
          drive: "d-club",
          readersSeen: [],
          sinceMs: 10,
          stopped: null,
        },
      ],
    });
    act(() => {
      companionSettingsSaid(unknownReadersSettings);
    });
    await waitFor(() => {
      expect(audience.textContent?.toLowerCase()).toContain("does not know");
    });
    expect(audience.textContent?.toLowerCase()).not.toContain("private");

    view.unmount();
    resetCompanionForTest(null);
  });

  it("handles project-scoped keeping choices truthfully and never claims private when project is unknown", async () => {
    const { companionSettings, companionStatus } = await import("../../../dev/companion-fixture");
    const { resolveConversationAudience, NOT_KEPT_CHAT_AUDIENCE, UNKNOWN_CHAT_AUDIENCE } =
      await import("./audience");

    const projectChoiceSettings = companionSettings(companionStatus(null), {
      choices: [
        {
          scope: "project",
          projectId: "harbor",
          projectTitle: "Harbor plan",
          drive: "d-harbor",
          readersSeen: ["ada", "bo", "scout"],
          sinceMs: 10,
          stopped: null,
        },
      ],
    });

    // Matching project -> kept with drive and readers.
    expect(
      resolveConversationAudience({ settings: projectChoiceSettings, projectId: "harbor" }),
    ).toBe("Kept in harbor: read by Ada, Bo and Scout (agent).");

    // Different project (not kept) -> private to device, T3 Code, and model provider.
    expect(
      resolveConversationAudience({ settings: projectChoiceSettings, projectId: "ferry" }),
    ).toBe(NOT_KEPT_CHAT_AUDIENCE);

    // Unknown project while project-scoped choice exists -> unknown, never private.
    const unknown = resolveConversationAudience({
      settings: projectChoiceSettings,
      projectId: null,
    });
    expect(unknown).toBe(UNKNOWN_CHAT_AUDIENCE);
    expect(unknown.toLowerCase()).not.toContain("private");

    // Already saved to a drive even after keeping is turned off -> still names drive & readers.
    const noChoiceSettings = companionSettings(companionStatus("no_consent"), { choices: [] });
    expect(
      resolveConversationAudience({
        settings: noChoiceSettings,
        projectId: "harbor",
        savedLink: "keeper://d/harbor/path/60-sessions/active/harbor-plan/conversations/signs.md",
      }),
    ).toBe("Kept in harbor: read by Ada, Bo and Scout (agent).");
  });

  it("sends what a message is about above it, shows it as a line of its own, and lets it be taken off", async () => {
    const sent: { text: string }[] = [];
    mockCall.mockImplementation((op: string, input: { text: string; afterSequence?: number }) => {
      if (op === "companion.settings" || op === "companion.threads") return new Promise(() => {});
      if (op === "companion.transcript") {
        return input.afterSequence === undefined
          ? Promise.resolve(snapshotVm())
          : new Promise(() => {});
      }
      if (op === "companion.send") {
        sent.push(input);
        return Promise.resolve({});
      }
      return Promise.reject(new Error(`unexpected ${op}`));
    });
    const subject = { title: "Harbor walk", link: "keeper://d/tgdrive/node/f-1" };
    const removed = vi.fn();
    const { rerender } = render(
      <CompanionChat threadId="t-about" subject={subject} onSubjectRemoved={removed} />,
    );
    expect(await screen.findByTestId("companion-chat-subject")).toHaveTextContent(
      "About: Harbor walk",
    );
    const input = screen.getByTestId("companion-chat-input");
    fireEvent.change(input, { target: { value: "Is the tide right?" } });
    fireEvent.click(screen.getByTestId("companion-chat-send"));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0].text).toBe(
      'About "Harbor walk" (keeper://d/tgdrive/node/f-1):\n\nIs the tide right?',
    );
    await waitFor(() => expect(input).toHaveValue(""));

    fireEvent.click(
      screen.getByRole("button", { name: "Do not send what this is about: Harbor walk" }),
    );
    expect(removed).toHaveBeenCalledOnce();
    rerender(<CompanionChat threadId="t-about" subject={null} onSubjectRemoved={removed} />);
    expect(screen.queryByTestId("companion-chat-subject")).toBeNull();
    fireEvent.change(input, { target: { value: "Thanks" } });
    fireEvent.click(screen.getByTestId("companion-chat-send"));
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1].text).toBe("Thanks");
  });

  it("keeps a memory-only companion draft counted after switching threads or unmounting until cleared or saved", async () => {
    const backing = new Map<string, string>();
    let failWrites = true;
    const flakyStorage: Storage = {
      get length() {
        return backing.size;
      },
      key: (index) => [...backing.keys()][index] ?? null,
      getItem: (key) => backing.get(key) ?? null,
      setItem: (key, value) => {
        if (failWrites) throw new Error("full");
        backing.set(key, value);
      },
      removeItem: (key) => {
        backing.delete(key);
      },
      clear: () => {
        backing.clear();
      },
    };
    mockCall.mockImplementation((op: string, input: Record<string, unknown>) => {
      if (op === "companion.transcript" && input.afterSequence === undefined) {
        return Promise.resolve(snapshotVm({ threadId: String(input.threadId ?? "t-a") }));
      }
      return new Promise(() => {});
    });

    let now = performance.now() + 2_000;
    const nowSpy = vi.spyOn(performance, "now").mockImplementation(() => now);
    vi.stubGlobal("localStorage", flakyStorage);
    try {
      expect(countNow()).toEqual({ files: 0, drafts: 0 });

      const first = render(<CompanionChat threadId="t-a" />);
      const input = await screen.findByTestId("companion-chat-input");
      fireEvent.change(input, { target: { value: "Unsent in thread A" } });
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      // Switching threads and advancing past the 1s grace window must keep thread A's draft counted.
      first.rerender(<CompanionChat threadId="t-b" />);
      await waitFor(() => expect(screen.getByTestId("companion-chat-input")).toHaveValue(""));
      now += 1_500;
      expect(countNow()).toEqual({ files: 0, drafts: 1 });
      expect(await writeAllNow("quit")).toBe(false);

      // Unmounting CompanionChat must still keep thread A's memory-only draft counted.
      first.unmount();
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      // Clearing drops the count to zero.
      clearChatDraft("t-a");
      expect(countNow()).toEqual({ files: 0, drafts: 0 });

      // Once localStorage recovers and thread A is written, the count drops after the grace window.
      const second = render(<CompanionChat threadId="t-a" />);
      const inputAgain = await screen.findByTestId("companion-chat-input");
      fireEvent.change(inputAgain, { target: { value: "Retry later" } });
      second.rerender(<CompanionChat threadId="t-b" />);
      await waitFor(() => expect(screen.getByTestId("companion-chat-input")).toHaveValue(""));
      now += 1_500;
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      second.rerender(<CompanionChat threadId="t-a" />);
      await waitFor(() =>
        expect(screen.getByTestId("companion-chat-input")).toHaveValue("Retry later"),
      );
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      failWrites = false;
      fireEvent.change(screen.getByTestId("companion-chat-input"), {
        target: { value: "Retry later!" },
      });
      expect(countNow()).toEqual({ files: 0, drafts: 1 });
      now += 1_500;
      expect(countNow()).toEqual({ files: 0, drafts: 0 });
      expect(await writeAllNow("quit")).toBe(true);
      second.unmount();
    } finally {
      clearAllChatDraftsForTest();
      now += 2_000;
      countNow();
      nowSpy.mockRestore();
      vi.unstubAllGlobals();
    }
  });
});
