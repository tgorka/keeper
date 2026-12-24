import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { lazy } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CompanionChatProps } from "@/components/companion-chat";
import { CommentsPanel } from "@/components/viewers/comments/comments-panel";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import type { PassageComment } from "@/lib/viewers/comment-types";
import { companionPage, companionStatus, companionThread } from "../../../dev/companion-fixture";
import { resetFileConversationsForTest } from "./file-conversation-storage";
import { OpenFileWorkspace } from "./open-file-workspace";
import { resetWorkspacePrefsForTest } from "./workspace-prefs";

type ChatModule = {
  default: React.ForwardRefExoticComponent<
    CompanionChatProps &
      React.RefAttributes<import("@/components/companion-chat").CompanionChatHandle>
  >;
};

let loadGate: (() => Promise<ChatModule>) | null = null;
const runLoadGate = (): Promise<ChatModule> =>
  loadGate ? loadGate() : Promise.reject(new Error("uninitialized test loader"));
let lazyInstance: React.LazyExoticComponent<ChatModule["default"]> = lazy(runLoadGate);

vi.mock("@/components/companion-chat/lazy", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/components/companion-chat/lazy")>();
  return {
    ...actual,
    get LazyCompanionChat() {
      return lazyInstance;
    },
  };
});

const FILE_LINK = "keeper://d/alpha/n/f-handover";
const THREAD = companionThread("t-berths", { title: "Berth notes" });
const PINNED: PinnedConversationVm = {
  label: "Berth notes",
  threadId: "t-berths",
  environmentId: null,
};
const COMMENT: PassageComment = {
  id: "c-1",
  fileLink: FILE_LINK,
  fileName: "harbor-guide.html",
  quote: "The seawall needs repair.",
  anchor: { kind: "selector", selector: "p:nth-of-type(1)" },
  note: "Clarify timeline.",
};

function setupCore() {
  const client = {
    async call(operation: string, input: Record<string, unknown>) {
      if (operation === "companion.status") return companionStatus(null);
      if (operation === "companion.threads") return companionPage([THREAD]);
      if (operation === "companion.transcript") {
        if (input.afterSequence !== undefined) {
          return await new Promise<CompanionTranscriptVm>(() => {});
        }
        return {
          threadId: "t-berths",
          title: "Berth notes",
          sequence: 1,
          runId: null,
          runPhase: "idle",
          lastError: null,
          pending: null,
          reset: true,
          live: true,
          items: [],
          events: [],
        } satisfies CompanionTranscriptVm;
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("unused")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
}

beforeEach(() => {
  setupCore();
  resetWorkspacePrefsForTest();
  resetFileConversationsForTest();
});

afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  resetWorkspacePrefsForTest();
  resetFileConversationsForTest();
});

describe("Comments hand-over with lazy chat chunk (story 1.5)", () => {
  it("keeps comments in their list when the lazy chat chunk fails to load", async () => {
    let rejectChunk!: (err: Error) => void;
    loadGate = () =>
      new Promise<ChatModule>((_resolve, reject) => {
        rejectChunk = reject;
      });
    lazyInstance = lazy(runLoadGate);

    const consoleSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const removed: string[] = [];

    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        readPinnedCompanion={async () => PINNED}
      >
        {({ onPutCommentsInChat }) => (
          <CommentsPanel
            fileLink={FILE_LINK}
            fileName="harbor-guide.html"
            selection={null}
            composing={false}
            onComposingChange={() => {}}
            comments={[COMMENT]}
            onAddComment={() => {}}
            onRemoveComment={(id) => removed.push(id)}
            onClearComments={() => {}}
            onPutInChat={onPutCommentsInChat ?? (async () => false)}
            onClose={() => {}}
          />
        )}
      </OpenFileWorkspace>,
    );

    // Wait until companion is ready and the lazy chat Suspense fallback is shown.
    await screen.findByText(/Opening conversation/);

    // Trigger hand-over while the chat chunk is still loading.
    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));

    // Comments MUST NOT leave their list while the chunk has not loaded yet.
    await new Promise((r) => setTimeout(r, 20));
    expect(removed).toEqual([]);

    // Now the chunk fails to load.
    await act(async () => {
      rejectChunk(new Error("Failed to fetch dynamically imported module"));
    });

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Put in the chat" })).not.toBeDisabled();
    });
    // Comments MUST STILL be in their list.
    expect(removed).toEqual([]);
    consoleSpy.mockRestore();
  });

  it("removes comments only once the lazy chat chunk finishes loading and the draft holds them", async () => {
    let resolveChunk!: (mod: ChatModule) => void;
    loadGate = () =>
      new Promise<ChatModule>((resolve) => {
        resolveChunk = resolve;
      });
    lazyInstance = lazy(runLoadGate);

    const removed: string[] = [];
    render(
      <OpenFileWorkspace
        label="Harbor guide"
        fileLink={FILE_LINK}
        readPinnedCompanion={async () => PINNED}
      >
        {({ onPutCommentsInChat }) => (
          <CommentsPanel
            fileLink={FILE_LINK}
            fileName="harbor-guide.html"
            selection={null}
            composing={false}
            onComposingChange={() => {}}
            comments={[COMMENT]}
            onAddComment={() => {}}
            onRemoveComment={(id) => removed.push(id)}
            onClearComments={() => {}}
            onPutInChat={onPutCommentsInChat ?? (async () => false)}
            onClose={() => {}}
          />
        )}
      </OpenFileWorkspace>,
    );

    await screen.findByText(/Opening conversation/);
    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));

    // Before the chunk loads, comments MUST stay in their list.
    await new Promise((r) => setTimeout(r, 20));
    expect(removed).toEqual([]);

    // Resolve the lazy chunk with the real CompanionChat component.
    const realChat = await import("@/components/companion-chat/companion-chat");
    await act(async () => {
      resolveChunk({ default: realChat.CompanionChat });
    });

    // Now the draft holds the comments, and ONLY now are they removed from the list.
    const input = (await screen.findByTestId("companion-chat-input")) as HTMLTextAreaElement;
    await waitFor(() => {
      expect(input.value).toContain("Clarify timeline.");
      expect(removed).toEqual(["c-1"]);
    });
  });
});
