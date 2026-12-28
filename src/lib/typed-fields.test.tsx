/** A field that nobody answers for: what is typed there is never called kept, and a secret's is never looked at. */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { chatDraftRevision, resetDraftWritesForTest, writeAllNow } from "@/lib/draft-writes";
import { KEPT, NOTHING_TO_KEEP, SAVED_ON_LEAVING, SECRET, savedWhen } from "@/lib/field-marks";
import { followTypedFields } from "@/lib/typed-fields";

let stop: () => void;
beforeEach(() => {
  resetDraftWritesForTest();
  stop = followTypedFields();
});
afterEach(() => {
  cleanup();
  stop();
});
const field = () => screen.getByTestId("field");
/** As a person does: they come into the field, and write. */
const type = (value: string, at: HTMLElement = field()) => {
  fireEvent.focusIn(at);
  fireEvent.input(at, { target: { value } });
};

it.each([
  ["a line", <input key="f" data-testid="field" />],
  ["a longer text", <textarea key="f" data-testid="field" />],
  ["a number", <input key="f" data-testid="field" type="number" />],
])("does not call %s kept that nobody answers for", async (_, drawn) => {
  render(drawn);
  expect(await writeAllNow("lock")).toBe(true);
  type("12");
  expect(await writeAllNow("lock")).toBe(false);
  expect(await writeAllNow("quit")).toBe(false);
  // As it was before: nothing is lost with it.
  type("");
  expect(await writeAllNow("lock")).toBe(true);
  type("13");
  expect(await writeAllNow("lock")).toBe(false);
  // The person left it with its form.
  cleanup();
  expect(await writeAllNow("lock")).toBe(true);
});

it("knows what is typed into a text that is no field", async () => {
  render(
    <div data-testid="field" contentEditable suppressContentEditableWarning>
      as it was
    </div>,
  );
  fireEvent.focusIn(field());
  field().textContent = "as it is";
  fireEvent.input(field());
  expect(await writeAllNow("lock")).toBe(false);
});

it.each([
  ["whose editor keeps it", KEPT],
  ["that asks for something", NOTHING_TO_KEEP],
  ["of a secret", SECRET],
])("says nothing against a field %s", async (_, mark) => {
  render(
    <div {...mark}>
      <input data-testid="field" />
    </div>,
  );
  type("typed");
  expect(await writeAllNow("lock")).toBe(true);
});

it.each([
  { type: "search" },
  { role: "combobox" },
  { role: "searchbox" },
])("takes %o for a question", async (props) => {
  render(<input data-testid="field" {...props} />);
  type("typed");
  expect(await writeAllNow("lock")).toBe(true);
});

it("never looks at a password, nor at a key that is drawn as a text", async () => {
  // Not by React, which reads the fields it draws.
  document.body.innerHTML = '<input type="password"><textarea data-typed="secret"></textarea>';
  const looked = vi.fn();
  for (const at of document.body.children) {
    Object.defineProperty(at, "value", { get: looked });
    Object.defineProperty(at, "textContent", { get: looked });
    fireEvent.focusIn(at);
    fireEvent.input(at);
    fireEvent.focusOut(at);
  }
  expect(await writeAllNow("lock")).toBe(true);
  expect(looked).not.toHaveBeenCalled();
  expect(SECRET["data-typed"]).toBe("secret");
  document.body.innerHTML = "";
});

it("goes by its form where the field shows on what was saved", async () => {
  const drawn = (isSaved: boolean) => <input data-testid="field" {...savedWhen(isSaved)} />;
  const { rerender } = render(drawn(true));
  type("typed");
  rerender(drawn(false));
  expect(await writeAllNow("lock")).toBe(false);
  rerender(drawn(true));
  expect(await writeAllNow("lock")).toBe(true);
});

it("counts what is saved on leaving only until the person leaves", async () => {
  render(<input data-testid="field" {...SAVED_ON_LEAVING} />);
  type("typed");
  expect(await writeAllNow("lock")).toBe(false);
  fireEvent.focusOut(field());
  expect(await writeAllNow("lock")).toBe(true);
  type("typed on");
  expect(await writeAllNow("lock")).toBe(false);
});

it("takes an editor's mark for its own words, and not for those of a form drawn in it", async () => {
  render(
    <div contentEditable suppressContentEditableWarning data-testid="editor" {...KEPT}>
      <input data-testid="field" />
    </div>,
  );
  fireEvent.input(screen.getByTestId("editor"));
  expect(await writeAllNow("lock")).toBe(true);
  type("typed");
  expect(await writeAllNow("lock")).toBe(false);
});

it("sees through a page that stands in a shadow", async () => {
  render(
    <>
      <div data-testid="kept" {...KEPT} />
      <div data-testid="bare" />
    </>,
  );
  const typeIn = (id: string) => {
    const root = screen.getByTestId(id).attachShadow({ mode: "open" });
    const words = root.appendChild(document.createElement("textarea"));
    words.value = "typed";
    words.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true }));
  };
  typeIn("kept");
  expect(await writeAllNow("lock")).toBe(true);
  typeIn("bare");
  expect(await writeAllNow("lock")).toBe(false);
});

it("has whoever asks just now ask again, and once for as long as nobody asked", async () => {
  render(<input data-testid="field" />);
  const before = chatDraftRevision();
  type("a");
  expect(chatDraftRevision()).toBe(before + 1);
  type("ab");
  type("abc");
  expect(chatDraftRevision()).toBe(before + 1);
  type("");
  await writeAllNow("lock");
  type("a");
  expect(chatDraftRevision()).toBe(before + 2);
});
