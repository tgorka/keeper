import { fireEvent, render, screen, within } from "@testing-library/react";
import { expect, it } from "vitest";
import { editCounts } from "@/lib/close-edits";
import { keepDraft, takeDraft } from "@/lib/kept-drafts";
import { KeptText } from "./kept-text";

it.each([
  "session",
  "note",
] as const)("lets a person recover and discard an unreachable %s draft", (kind) => {
  keepDraft({ kind, key: "private-id", text: "This editor is gone" });
  render(<KeptText />);
  fireEvent.click(screen.getByRole("button", { name: "Unsaved text (1)" }));
  const dialog = within(screen.getByRole("dialog"));
  expect(dialog.getByText("This editor is gone")).toBeVisible();
  expect(dialog.queryByText("private-id")).toBeNull();
  fireEvent.click(dialog.getByRole("button", { name: "Discard draft" }));
  fireEvent.click(dialog.getByRole("button", { name: "Keep text" }));
  expect(editCounts().kinds).toContain(kind);
  fireEvent.click(dialog.getByRole("button", { name: "Discard draft" }));
  fireEvent.click(dialog.getByRole("button", { name: "Discard permanently" }));
  expect(takeDraft("private-id")).toBeNull();
  expect(editCounts().kinds).toEqual([]);
});
