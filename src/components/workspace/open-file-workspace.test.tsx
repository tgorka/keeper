import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  clearAppliedHandovers,
  clearChatDraft,
  NOT_KEPT_CHAT_AUDIENCE,
  writeChatDraft,
} from "@/components/companion-chat";
import { CommentsPanel } from "@/components/viewers/comments/comments-panel";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { resetCompanionForTest } from "@/lib/stores/companion";
import type { PassageComment } from "@/lib/viewers/comment-types";
import {
  companionPage,
  companionSettings,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";
import { resetFileConversationsForTest, writeFileConversation } from "./file-conversation-storage";
import { OpenFileWorkspace } from "./open-file-workspace";
import { resetWorkspacePrefsForTest } from "./workspace-prefs";

const FILE_LINK = "keeper://d/alpha/n/f-2026-0";

// Node 25+ defines a global `localStorage` without `--localstorage-file` that shadows jsdom's.
const jsdomWindow = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (typeof window.localStorage?.getItem !== "function" && jsdomWindow?.localStorage) {
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: jsdomWindow.localStorage,
  });
}

const THREAD_BERTHS: ThreadRowVm = companionThread("t-berths", {
  title: "Draw the berth map again",
  updatedAtMs: 2_000,
});
const THREAD_DATES: ThreadRowVm = companionThread("t-dates", {
  title: "Move the opening dates",
  updatedAtMs: 1_000,
});

function makeTranscript(threadId: string, title: string): CompanionTranscriptVm {
  return {
    threadId,
    title,
    sequence: 1,
    runId: null,
    runPhase: "idle",
    lastError: null,
    pending: null,
    reset: true,
    live: true,
    items: [
      {
        kind: "message",
        id: `m-${threadId}-1`,
        role: "assistant",
        text: `Ready on ${title}.`,
        streaming: false,
        atMs: 1_000,
        inherited: false,
        attachments: [],
      },
    ],
    events: [],
  };
}

