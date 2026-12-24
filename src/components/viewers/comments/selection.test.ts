/**
 * Selection extraction and anchor derivation for passage comments (story 1.4, C1-REQ-13):
 * - rendered HTML page (shadow root, skipping synthetic text-run spans, short selector path);
 * - CodeMirror Source & Markdown preview (1-based line or line range, plus read-only DOM selection);
 * - hidden frontmatter line offset.
 */
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { afterEach, describe, expect, it } from "vitest";
import { buildHtmlView, TEXT_RUN_ATTR } from "@/components/viewers/html-view";
import {
  formatAnchor,
  readCodeMirrorSelection,
  readHtmlShadowSelection,
  shortSelectorPath,
} from "./selection";

const mounts: HTMLElement[] = [];

function mountHost(): HTMLDivElement {
  const el = document.createElement("div");
  document.body.appendChild(el);
  mounts.push(el);
  return el;
}

afterEach(() => {
  document.getSelection()?.removeAllRanges();
  for (const el of mounts.splice(0)) {
    el.remove();
  }
});

describe("shortSelectorPath and readHtmlShadowSelection (HTML shadow root)", () => {
  it("builds a short CSS selector path skipping synthetic data-keeper-text-run spans", () => {
    const host = mountHost();
    const root = host.attachShadow({ mode: "open" });
    const built = buildHtmlView(
      "<article><h1>Winter light</h1><p>First paragraph.</p><p>Second paragraph.</p></article>",
    );
    root.replaceChildren(built.node);

    const spans = Array.from(root.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`));
    const second = spans.find((s) => s.textContent === "Second paragraph.");
    expect(second).toBeDefined();
    const textNode = second?.firstChild;
    expect(textNode).not.toBeNull();

    const selector = shortSelectorPath(textNode as Node, root);
    expect(selector).toBe("article > p:nth-of-type(2)");
    expect(selector).not.toContain("span");
    expect(selector).not.toContain(TEXT_RUN_ATTR);
  });

  it("stops at an ancestor with a valid id for a short, stable selector", () => {
    const host = mountHost();
    const root = host.attachShadow({ mode: "open" });
    const main = document.createElement("main");
    const section = document.createElement("section");
    section.id = "harbor-notes";
    const div = document.createElement("div");
    const p1 = document.createElement("p");
    p1.textContent = "First";
    const p2 = document.createElement("p");
    p2.textContent = "Target quote";
    div.append(p1, p2);
    section.append(div);
    main.append(section);
    root.append(main);

    expect(shortSelectorPath(p2.firstChild as Node, root)).toBe(
      "#harbor-notes > div > p:nth-of-type(2)",
    );
  });

  it("caps deep selector paths to at most 4 segments", () => {
    const host = mountHost();
    const root = host.attachShadow({ mode: "open" });
    const built = buildHtmlView(
      "<main><article><section><div><div><p>Deep text</p></div></div></section></article></main>",
    );
    root.replaceChildren(built.node);

    const span = Array.from(root.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).find(
      (s) => s.textContent === "Deep text",
    );
    const selector = shortSelectorPath(span?.firstChild as Node, root);
    expect(selector.split(" > ").length).toBeLessThanOrEqual(4);
    expect(selector.endsWith("p")).toBe(true);
  });

  it("reads a selection inside an open shadow root via root.getSelection() (Chromium) or document.getSelection() (Firefox)", () => {
    const host = mountHost();
    const root = host.attachShadow({ mode: "open" });
    const built = buildHtmlView("<h1>Winter light</h1><p>The low sun over the pier.</p>");
    root.replaceChildren(built.node);

    const pSpan = Array.from(root.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).find(
      (s) => s.textContent === "The low sun over the pier.",
    );
    expect(pSpan).toBeDefined();
    const text = pSpan?.firstChild as Text;
    const range = document.createRange();
    range.setStart(text, 4);
    range.setEnd(text, 11);

    // Firefox path: document.getSelection() holds a range whose startContainer is inside the shadow root.
    const firefoxSel = {
      rangeCount: 1,
      getRangeAt: () => range,
    };
    expect(readHtmlShadowSelection(root, firefoxSel as unknown as Selection)).toEqual({
      quote: "low sun",
      anchor: { kind: "selector", selector: "p" },
      surface: "html",
    });

    // Chromium path: shadowRoot.getSelection() returns the shadow-local selection.
    (root as ShadowRoot & { getSelection?: () => Selection }).getSelection = () =>
      firefoxSel as unknown as Selection;
    expect(readHtmlShadowSelection(root)).toEqual({
      quote: "low sun",
      anchor: { kind: "selector", selector: "p" },
      surface: "html",
    });
  });

  it("supports WebKit/Chromium getComposedRanges when shadow root selection is retargeted", () => {
    const host = mountHost();
    const root = host.attachShadow({ mode: "open" });
    const built = buildHtmlView("<h1>Winter light</h1><p>The low sun.</p>");
    root.replaceChildren(built.node);

    const h1Span = Array.from(root.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).find(
      (s) => s.textContent === "Winter light",
    );
    const text = h1Span?.firstChild as Text;

    const fakeSelection = {
      rangeCount: 0,
      getComposedRanges: () => [
        {
          startContainer: text,
          startOffset: 0,
          endContainer: text,
          endOffset: 6,
          collapsed: false,
        },
      ],
    };

    const passage = readHtmlShadowSelection(root, fakeSelection as unknown as Selection);
    expect(passage).toEqual({
      quote: "Winter",
      anchor: { kind: "selector", selector: "h1" },
      surface: "html",
    });
  });
});

describe("readCodeMirrorSelection (Source and Markdown preview)", () => {
  it("extracts quoted text and 1-based line numbers from a CodeMirror selection", () => {
    const host = mountHost();
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: "line one\nline two\nline three\nline four",
      }),
    });

    // Select "line two" on line 2.
    view.dispatch({ selection: { anchor: 9, head: 17 } });
    expect(readCodeMirrorSelection(view, "source")).toEqual({
      quote: "line two",
      anchor: { kind: "line", line: 2 },
      surface: "source",
    });

    // Multi-line selection spanning lines 2 through 3 (with trailing newline on line 3 not counting as line 4).
    view.dispatch({ selection: { anchor: 9, head: 29 } });
    expect(readCodeMirrorSelection(view, "markdown")).toEqual({
      quote: "line two\nline three",
      anchor: { kind: "line", line: 2, endLine: 3 },
      surface: "markdown",
    });

    // Respects lineOffset when frontmatter is hidden above the markdown preview.
    view.dispatch({ selection: { anchor: 0, head: 8 } });
    expect(readCodeMirrorSelection(view, "markdown", 4)).toEqual({
      quote: "line one",
      anchor: { kind: "line", line: 5 },
      surface: "markdown",
    });

    view.destroy();
  });

  it("formats line, line range, and selector anchors concisely", () => {
    expect(formatAnchor({ kind: "line", line: 12 })).toBe("line 12");
    expect(formatAnchor({ kind: "line", line: 12, endLine: 15 })).toBe("lines 12–15");
    expect(formatAnchor({ kind: "selector", selector: "#intro > p" })).toBe("#intro > p");
  });
});
