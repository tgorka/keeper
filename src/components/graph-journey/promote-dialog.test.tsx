/**
 * Lazy promotion and conversation chat dialogs on the river map (story 2.6):
 * verifies lazy loading, Escape dismissal, and focus capture/restoration matching sibling dialogs.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { ConversationChatDialog } from "./conversation-chat-dialog";
import { PromoteDialog } from "./promote-dialog";
import type {
  ConversationChatProps,
  JourneyConversationShell,
  JourneyPromoteShell,
  PromotePanelProps,
} from "./shell-port";

const DOMAIN: DomainVm = { server: "https://hq.example", domain: "alpha" };
const NODE: GraphRiverNodeVm = {
  id: "n-session",
  link: "keeper://d/alpha/node/n-session",
  kind: "Collection",
  title: "2026-08-12-alpha",
  priority: "normal",
  priority_number: null,
  importance: null,
  module: null,
  tag: null,
  date: null,
  source: undefined,
};
const CLIENT = { call: vi.fn() } as unknown as CoreClient;

afterEach(() => {
  cleanup();
});

describe("PromoteDialog (story 2.6)", () => {
  it("loads PromotePanel lazily, moves focus in, closes on Escape, and restores trigger focus", async () => {
    const trigger = document.createElement("button");
    trigger.textContent = "Trigger";
    document.body.appendChild(trigger);
    trigger.focus();

    let resolvePanel!: (panel: React.ComponentType<{ rootId: string; sessionId: string }>) => void;
    const panelPromise = new Promise<React.ComponentType<{ rootId: string; sessionId: string }>>(
      (resolve) => {
        resolvePanel = resolve;
      },
    );
    const promote: JourneyPromoteShell = {
      target: vi.fn(async () => null),
      panel: vi.fn(() => panelPromise),
    };
    const onClose = vi.fn();

    const { unmount } = render(
      <PromoteDialog
        request={{
          kind: "promote",
          node: NODE,
          rootId: "root-alpha",
          sessionId: "sess-1",
          sessionTitle: "Alpha session",
        }}
        client={CLIENT}
        domain={DOMAIN}
        promote={promote}
        onClose={onClose}
        onComplete={vi.fn()}
      />,
    );

    expect(
      screen.getByRole("dialog", { name: /Promote from “Alpha session”/ }),
    ).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Loading promotion panel…");
    expect(document.activeElement).toBe(screen.getAllByRole("button", { name: "Close" })[0]);

    resolvePanel(({ rootId, sessionId }) => (
      <div data-testid="loaded-promote-panel">
        Panel for {rootId}/{sessionId}
      </div>
    ));

    await waitFor(() =>
      expect(screen.getByTestId("loaded-promote-panel")).toHaveTextContent(
        "Panel for root-alpha/sess-1",
      ),
    );

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    unmount();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it("shows a retry action when the lazy panel chunk fails to load", async () => {
    let tries = 0;
    const promote: JourneyPromoteShell = {
      target: vi.fn(async () => null),
      panel: vi.fn(async () => {
        tries += 1;
        if (tries === 1) throw new Error("chunk load failed");
        return ({ rootId, sessionId }: PromotePanelProps) => (
          <div>
            Recovered {rootId}/{sessionId}
          </div>
        );
      }),
    };

    render(
      <PromoteDialog
        request={{
          kind: "promote",
          node: NODE,
          rootId: "root-alpha",
          sessionId: "sess-1",
          sessionTitle: "Alpha session",
        }}
        client={CLIENT}
        domain={DOMAIN}
        promote={promote}
        onClose={vi.fn()}
        onComplete={vi.fn()}
      />,
    );

    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() =>
      expect(screen.getByText("Recovered root-alpha/sess-1")).toBeInTheDocument(),
    );
  });
});

describe("ConversationChatDialog (story 2.6)", () => {
  it("loads keeper's chat view lazily, passes threadId & T3 opener, closes on Escape, and restores focus", async () => {
    const trigger = document.createElement("button");
    document.body.appendChild(trigger);
    trigger.focus();

    const openInT3 = vi.fn(async () => true);
    const conversation: JourneyConversationShell = {
      localEnvironment: () => "env-local",
      canChat: () => true,
      openInT3,
      chat: vi.fn(async () => ({ threadId, title, onOpenInCompanion }: ConversationChatProps) => (
        <div>
          <span>
            Chat {threadId}: {title}
          </span>
          <button type="button" onClick={() => void onOpenInCompanion?.(threadId)}>
            Open in T3
          </button>
        </div>
      )),
    };
    const onClose = vi.fn();

    const { unmount } = render(
      <ConversationChatDialog
        request={{
          kind: "chat",
          node: { ...NODE, kind: "Resource", title: "Fix the login" },
          threadId: "t-42",
          environmentId: "env-local",
          title: "Fix the login",
        }}
        client={CLIENT}
        domain={DOMAIN}
        conversation={conversation}
        onClose={onClose}
        onComplete={vi.fn()}
      />,
    );

    await waitFor(() => expect(screen.getByText("Chat t-42: Fix the login")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Open in T3" }));
    expect(openInT3).toHaveBeenCalledWith({ threadId: "t-42", environmentId: "env-local" });

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    unmount();
    await new Promise((resolve) => requestAnimationFrame(resolve));
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });
});
