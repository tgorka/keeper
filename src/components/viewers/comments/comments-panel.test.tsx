/**
 * Standalone reusable CommentsPanel component (story 1.4, CV/AD-9; reusable by story 1.5).
 *
 * Proves:
 * - collects comments with quote, anchor, and note;
 * - one function `onPutInChat(draft)` takes the finished draft (at most 8,000 chars);
 * - clears comments ONLY when `onPutInChat` resolves to `true`, keeping them on `false` or rejection;
 * - keyboard and screen reader operable (labels, roles, live announcements, Escape handling, Ctrl+Enter).
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { PassageComment, PassageSelection } from "@/lib/viewers/comment-types";
import { CommentsPanel } from "./comments-panel";

function Harness({
  initialComments = [],
  selection = null,
  initialComposing = false,
  onPutInChat = vi.fn(async () => true),
  onClose = vi.fn(),
}: {
  initialComments?: PassageComment[];
  selection?: PassageSelection | null;
  initialComposing?: boolean;
  onPutInChat?: (draft: string) => Promise<boolean>;
  onClose?: () => void;
}) {
  const [comments, setComments] = useState<PassageComment[]>(initialComments);
  const [composing, setComposing] = useState(initialComposing);
  return (
    <CommentsPanel
      fileLink="keeper://drive/alpha/node/f-2026-1"
      fileName="Winter light.html"
      selection={selection}
      composing={composing}
      onComposingChange={setComposing}
      comments={comments}
      onAddComment={(c) => setComments((prev) => [...prev, c])}
      onRemoveComment={(id) => setComments((prev) => prev.filter((c) => c.id !== id))}
      onClearComments={() => setComments([])}
      onPutInChat={onPutInChat}
      onClose={onClose}
    />
  );
}

describe("CommentsPanel (story 1.4, reusable by story 1.5)", () => {
  it("adds a comment via keyboard, hands one draft to onPutInChat, and clears only on true", async () => {
    const onPutInChat = vi.fn<(draft: string) => Promise<boolean>>(async () => true);
    render(
      <Harness
        selection={{
          quote: "The low sun.",
          anchor: { kind: "selector", selector: "p" },
          surface: "html",
        }}
        initialComposing
        onPutInChat={onPutInChat}
      />,
    );

    const input = screen.getByLabelText("Your comment");
    expect(input).toHaveFocus();
    expect(screen.getByText("The low sun.")).toBeInTheDocument();
    expect(screen.getByText("p")).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "Clarify the time of day." } });
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });

    expect(screen.getByText("Clarify the time of day.")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(/comment added/i);

    const putButton = screen.getByRole("button", { name: "Put in the chat" });
    expect(putButton).toBeEnabled();
    fireEvent.click(putButton);

    await waitFor(() => expect(onPutInChat).toHaveBeenCalledTimes(1));
    const draft = onPutInChat.mock.calls[0]?.[0] ?? "";
    expect(draft).toContain("keeper://drive/alpha/node/f-2026-1");
    expect(draft).toContain("> The low sun.");
    expect(draft).toContain("Clarify the time of day.");

    // Cleared after `onPutInChat` answered `true`.
    await waitFor(() =>
      expect(screen.queryByText("Clarify the time of day.")).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: "Put in the chat" })).toBeDisabled();
  });

  it("keeps comments intact and announces an alert when onPutInChat answers false or rejects", async () => {
    const onPutInChat = vi
      .fn<(draft: string) => Promise<boolean>>()
      .mockResolvedValueOnce(false)
      .mockRejectedValueOnce({ message: "The companion is not running." });

    render(
      <Harness
        initialComments={[
          {
            id: "c-1",
            fileLink: "keeper://drive/alpha/node/f-2026-1",
            fileName: "Winter light.html",
            quote: "Winter light",
            anchor: { kind: "selector", selector: "h1" },
            note: "Keep this heading.",
          },
        ]}
        onPutInChat={onPutInChat}
      />,
    );

    const putButton = screen.getByRole("button", { name: "Put in the chat" });
    fireEvent.click(putButton);

    expect(await screen.findByRole("alert")).toHaveTextContent(/not open|kept|still here/i);
    expect(screen.getByText("Keep this heading.")).toBeInTheDocument();

    fireEvent.click(putButton);
    expect(await screen.findByRole("alert")).toHaveTextContent("The companion is not running.");
    expect(screen.getByText("Keep this heading.")).toBeInTheDocument();
  });

  it("supports removing individual comments and cancelling composer with Escape", () => {
    const onClose = vi.fn();
    render(
      <Harness
        selection={{
          quote: "Winter light",
          anchor: { kind: "selector", selector: "h1" },
          surface: "html",
        }}
        initialComposing
        initialComments={[
          {
            id: "c-1",
            fileLink: "keeper://drive/alpha/node/f-2026-1",
            fileName: "Winter light.html",
            quote: "The low sun.",
            anchor: { kind: "selector", selector: "p" },
            note: "First note.",
          },
        ]}
        onClose={onClose}
      />,
    );

    const input = screen.getByLabelText("Your comment");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByLabelText("Your comment")).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: /Remove comment on p/i }));
    expect(screen.queryByText("First note.")).not.toBeInTheDocument();
  });

  it("keeps the comments that did not fit into the draft for the next one", async () => {
    const comment = (id: string, note: string): PassageComment => ({
      id,
      fileLink: "keeper://drive/alpha/node/f-2026-1",
      fileName: "Winter light.html",
      quote: "x".repeat(4_500),
      anchor: { kind: "selector", selector: `#${id}` },
      note,
    });
    const onPutInChat = vi.fn<(draft: string) => Promise<boolean>>(async () => true);
    render(
      <Harness
        initialComments={[comment("one", "First note."), comment("two", "Second note.")]}
        onPutInChat={onPutInChat}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));
    await waitFor(() => expect(screen.queryByText("First note.")).not.toBeInTheDocument());
    expect(screen.getByText("Second note.")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("1 comment did not fit");

    fireEvent.click(screen.getByRole("button", { name: "Put in the chat" }));
    await waitFor(() => expect(screen.queryByText("Second note.")).not.toBeInTheDocument());
    expect(onPutInChat.mock.calls[1]?.[0]).toContain("Second note.");
  });
});
