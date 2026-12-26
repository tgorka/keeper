/** A page begins with its own words: what is folded as its properties, what never is, and that no byte changes. */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { frontBlockOf } from "./front-matter";
import { RawRenderedView } from "./raw-rendered-view";
import { TextEditorSurface } from "./text-viewer";

const FRONT = [
  "---",
  "type: Meeting",
  'title: "**Harbor** plan"',
  "tags: [pier, tide]",
  "people:",
  "  - Ada",
  "  - Ben",
  "keeper:",
  "  view: list",
  "link: '<b onclick=x>no</b>'",
  "---",
  "",
  "",
].join("\n");
const BODY = "# Harbor walk\n\nAt first light.\n";

describe("the properties at the head of a page", () => {
  it("are the block, the end of its line and one empty line", () => {
    expect(frontBlockOf(FRONT + BODY)).toBe(FRONT);
    expect(frontBlockOf("---\na: 1\n---\nText")).toBe("---\na: 1\n---\n");
    expect(frontBlockOf("---\na: 1\n---")).toBe("---\na: 1\n---");
    expect(frontBlockOf(`\u{feff}---\r\na: 1\r\n---\r\n\r\nText`)).toBe(
      "\u{feff}---\r\na: 1\r\n---\r\n\r\n",
    );
  });

  it("are found though this reader does not take every value apart", () => {
    const said = '---\nsummary: |\n  Two lines\n  of it.\nZażółć: tak\n"a b": &x 1\n---\n';
    expect(frontBlockOf(`${said}Text`)).toBe(said);
  });

  it.each([
    ["a rule over a heading", "---\n# Heading\n---\nText"],
    ["a rule over prose", "---\nNote: this is prose.\nIt goes on here.\n---\nText"],
    ["a block that never ends", "---\na: 1\nText"],
    ["an empty one", "---\n---\nText"],
    ["a longer rule", "---\na: 1\n-----\nText"],
    ["none", "Text\n---\na: 1\n---\n"],
  ])("are not %s", (_, text) => {
    expect(frontBlockOf(text)).toBeNull();
  });
});

/** The views over a buffer, as the map's viewer holds one. */
function Page({
  text,
  said,
  note = true,
}: {
  text: string;
  said?: (next: string) => void;
  note?: boolean;
}) {
  const [content, setContent] = useState(text);
  return (
    <RawRenderedView
      fileName="a.md"
      loadedFrom={{ profileOrVaultId: null, relativePath: "a.md" }}
      format="markdown"
      rendered="markdown"
      language="markdown"
      content={content}
      readOnly={!note}
      noteMode={note}
      foldProperties
      onChange={(next) => {
        said?.(next);
        setContent(next);
      }}
      editor={TextEditorSurface}
      cookie={{ read: () => "", write: () => {} }}
    />
  );
}
const editor = () => document.querySelector<HTMLElement>(".cm-content");
const fold = () => document.querySelector<HTMLDetailsElement>('[data-slot="front-matter"]');
const there = () => waitFor(() => expect(editor()).not.toBeNull(), { timeout: 8_000 });

describe("a page with properties", () => {
  it("shows its own words first, and its properties as plain text once asked", async () => {
    render(<Page text={FRONT + BODY} note={false} />);
    await there();
    expect(
      editor()?.textContent?.startsWith("#") || editor()?.textContent?.startsWith("Harbor"),
    ).toBe(true);
    expect(editor()).not.toHaveTextContent("type: Meeting");
    expect(fold()?.open).toBe(false);
    const line = screen.getByText("Meeting · 6 properties");
    fireEvent.click(line);
    const pairs = [...document.querySelectorAll("dt")].map((name) => [
      name.textContent,
      name.nextElementSibling?.textContent,
    ]);
    expect(pairs).toEqual([
      ["type", "Meeting"],
      ["title", "**Harbor** plan"],
      ["tags", "pier, tide"],
      ["people", "Ada, Ben"],
      ["keeper", "view: list"],
      ["link", "<b onclick=x>no</b>"],
    ]);
    expect(fold()?.querySelector("b, strong, a")).toBeNull();
  });

  it("shows as written what its reader does not take apart", async () => {
    render(<Page text={"---\nsummary: |\n  Two lines\n  of it.\n---\nText\n"} note={false} />);
    await there();
    expect(screen.getByText("1 property")).toBeInTheDocument();
    expect(fold()?.querySelector("pre")?.textContent).toBe("summary: |\n  Two lines\n  of it.");
  });

  it("keeps every byte of them in what is written in Note", async () => {
    const said = vi.fn();
    render(<Page text={FRONT + BODY} said={said} />);
    await there();
    const view = EditorView.findFromDOM(document.querySelector(".cm-editor") as HTMLElement);
    expect(view?.state.doc.toString()).toBe(BODY);
    act(() => view?.dispatch({ changes: { from: 0, insert: "Mine. " } }));
    expect(said).toHaveBeenLastCalledWith(`${FRONT}Mine. ${BODY}`);
    expect(screen.getByText("Meeting · 6 properties")).toBeInTheDocument();
  });

  it("folds nothing under the caret of somebody who types a rule at the top", async () => {
    const said = vi.fn();
    render(<Page text={BODY} said={said} />);
    await there();
    const view = EditorView.findFromDOM(document.querySelector(".cm-editor") as HTMLElement);
    act(() => view?.dispatch({ changes: { from: 0, insert: "---\na: 1\n---\n" } }));
    expect(said).toHaveBeenLastCalledWith(`---\na: 1\n---\n${BODY}`);
    expect(fold()).toBeNull();
    expect(view?.state.doc.toString()).toBe(`---\na: 1\n---\n${BODY}`);
  });

  it("has all of the file in Source", async () => {
    render(<Page text={FRONT + BODY} />);
    await there();
    fireEvent.click(screen.getByRole("tab", { name: "Source" }));
    await waitFor(() => expect(editor()).toHaveTextContent("type: Meeting"), { timeout: 8_000 });
    expect(fold()).toBeNull();
  });
});
