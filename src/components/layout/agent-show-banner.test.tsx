import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { useStore } from "zustand";
import { AgentShowBanner } from "@/components/layout/agent-show-banner";
import { takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { agentShowStore, resetAgentShowForTest } from "@/lib/links/agent-show";
import { primaryViewStore } from "@/lib/stores/primary-view";

function DraftEditor({ draftKey, value }: { draftKey: string; value: string }) {
  useKeptDraft(() => ({ key: draftKey, text: value }));
  return <textarea aria-label="Draft" defaultValue={value} />;
}

describe("AgentShowBanner (CV/AD-7, C3-REQ-08)", () => {
  beforeEach(() => {
    resetAgentShowForTest();
    primaryViewStore.setState({ view: "inbox" });
  });

  afterEach(() => {
    cleanup();
    resetAgentShowForTest();
  });

  it("marks what an agent showed with keeper's own badge and returns in one press", () => {
    render(<AgentShowBanner />);

    act(() => {
      agentShowStore.getState().receive({
        seq: 1,
        server: "https://hq.example",
        domain: "alpha",
        by: "mcp",
        bringForward: true,
        kind: "node",
        node: "n-1",
      });
    });

    expect(screen.getByText("Agent (MCP)")).toBeInTheDocument();
    expect(screen.getByText(/Shown by an agent \(MCP\)/)).toBeInTheDocument();
    expect(primaryViewStore.getState().view).toBe("journey");

    fireEvent.click(screen.getByRole("button", { name: /Back/i }));
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(screen.queryByText("Agent (MCP)")).not.toBeInTheDocument();
  });

  it("preserves unsaved drafts via leaveKeepingDrafts when an agent shows a view", () => {
    function Host() {
      const view = useStore(primaryViewStore, (s) => s.view);
      return (
        <>
          <AgentShowBanner />
          {view === "inbox" && <DraftEditor draftKey="msg:room-1" value="half-written draft" />}
        </>
      );
    }

    render(<Host />);
    act(() => {
      agentShowStore.getState().receive({
        seq: 1,
        server: "https://hq.example",
        domain: "alpha",
        by: "mcp",
        bringForward: true,
        kind: "node",
        node: "n-1",
      });
    });

    expect(primaryViewStore.getState().view).toBe("journey");
    expect(takeDraft("msg:room-1")?.text).toBe("half-written draft");
  });

  it("waits quietly with Show and Dismiss while typing and never renders HTML", () => {
    render(
      <>
        <AgentShowBanner />
        <input aria-label="Message" defaultValue="typing..." />
      </>,
    );
    const input = screen.getByLabelText("Message");
    input.focus();

    act(() => {
      agentShowStore.getState().receive({
        seq: 1,
        server: "https://hq.example",
        domain: "<img src=x onerror=alert(1)>",
        by: "cli",
        bringForward: true,
        kind: "search",
        query: "<script>alert(1)</script>",
      });
    });

    // Focus stays on the input the person is typing into.
    expect(document.activeElement).toBe(input);
    expect(screen.getByText("Program (CLI)")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Show" })).toBeInTheDocument();
    const dismiss = screen.getByRole("button", { name: "Dismiss agent request" });
    expect(dismiss).toBeInTheDocument();
    // No injected HTML element exists anywhere in the banner.
    expect(document.querySelector("img")).toBeNull();
    expect(document.querySelector("script")).toBeNull();

    fireEvent.click(dismiss);
    expect(screen.queryByRole("button", { name: "Show" })).not.toBeInTheDocument();
    expect(primaryViewStore.getState().view).toBe("inbox");
  });
});