function setupMockCompanion(opts: {
  status?: CompanionStatusVm;
  settings?: CompanionSettingsVm;
  threads?: ThreadRowVm[];
  onSend?: (input: Record<string, unknown>) => void;
}) {
  const status = opts.status ?? companionStatus(null);
  const settings = opts.settings ?? companionSettings(status, { choices: [] });
  const threads = opts.threads ?? [THREAD_BERTHS, THREAD_DATES];
  const onSend = opts.onSend ?? vi.fn();
  const transcriptCalls: string[] = [];

  const client = {
    async call(operation: string, input: Record<string, unknown>) {
      if (operation === "companion.status") return status;
      if (operation === "companion.settings") return settings;
      if (operation === "companion.threads") return companionPage(threads);
      if (operation === "companion.transcript") {
        const threadId = String(input.threadId ?? "");
        if (input.afterSequence !== undefined) {
          // Stay parked as a long poll.
          return await new Promise<CompanionTranscriptVm>(() => {});
        }
        transcriptCalls.push(threadId);
        const row = threads.find((t) => t.id === threadId);
        return makeTranscript(threadId, row?.title ?? threadId);
      }
      if (operation === "companion.send") {
        onSend(input);
        return { messageId: "m-sent", sequence: 2 };
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("unused")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
  return { onSend, transcriptCalls };
}

beforeEach(() => {
  resetCompanionForTest(null);
  resetWorkspacePrefsForTest();
  resetFileConversationsForTest();
  clearChatDraft("t-berths");
  clearChatDraft("t-dates");
  clearAppliedHandovers("t-berths");
  clearAppliedHandovers("t-dates");
});

afterEach(() => {
  resetCompanionForTest(null);
  resetCoreClientForTest();
  resetWorkspacePrefsForTest();
  resetFileConversationsForTest();
});

describe("OpenFileWorkspace (story 1.5; C1-REQ-16, C1-REQ-17, CV/AD-3, CV/AD-5, CV/AD-8)", () => {
  it("opens nothing by itself and renders one quiet line when no companion is connected", async () => {
    setupMockCompanion({ status: companionStatus("off") });
    render(
      <OpenFileWorkspace label="Harbor guide" fileLink={FILE_LINK}>
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );
    const note = await screen.findByRole("note");
    expect(note).toHaveTextContent(/Settings › Companion/);
    expect(screen.queryByTestId("companion-chat")).toBeNull();
    expect(screen.queryByRole("separator")).toBeNull();
  });

  it("has no conversation of its own on the map's stone, and keeps what stood here in the full room", async () => {
    writeFileConversation(FILE_LINK, "t-berths");
    const { transcriptCalls } = setupMockCompanion({});
    const file = (alone: boolean) => (
      <OpenFileWorkspace label="Harbor guide" fileLink={FILE_LINK} alone={alone}>
        {({ onPutCommentsInChat }) => (
          <div data-testid="file">{onPutCommentsInChat === undefined ? "none" : "docked"}</div>
        )}
      </OpenFileWorkspace>
    );
    const { rerender } = render(file(true));
    const mounted = screen.getByTestId("file");
    await new Promise((done) => setTimeout(done, 30));
    expect(transcriptCalls).toEqual([]);
    expect(document.querySelector('[data-slot="file-workspace-aside"]')).toBeNull();

    rerender(file(false));
    expect(await screen.findByTestId("companion-chat")).toBeInTheDocument();
    const aside = document.querySelector('[data-slot="file-workspace-aside"]');
    await waitFor(() => expect(mounted).toHaveTextContent("docked"));

    rerender(file(true));
    expect(aside).toHaveAttribute("inert");
    expect(aside).toHaveAttribute("aria-hidden", "true");
    expect(document.querySelector('[data-slot="file-workspace-aside"]')).toBe(aside);
    expect(screen.queryByTestId("file-workspace-unfold")).toBeNull();
    expect(mounted).toHaveTextContent("none");
    // The file is the same element in both.
    expect(screen.getByTestId("file")).toBe(mounted);
  });

  it("picks the file's last conversation over the pinned one, shows audience above first message, and lets the user change or detach it", async () => {
    setupMockCompanion({});
    writeFileConversation(FILE_LINK, "t-dates");
    const openCompanion = vi.fn(async () => true);
    const pinned: PinnedConversationVm = {
      label: "Pinned berths",
      threadId: "t-berths",
      environmentId: null,
    };

    const { unmount } = render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        openCompanion={openCompanion}
        readPinnedCompanion={async () => pinned}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    const chat = await screen.findByTestId("companion-chat");
    expect(chat).toHaveAttribute("data-thread-id", "t-dates");
    expect(screen.getByTestId("file-conversation-switcher")).toHaveTextContent(
      "Move the opening dates",
    );

    // C1-REQ-17: audience notice stands above the first message.
    const audience = within(chat).getByTestId("companion-chat-audience");
    await waitFor(() => {
      expect(audience).toHaveTextContent(NOT_KEPT_CHAT_AUDIENCE);
    });
    const firstMsg = await within(chat).findByTestId("companion-chat-assistant-message");
    expect(
      audience.compareDocumentPosition(firstMsg) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Detach opens the active conversation in T3 Code's window.
    fireEvent.click(screen.getByTestId("file-conversation-detach"));
    expect(openCompanion).toHaveBeenCalledWith({ threadId: "t-dates" });

    // Switch to another recent conversation and verify it is remembered on remount.
    fireEvent.click(screen.getByTestId("file-conversation-switcher"));
    const chooser = await screen.findByTestId("file-conversation-chooser");
    fireEvent.click(within(chooser).getByRole("button", { name: /Draw the berth map again/ }));
    await waitFor(() =>
      expect(screen.getByTestId("companion-chat")).toHaveAttribute("data-thread-id", "t-berths"),
    );

    unmount();
    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        openCompanion={openCompanion}
        readPinnedCompanion={async () => pinned}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );
    await waitFor(() =>
      expect(screen.getByTestId("companion-chat")).toHaveAttribute("data-thread-id", "t-berths"),
    );
  });

  it("keeps the conversation of a file without a node by its id, and goes on with it as the node comes", async () => {
    const { transcriptCalls } = setupMockCompanion({});
    const path = "keeper://d/alpha/path/wiki/Harbor%20plan.md";
    const entry = "entry alpha e-1";
    const file = (keptAs: string) => (
      <OpenFileWorkspace label="Harbor plan" fileLink={path} openAs={entry} keptAs={keptAs}>
        {() => <div>File body</div>}
      </OpenFileWorkspace>
    );
    const view = render(file(entry));
    fireEvent.click(await screen.findByRole("button", { name: /Draw the berth map again/ }));
    await screen.findByText("Ready on Draw the berth map again.");
    const kept = () => Object.values({ ...window.localStorage }).join();
    // INV-1: no address of a person's file.
    expect(kept()).toContain(entry);
    expect(kept()).not.toMatch(/Harbor|wiki/);

    view.rerender(file(FILE_LINK));
    await waitFor(() => expect(kept()).toContain(FILE_LINK));
    expect(kept()).not.toContain(entry);
    // It is the same file: what stands beside it stays as it is.
    expect(screen.getByText("Ready on Draw the berth map again.")).toBeInTheDocument();
    expect(transcriptCalls).toEqual(["t-berths"]);
    view.unmount();

    // Opened by its node another time, it has its conversation.
    render(
      <OpenFileWorkspace label="Harbor plan" fileLink={FILE_LINK}>
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );
    expect(await screen.findByText("Ready on Draw the berth map again.")).toBeInTheDocument();
  });

  it.each([
    ["the entry", "entry alpha e-1"],
    ["the note", "note v1 n1"],
  ])("finds the conversation of a file that was closed as %s it was, before its node came", async (_, name) => {
    setupMockCompanion({});
    writeFileConversation(name, "t-dates");
    const keptBefore = vi.fn(async () => ["entry alpha e-1", "note v1 n1"]);
    const file = (
      <OpenFileWorkspace label="Harbor plan" fileLink={FILE_LINK} keptBefore={keptBefore}>
        {() => <div>File body</div>}
      </OpenFileWorkspace>
    );
    const { unmount } = render(file);
    expect(await screen.findByText("Ready on Move the opening dates.")).toBeInTheDocument();
    unmount();
    // It is kept by the node from here on, and nothing is looked up again.
    render(file);
    expect(await screen.findByText("Ready on Move the opening dates.")).toBeInTheDocument();
    expect(keptBefore).toHaveBeenCalledOnce();
  });

  it("opens the local pinned conversation when the file has no previous conversation", async () => {
    setupMockCompanion({});
    const pinned: PinnedConversationVm = {
      label: "Local guide",
      threadId: "t-berths",
      environmentId: null,
    };

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        readPinnedCompanion={async () => pinned}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    const chat = await screen.findByTestId("companion-chat");
    expect(chat).toHaveAttribute("data-thread-id", "t-berths");
  });

  it("offers a pinned conversation on a linked machine in T3 Code's window plainly and lets the person choose a local conversation or a new one", async () => {
    const { transcriptCalls } = setupMockCompanion({});
    const openCompanion = vi.fn(async () => true);
    const linkedPinned: PinnedConversationVm = {
      label: "Remote desk",
      threadId: "t-remote",
      environmentId: "env-peer",
    };

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        openCompanion={openCompanion}
        readPinnedCompanion={async () => linkedPinned}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    const notice = await screen.findByTestId("linked-pinned-notice");
    expect(notice).toHaveTextContent(/Remote desk/);
    expect(notice).toHaveTextContent(/this device only/i);
    // Never attempts to stream the remote thread locally.
    expect(transcriptCalls).toEqual([]);

    fireEvent.click(within(notice).getByRole("button", { name: /Open “Remote desk” in T3 Code/ }));
    expect(openCompanion).toHaveBeenCalledWith({
      threadId: "t-remote",
      environmentId: "env-peer",
    });

    // Can also start a new conversation in T3 Code or pick a recent local one.
    fireEvent.click(screen.getByRole("button", { name: "New conversation in T3 Code" }));
    expect(openCompanion).toHaveBeenCalledWith({ prompt: "" });

    fireEvent.click(screen.getByRole("button", { name: /Move the opening dates/ }));
    await waitFor(() =>
      expect(screen.getByTestId("companion-chat")).toHaveAttribute("data-thread-id", "t-dates"),
    );
  });

  it("hands 1.4 passage comments into the docked chat once below existing draft, removes them only then, and never auto-sends", async () => {
    const onSend = vi.fn();
    setupMockCompanion({ onSend });
    writeChatDraft("t-berths", "Existing thought");
    const pinned: PinnedConversationVm = {
      label: "Local guide",
      threadId: "t-berths",
      environmentId: null,
    };

    const sampleComments: PassageComment[] = [
      {
        id: "c-1",
        fileLink: FILE_LINK,
        fileName: "harbor-guide.html",
        quote: "The old seawall needs repair.",
        anchor: { kind: "selector", selector: "p:nth-of-type(2)" },
        note: "Tighten this paragraph.",
      },
    ];
    const removed: string[] = [];

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        readPinnedCompanion={async () => pinned}
      >
        {({ onPutCommentsInChat }) => (
          <CommentsPanel
            fileLink={FILE_LINK}
            fileName="harbor-guide.html"
            selection={null}
            composing={false}
            onComposingChange={() => {}}
            comments={sampleComments}
            onAddComment={() => {}}
            onRemoveComment={(id) => removed.push(id)}
            onClearComments={() => {}}
            onPutInChat={onPutCommentsInChat ?? (async () => false)}
            onClose={() => {}}
          />
        )}
      </OpenFileWorkspace>,
    );

    const chat = await screen.findByTestId("companion-chat");
    expect(within(chat).getByTestId("companion-chat-input")).toHaveValue("Existing thought");

    // Fold the chat first so we prove hand-over unfolds it.
    fireEvent.click(screen.getByTestId("file-workspace-fold"));
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "true");

    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));

    await waitFor(() => expect(removed).toEqual(["c-1"]));
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "false");

    const input = screen.getByTestId("companion-chat-input") as HTMLTextAreaElement;
    expect(input.value).toMatch(/^Existing thought\n\n/);
    expect(input.value).toContain("Tighten this paragraph.");
    expect(input.value).toContain("The old seawall needs repair.");
    // Never auto-sent.
    expect(onSend).not.toHaveBeenCalled();
  });

  it("keeps comments in the list if no local conversation is chosen yet", async () => {
    setupMockCompanion({});
    const sampleComments: PassageComment[] = [
      {
        id: "c-1",
        fileLink: FILE_LINK,
        fileName: "harbor-guide.html",
        quote: "Seawall",
        anchor: { kind: "line", line: 1 },
        note: "Check this.",
      },
    ];
    const removed: string[] = [];

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        readPinnedCompanion={async () => null}
      >
        {({ onPutCommentsInChat }) => (
          <CommentsPanel
            fileLink={FILE_LINK}
            fileName="harbor-guide.html"
            selection={null}
            composing={false}
            onComposingChange={() => {}}
            comments={sampleComments}
            onAddComment={() => {}}
            onRemoveComment={(id) => removed.push(id)}
            onClearComments={() => {}}
            onPutInChat={onPutCommentsInChat ?? (async () => false)}
            onClose={() => {}}
          />
        )}
      </OpenFileWorkspace>,
    );

    await screen.findByTestId("file-conversation-chooser");
    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/Choose a conversation/i);
    expect(removed).toEqual([]);
  });

  it("accepts a custom asideSlot so story 6.7 can dock a room in the same place", () => {
    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        asideSlot={<div data-testid="room-slot">Team room</div>}
        asideLabel="Room"
        asideShortLabel="Room"
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );
    expect(screen.getByTestId("room-slot")).toHaveTextContent("Team room");
    expect(screen.getByRole("separator", { name: "Resize Room panel" })).toBeInTheDocument();
  });

  it("does not call a pinned conversation 'on a linked machine' when there are no recent conversations and no environmentId is known", async () => {
    const { transcriptCalls } = setupMockCompanion({ threads: [] });
    const openCompanion = vi.fn(async () => true);
    const pinned: PinnedConversationVm = {
      label: "Morning notes",
      threadId: "t-morning",
      environmentId: "env-local",
    };

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        openCompanion={openCompanion}
        readPinnedCompanion={async () => pinned}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    const chooser = await screen.findByTestId("file-conversation-chooser");
    expect(chooser).toHaveTextContent(/Morning notes/);
    expect(chooser.textContent).not.toMatch(/linked machine/i);
    expect(chooser.textContent).not.toMatch(/Pinned on this device/i);
    expect(transcriptCalls).toEqual([]);
  });

  it("uses environmentId from companion.threads (2.6) to open a local pinned conversation even with zero recent conversations", async () => {
    const status = companionStatus(null);
    const client = {
      async call(operation: string, input: Record<string, unknown>) {
        if (operation === "companion.status") return status;
        if (operation === "companion.threads") {
          return { ...companionPage([]), environmentId: "env-local" };
        }
        if (operation === "companion.transcript") {
          if (input.afterSequence !== undefined) return await new Promise(() => {});
          return makeTranscript(String(input.threadId ?? ""), "Morning notes");
        }
        throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    };
    resetCoreClientForTest(client as unknown as CoreClient);

    const pinned: PinnedConversationVm = {
      label: "Morning notes",
      threadId: "t-morning",
      environmentId: "env-local",
    };

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        readPinnedCompanion={async () => pinned}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    const chat = await screen.findByTestId("companion-chat");
    expect(chat).toHaveAttribute("data-thread-id", "t-morning");
  });

  it("classifies pinned locality using threadsPage.environmentId, status.environmentId, or rows, and returns unknown when none exist", async () => {
    const { classifyPinnedLocality } = await import("./file-conversation-storage");
    const pinned: PinnedConversationVm = {
      label: "Notes",
      threadId: "t-1",
      environmentId: "env-a",
    };

    expect(
      classifyPinnedLocality(pinned, {
        threadsPage: { ...companionPage([]), environmentId: "env-a" },
        localThreads: [],
      }),
    ).toBe("local");

    expect(
      classifyPinnedLocality(pinned, {
        threadsPage: { ...companionPage([]), environmentId: "env-b" },
        localThreads: [],
      }),
    ).toBe("linked");

    expect(
      classifyPinnedLocality(pinned, {
        status: { ...companionStatus(null), environmentId: "env-a" },
        localThreads: [],
      }),
    ).toBe("local");

    expect(
      classifyPinnedLocality(pinned, {
        status: companionStatus(null),
        threadsPage: companionPage([]),
        localThreads: [],
      }),
    ).toBe("unknown");
  });
});
