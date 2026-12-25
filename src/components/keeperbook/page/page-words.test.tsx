import { act, fireEvent, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { textOn } from "./test/fake-session";
import { surface } from "./test/fake-surface";
import { freshDevice, key, open, press, texts, type } from "./test/open-page";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

beforeEach(freshDevice);
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("words", () => {
  const place = (x = 400, y = 300) => {
    key("t");
    act(() => surface.props?.onPlaceText?.({ x, y }));
    return screen.getByRole("textbox", { name: "Text box" });
  };

  it("puts a caret where one taps, and the first letter makes the box", () => {
    const { session } = open();
    const box = place();
    expect(box).toHaveFocus();
    expect(session.model.doc.elements.size).toBe(0);
    type(box, "H");
    type(box, "i");
    const [element] = session.model.doc.elements.values();
    expect(element).toMatchObject({
      type: "text",
      x: 400,
      w: 480,
      ink: "ink",
      size: "body",
      html: "Hi",
    });
    // Tapped at 300: the line of 40 units is centred there.
    expect(
      session.model.doc.bands.findIndex((band) => band.id === element.band) * 40 + element.y,
    ).toBe(280);
    expect(session.touched).toContain(element.id);
  });

  it("moves a box left just enough at the right edge", () => {
    const { session } = open();
    type(place(1100), "x");
    const [element] = session.model.doc.elements.values();
    expect(element).toMatchObject({ x: 960, w: 240 });
  });

  it("leaves nothing behind when nothing was typed", () => {
    const { session } = open();
    const text = session.model.text;
    fireEvent.keyDown(place(), { key: "Escape" });
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(session.model.text).toBe(text);
  });

  it("takes back a run of typing in one step, and never another person's letters", () => {
    const { session } = open();
    const box = place();
    for (const letter of "ridge") type(box, letter);
    const [{ id }] = session.model.doc.elements.values();
    fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
    expect(texts(session)).toEqual(["ridge"]);
    act(() => session.elsewhere((other) => other.apply({ kind: "text", id, html: "ridge!" })));
    key("z", { ctrlKey: true });
    expect(texts(session).join("")).toContain("!");
    expect(texts(session).join("")).not.toContain("ridge");
  });

  it("keeps the caret when somebody types before it, and both people's letters", () => {
    const { session } = open([textOn(5, "the lake")]);
    key("t");
    fireEvent.click(screen.getByText("the lake"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    type(box, "s");
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "text", id: "t000000001", html: "Follow the lakes" }),
      ),
    );
    expect(box).toHaveTextContent("Follow the lakes");
    type(box, "!");
    expect(texts(session)).toEqual(["Follow the lakes!"]);
  });

  it("leaves a word alone while the keyboard composes it, and loses nobody's letters", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    fireEvent.compositionStart(box);
    type(box, "k");
    const node = box.firstChild;
    act(() =>
      session.elsewhere((other) => other.apply({ kind: "text", id: "t000000001", html: "1abk" })),
    );
    expect(box.firstChild).toBe(node);
    expect(box).toHaveTextContent(/^abk$/);
    type(box, "o");
    expect(texts(session)).toEqual(["1abko"]);
    expect(box.firstChild).toBe(node);
    fireEvent.compositionEnd(box);
    expect(box).toHaveTextContent(/^1abko$/);
    type(box, "!");
    expect(texts(session)).toEqual(["1abko!"]);
  });

  it("stays where it is when room is made above it", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    expect(box).toHaveStyle({ top: "200px" });
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "room", before: other.doc.bands[1].id, count: 2 }),
      ),
    );
    expect(box).toHaveStyle({ top: "280px" });
    expect(box).toHaveFocus();
    type(box, "c");
    expect(texts(session)).toEqual(["abc"]);
  });

  it("makes the whole box bold, italic and larger, before or after the first letter", () => {
    const { session } = open();
    const box = place();
    press("Bold");
    type(box, "a");
    expect(texts(session)).toEqual(["<b>a</b>"]);
    press("Italic");
    expect(texts(session)).toEqual(["<b><i>a</i></b>"]);
    press("Bold");
    press("Text size, 26");
    press("Text size, 36");
    expect([...session.model.doc.elements.values()][0]).toMatchObject({
      html: "<i>a</i>",
      size: "small",
    });
    expect(box).toHaveFocus();
  });

  it("pastes plain text and keeps the event from everybody else", () => {
    const { session } = open();
    const box = place();
    const outside = vi.fn();
    window.addEventListener("paste", outside);
    fireEvent.paste(box, {
      clipboardData: {
        files: [],
        getData: (kind: string) => (kind === "text/plain" ? "a\n<b>c" : "<b>x</b>"),
      },
    });
    window.removeEventListener("paste", outside);
    expect(texts(session)).toEqual(["a<br>&lt;b&gt;c"]);
    expect(outside).not.toHaveBeenCalled();
  });

  it("keeps the links of a box while its words are edited", () => {
    const { session } = open([textOn(5, 'see <a href="https://example.org/">map</a> now')]);
    key("t");
    fireEvent.click(screen.getByText(/see/));
    type(screen.getByRole("textbox", { name: "Text box" }), "!");
    expect(texts(session)).toEqual(['see <a href="https://example.org/">map</a> now!']);
  });

  it("takes an emptied box off the page", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    box.replaceChildren();
    fireEvent.input(box);
    fireEvent.keyDown(box, { key: "Escape" });
    expect(session.model.doc.elements.size).toBe(0);
  });

  it("grows the page under a box near its end, in the same step", () => {
    const { session } = open();
    const box = place(100, 1500);
    type(box, "x");
    expect(session.model.doc.bands).toHaveLength(60);
    fireEvent.keyDown(box, { key: "Escape" });
    key("z", { ctrlKey: true });
    expect(session.model.doc.elements.size).toBe(0);
    expect(session.model.doc.bands).toHaveLength(40);
  });

  it("lets a box go that somebody deletes, and does not bring it back by closing it", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    act(() => session.elsewhere((other) => other.apply({ kind: "remove", ids: ["t000000001"] })));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(session.model.doc.elements.size).toBe(0);
  });

  it("keeps a word that was being composed when its box was deleted, once", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    fireEvent.compositionStart(box);
    act(() => session.elsewhere((other) => other.apply({ kind: "remove", ids: ["t000000001"] })));
    type(box, "k");
    fireEvent.compositionEnd(box);
    expect(texts(session)).toEqual(["abk"]);
    expect(screen.getAllByText("abk")).toHaveLength(1);
  });

  it("takes the words when a program sends words and a picture of them", () => {
    const { session } = open();
    const box = place();
    const picture = new File(["x"], "cells.png", { type: "image/png" });
    fireEvent.paste(box, {
      clipboardData: {
        files: [picture],
        getData: (kind: string) => (kind === "text/plain" ? "4 rows" : ""),
      },
    });
    expect(texts(session)).toEqual(["4 rows"]);
    expect(session.added).toEqual([]);
  });

  it("ends the writing when the page may no longer be written", () => {
    const { session } = open();
    type(place(), "kept");
    act(() => session.tell({ writable: false, save: "read_only", notice: "role_lost" }));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(texts(session)).toEqual(["kept"]);
  });

  it("takes a run of typing back in one step under Strict Mode too, after words that were there", () => {
    const { session } = open([textOn(5, "abc")]);
    key("t");
    fireEvent.click(screen.getByText("abc"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    for (const letter of "def") type(box, letter);
    key("z", { ctrlKey: true });
    expect(texts(session)).toEqual(["abc"]);
  });

  it("keeps a composed word whose box was deleted, also when its last letter does not change any more", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    fireEvent.compositionStart(box);
    type(box, "k");
    act(() => session.elsewhere((other) => other.apply({ kind: "remove", ids: ["t000000001"] })));
    // The word is accepted as it already stands.
    fireEvent.compositionEnd(box);
    expect(texts(session)).toEqual(["abk"]);
    key("Escape");
    expect(texts(session)).toEqual(["abk"]);
  });

  it("lets a deleted box go when the word composed in it is given up", () => {
    const { session } = open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    fireEvent.compositionStart(box);
    type(box, "k");
    act(() => session.elsewhere((other) => other.apply({ kind: "remove", ids: ["t000000001"] })));
    box.textContent = "ab";
    fireEvent.compositionEnd(box);
    expect(texts(session)).toEqual([]);
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("gives the keyboard a way to the bar of the box and back to the caret", () => {
    const { session } = open([textOn(5, "abcd")]);
    key("t");
    fireEvent.click(screen.getByText("abcd"));
    const box = screen.getByRole("textbox", { name: "Text box" });
    document.getSelection()?.collapse(box.firstChild, 2);
    fireEvent.keyDown(box, { key: "Tab" });
    const bold = screen.getByRole("button", { name: "Bold" });
    expect(bold).toHaveFocus();
    fireEvent.click(bold);
    fireEvent.keyDown(bold, { key: "ArrowRight" });
    const italic = screen.getByRole("button", { name: "Italic" });
    expect(italic).toHaveFocus();
    // The caret is where it was, also when somebody writes before it meanwhile.
    act(() =>
      session.elsewhere((other) =>
        other.apply({ kind: "text", id: "t000000001", html: "<b>Xabcd</b>" }),
      ),
    );
    fireEvent.keyDown(italic, { key: "Tab", shiftKey: true });
    expect(box).toHaveFocus();
    type(box, "!");
    expect(texts(session)).toEqual(["<b>Xab!cd</b>"]);
  });

  it("ends the writing when the keyboard goes on from the bar", () => {
    open([textOn(5, "ab")]);
    key("t");
    fireEvent.click(screen.getByText("ab"));
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Tab" });
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    act(() => screen.getByRole("button", { name: "More" }).focus());
    expect(screen.queryByRole("textbox")).toBeNull();
  });
});
