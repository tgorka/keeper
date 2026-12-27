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
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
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

  it("persists unfinished passage-comment composer text on an owned HeldWords and settles on Add or Cancel (Important #8)", () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const selection: PassageSelection = {
      quote: "The low sun.",
      anchor: { kind: "selector", selector: "p" },
      surface: "html",
    };

    // Typing into the composer persists immediately to Rust recovery storage (survives stop/restart).
    const first = render(<Harness selection={selection} initialComposing />);
    const input = screen.getByLabelText("Your comment");
    fireEvent.change(input, { target: { value: "Half-written critique before stop" } });
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [
          expect.objectContaining({
            domain: "comments:draft",
            name: "Comment draft on Winter light.html",
            text: expect.stringContaining("Half-written critique before stop"),
          }),
        ],
      },
    ]);
    const draftId = untold()[0].texts[0].id;

    // Unmounting before Add loosens the draft so it is offered for copy recovery.
    first.unmount();
    expect(untold()[0]?.loose).toContain(draftId);
    expect(keptTextsStore.getState().offers).toContainEqual(
      expect.objectContaining({
        id: draftId,
        text: expect.stringContaining("Half-written critique before stop"),
      }),
    );

    // Submitting with Add settles the unfinished composer draft cleanly.
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const second = render(<Harness selection={selection} initialComposing />);
    const secondInput = screen.getByLabelText("Your comment");
    fireEvent.change(secondInput, { target: { value: "Finished comment" } });
    const addedId = untold()[0].texts[0].id;
    fireEvent.click(screen.getByRole("button", { name: "Add comment" }));
    expect(untold()).toMatchObject([{ turn: 3, texts: [], ended: [{ id: addedId }] }]);
    second.unmount();

    // Cancelling with Escape settles the unfinished composer draft cleanly too.
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const third = render(<Harness selection={selection} initialComposing />);
    const thirdInput = screen.getByLabelText("Your comment");
    fireEvent.change(thirdInput, { target: { value: "Cancelled draft" } });
    const cancelledId = untold()[0].texts[0].id;
    fireEvent.keyDown(thirdInput, { key: "Escape" });
    expect(untold()).toMatchObject([{ turn: 3, texts: [], ended: [{ id: cancelledId }] }]);
    third.unmount();
  });
});
