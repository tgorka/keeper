/**
 * Story 55.5 — what the HTML view shows, what it refuses, and what it writes.
 *
 * The safety cases are first because they are the reason this module is allowed
 * to exist at all: a repo whose rule is `textContent`, never `innerHTML` is
 * entitled to ask a renderer of HTML to prove itself.
 */
import { describe, expect, it } from "vitest";
import {
  buildHtmlView,
  HTML_ADDRESS_CLASS,
  scanTextRuns,
  spliceRun,
  spliceText,
  TEXT_RUN_ATTR,
} from "./html-view";

/** What a reader sees, with the address captions folded in as they appear. */
function shown(source: string): string {
  const host = document.createElement("div");
  host.appendChild(buildHtmlView(source).node);
  return host.textContent ?? "";
}

function built(source: string): HTMLElement {
  const host = document.createElement("div");
  host.appendChild(buildHtmlView(source).node);
  return host;
}

describe("what never survives", () => {
  it("drops a script, its content included", () => {
    const host = built("<p>before</p><script>alert(1)</script><p>after</p>");

    expect(host.querySelector("script")).toBeNull();
    expect(host.textContent).toBe("beforeafter");
    // Not "the text of the script is shown": a program is not prose.
    expect(host.textContent).not.toContain("alert");
  });

  it("drops a style rather than applying it to this application's own DOM", () => {
    const host = built("<style>body { display: none }</style><p>hello</p>");

    expect(host.querySelector("style")).toBeNull();
    expect(host.textContent).toBe("hello");
  });

  it("drops an event handler and keeps the element", () => {
    const host = built('<p onclick="steal()" title="t">text</p>');

    const paragraph = host.querySelector("p");
    expect(paragraph).not.toBeNull();
    expect(paragraph?.getAttribute("onclick")).toBeNull();
    // `title` is not on `p`'s allowlist either — the list is per element, so an
    // attribute nobody chose for this element does not arrive by accident.
    expect(paragraph?.getAttribute("title")).toBeNull();
    expect(paragraph?.textContent).toBe("text");
  });

  it("refuses a javascript: href and keeps the link's text", () => {
    const host = built('<a href="javascript:alert(1)">click</a>');

    const anchor = host.querySelector("a");
    expect(anchor?.getAttribute("href")).toBeNull();
    expect(anchor?.textContent).toBe("click");
  });

  it("keeps an ordinary href", () => {
    expect(
      built('<a href="https://example.org/x">go</a>').querySelector("a")?.getAttribute("href"),
    ).toBe("https://example.org/x");
  });

  it("shows a remote image's address instead of requesting it", () => {
    const host = built('<img src="https://tracker.example/p.png" alt="">');

    // NFR-11: opening a document must not report that it was opened.
    expect(host.querySelector("img")).toBeNull();
    const caption = host.querySelector(`.${HTML_ADDRESS_CLASS}`);
    expect(caption?.textContent).toBe("image: https://tracker.example/p.png");
  });

  it("unwraps an element it does not know rather than losing its text", () => {
    expect(shown("<custom-thing>kept</custom-thing>")).toBe("kept");
  });

  it("builds nothing from an iframe", () => {
    const host = built('<iframe src="https://x/"></iframe><p>after</p>');
    expect(host.querySelector("iframe")).toBeNull();
    expect(host.textContent).toBe("after");
  });
});

describe("the text runs", () => {
  it("records each run's offsets in the source", () => {
    const source = "<p>alpha</p><p>beta</p>";
    const runs = scanTextRuns(source);

    expect(runs.map((run) => run.raw)).toEqual(["alpha", "beta"]);
    expect(source.slice(runs[0].from, runs[0].to)).toBe("alpha");
    expect(source.slice(runs[1].from, runs[1].to)).toBe("beta");
  });

  it("gives a script's content no run, so the runs after it do not shift", () => {
    // The alignment this whole module rests on: the parser makes no text node
    // for raw-text content, so the scanner must make no run for it.
    const source = "<p>a</p><script>var x = '<p>fake</p>';</script><p>b</p>";
    expect(scanTextRuns(source).map((run) => run.raw)).toEqual(["a", "b"]);
  });

  it("skips comments", () => {
    expect(scanTextRuns("<p>a</p><!-- note --><p>b</p>").map((r) => r.raw)).toEqual(["a", "b"]);
  });

  it("aligns every rendered span with the run it came from", () => {
    const source = "<h1>Title</h1><p>Body <b>bold</b> tail</p>";
    const view = buildHtmlView(source);
    const host = document.createElement("div");
    host.appendChild(view.node);

    for (const span of Array.from(host.querySelectorAll(`[${TEXT_RUN_ATTR}]`))) {
      const run = view.runs[Number(span.getAttribute(TEXT_RUN_ATTR))];
      expect(source.slice(run.from, run.to)).toBe(run.raw);
      expect(span.textContent).toBe(run.raw);
    }
  });

  it("renders an entity as its character while the run keeps the source", () => {
    const source = "<p>Tom &amp; Jerry</p>";
    const view = buildHtmlView(source);
    const host = document.createElement("div");
    host.appendChild(view.node);

    expect(host.textContent).toBe("Tom & Jerry");
    // The run is what the FILE says, which is what a splice has to match.
    expect(view.runs[0].raw).toBe("Tom &amp; Jerry");
  });

  it("finds nothing to edit in an empty file", () => {
    expect(buildHtmlView("").runs).toEqual([]);
    expect(shown("")).toBe("");
  });

  it("renders a fragment with no html or body element", () => {
    expect(shown("just text")).toBe("just text");
  });
});

describe("splicing an edit back", () => {
  const source = "<p>alpha</p><p>beta</p>";

  it("replaces one run and leaves every other byte alone", () => {
    const runs = scanTextRuns(source);
    const result = spliceText(source, runs[1], "BETA");

    expect(result).toEqual({ ok: true, text: "<p>alpha</p><p>BETA</p>" });
  });

  it("refuses when the bytes at the range are not the bytes it was built from", () => {
    const runs = scanTextRuns(source);
    // The buffer moved under the view — someone typed in Source, a sync landed.
    const moved = `<h1>heading</h1>${source}`;

    const result = spliceText(moved, runs[1], "BETA");

    expect(result.ok).toBe(false);
    // A mapping bug costs an edit. It must never cost a file.
    expect(result.ok === false && result.reason).toContain("changed underneath");
  });

  it("refuses a range that is not inside the source at all", () => {
    expect(spliceText("short", { raw: "x", from: 100, to: 200 }, "y").ok).toBe(false);
  });

  it("accepts an empty replacement, which is a reader deleting a paragraph's text", () => {
    const runs = scanTextRuns(source);
    expect(spliceText(source, runs[0], "")).toEqual({ ok: true, text: "<p></p><p>beta</p>" });
  });

  it("escapes typed <, > and & so markup cannot corrupt the source (C1-REQ-03)", () => {
    const runs = scanTextRuns(source);
    expect(spliceText(source, runs[0], "a < b & c > d")).toEqual({
      ok: true,
      text: "<p>a &lt; b &amp; c &gt; d</p><p>beta</p>",
    });
    expect(spliceText(source, runs[1], "<script>alert(1)</script>")).toEqual({
      ok: true,
      text: "<p>alpha</p><p>&lt;script&gt;alert(1)&lt;/script&gt;</p>",
    });
  });
});

describe("full HTML documents and body range alignment (C1-REQ-01)", () => {
  const FULL_DOCUMENT = [
    "<!DOCTYPE html>",
    '<html lang="en">',
    "<head>",
    '  <meta charset="utf-8">',
    "  <title>Harbor &amp; Tide</title>",
    "  <style>.lead { color: red; }</style>",
    "  <!-- head comment -->",
    "</head>",
    "<body>",
    '  <h1 class="lead">Heading</h1>',
    "  <p>Tom &amp; Jerry</p>",
    "  <p>Second paragraph</p>",
    "</body>",
    "</html>",
  ].join("\n");

  it("does not shift body ranges when head holds title, meta, styles and comments", () => {
    const view = buildHtmlView(FULL_DOCUMENT);
    const host = document.createElement("div");
    host.appendChild(view.node);

    const spans = Array.from(host.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).filter(
      (span) => (span.textContent ?? "").trim() !== "",
    );
    expect(spans.map((span) => span.textContent)).toEqual([
      "Heading",
      "Tom & Jerry",
      "Second paragraph",
    ]);

    const headingRun = view.runs[Number(spans[0].getAttribute(TEXT_RUN_ATTR))];
    const entitiesRun = view.runs[Number(spans[1].getAttribute(TEXT_RUN_ATTR))];
    const secondRun = view.runs[Number(spans[2].getAttribute(TEXT_RUN_ATTR))];

    expect(FULL_DOCUMENT.slice(headingRun.from, headingRun.to)).toBe("Heading");
    expect(FULL_DOCUMENT.slice(entitiesRun.from, entitiesRun.to)).toBe("Tom &amp; Jerry");
    expect(FULL_DOCUMENT.slice(secondRun.from, secondRun.to)).toBe("Second paragraph");
  });

  it("keeps body runs aligned when head or leading style has no explicit body tag", () => {
    for (const source of [
      "<head><title>Title</title></head>\n<p>Body text</p>",
      "<style>.lead{color:red}</style>\n<p>Body text</p>",
      "<title>Only title</title><p>Body text</p>",
    ]) {
      const view = buildHtmlView(source);
      const host = document.createElement("div");
      host.appendChild(view.node);
      const span = Array.from(host.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).find(
        (el) => el.textContent === "Body text",
      );
      expect(span, source).toBeDefined();
      const run = view.runs[Number(span?.getAttribute(TEXT_RUN_ATTR))];
      expect(source.slice(run.from, run.to), source).toBe("Body text");
    }
  });

  it("does not shift later runs past inline SVG text, void embed tags or quoted > in attributes", () => {
    const source =
      '<svg viewBox="0 0 10 10"><text>Label</text></svg>' +
      '<embed src="x">' +
      '<p title="1 > 0">After</p>';
    const view = buildHtmlView(source);
    const host = document.createElement("div");
    host.appendChild(view.node);

    const span = Array.from(host.querySelectorAll<HTMLElement>(`[${TEXT_RUN_ATTR}]`)).find(
      (el) => el.textContent === "After",
    );
    expect(span).toBeDefined();
    const run = view.runs[Number(span?.getAttribute(TEXT_RUN_ATTR))];
    expect(source.slice(run.from, run.to)).toBe("After");
  });

  it("keeps stray < inside text intact and updates every later run offset across spliceRun (C1-REQ-02)", () => {
    const initial = "<p>1 < 2</p><p>tail</p>";
    const view = buildHtmlView(initial);
    expect(view.runs.map((r) => r.raw)).toEqual(["1 < 2", "tail"]);

    const first = spliceRun(initial, view.runs, 0, "");
    expect(first.ok).toBe(true);
    if (!first.ok) return;
    expect(first.text).toBe("<p></p><p>tail</p>");

    const second = spliceRun(first.text, first.runs, 0, "a & b < c");
    expect(second.ok).toBe(true);
    if (!second.ok) return;
    expect(second.text).toBe("<p>a &amp; b &lt; c</p><p>tail</p>");

    const third = spliceRun(second.text, second.runs, 1, "end > start");
    expect(third.ok).toBe(true);
    if (!third.ok) return;
    expect(third.text).toBe("<p>a &amp; b &lt; c</p><p>end &gt; start</p>");
  });
});

/**
 * Journey E02 S4 security review (H1, M4, M7): the vectors that got past the
 * first filters, asserted on the built DOM itself — what a reader's click or
 * the style engine would act on — never on a spy of a request.
 */
describe("hostile documents, as the built DOM holds them", () => {
  /** Every attribute value and stylesheet the built view carries. */
  function carried(source: string): string[] {
    const view = buildHtmlView(source);
    const host = document.createElement("div");
    host.appendChild(view.node);
    const values: string[] = [...view.styles];
    for (const element of Array.from(host.querySelectorAll("*"))) {
      for (const attribute of Array.from(element.attributes)) {
        values.push(`${element.tagName.toLowerCase()}[${attribute.name}]=${attribute.value}`);
      }
    }
    return values;
  }

  /** Whether `value` names anything the engine would fetch or run. */
  const fetches = (value: string) =>
    /(^|[^\w-])url\(\s*(?!['"]?(data:|#))|(^|[^\w-])(image-set|image|cross-fade|src)\s*\(|@import|\\/i.test(
      value,
    );

  it.each([
    ["an entity newline", '<a href="java&#x0a;script:alert(1)">x</a>'],
    ["an entity tab", '<a href="java&#x09;script:alert(1)">x</a>'],
    ["an entity carriage return", '<a href="java&#x0d;script:alert(1)">x</a>'],
    ["a leading C0 control", '<a href="&#x01;javascript:alert(1)">x</a>'],
    ["leading spaces and a NUL", '<a href=" &#x00;javascript:alert(1)">x</a>'],
    ["a control inside the scheme", '<a href="java&#x01;script:alert(1)">x</a>'],
    ["upper case", '<a href="JaVaScRiPt:alert(1)">x</a>'],
    ["data", '<a href="data:text/html,<script>alert(1)</script>">x</a>'],
    ["vbscript", '<a href="vbscript:msgbox(1)">x</a>'],
    ["file", '<a href="file:///etc/passwd">x</a>'],
    ["a relative path into keeper's own origin", '<a href="/index.html">x</a>'],
    ["a fragment", '<a href="#top">x</a>'],
  ])("drops a link's href: %s", (_name, source) => {
    const anchor = built(source).querySelector("a");
    expect(anchor).not.toBeNull();
    expect(anchor?.getAttribute("href")).toBeNull();
    expect(anchor?.textContent).toBe("x");
  });

  it.each([
    ["https", "https://example.org/x"],
    ["http", "http://example.org/x"],
    ["mailto", "mailto:a@example.org"],
    ["keeper", "keeper://d/tgdrive/node/n1"],
  ])("keeps a %s link", (_name, href) => {
    expect(built(`<a href="${href}">x</a>`).querySelector("a")?.getAttribute("href")).toBe(href);
  });

  it("strips the URL parser's ignorable characters from a kept link", () => {
    expect(
      built('<a href=" htt&#x0a;ps://example.org/x ">x</a>')
        .querySelector("a")
        ?.getAttribute("href"),
    ).toBe("https://example.org/x");
  });

  it("drops every event handler, form, meta refresh and remote image", () => {
    const host = built(
      [
        '<meta http-equiv="refresh" content="0;url=https://example.org/">',
        '<p onclick="alert(1)" onmouseover="alert(2)">p</p>',
        '<img src="x" onerror="alert(3)">',
        '<img src="https://example.org/pixel.png" alt="pixel">',
        '<form action="https://example.org/" method="post"><input name="q" value="v"><button formaction="javascript:alert(4)">go</button></form>',
        '<svg onload="alert(5)"><a href="javascript:alert(6)"><text>t</text></a><image href="https://example.org/i.png"/><use href="https://example.org/s.svg#a"/></svg>',
      ].join(""),
    );
    expect(host.querySelector("meta, form, input, button, image, use, script")).toBeNull();
    for (const element of Array.from(host.querySelectorAll("*"))) {
      for (const attribute of Array.from(element.attributes)) {
        expect(attribute.name.startsWith("on"), attribute.name).toBe(false);
        expect(attribute.value, attribute.name).not.toMatch(/javascript:|https?:/i);
      }
    }
    expect(host.querySelector("img[src]")).toBeNull();
  });

  it.each([
    [
      "@import at the end of a sheet",
      '<style>p{color:red} @import "https://example.org/a.css"</style>',
    ],
    ["@import with an escape", "<style>@\\69 mport url(https://example.org/a.css);</style>"],
    ["url() with escapes", "<style>p{background:u\\72 l(https://example.org/a.png)}</style>"],
    ["url() split by a comment", "<style>p{background:u/**/rl(https://example.org/a.png)}</style>"],
    ["url() left open at the end", "<style>p{background:url(https://example.org/a.png</style>"],
    [
      "image-set with a bare string",
      '<style>p{background:image-set("https://example.org/a.png" 1x)}</style>',
    ],
    [
      "-webkit-image-set",
      "<style>p{background:-webkit-image-set('https://example.org/a.png' 1x)}</style>",
    ],
    ["image()", '<style>p{background:image("https://example.org/a.png")}</style>'],
    [
      "inline style with an escape",
      '<p style="background:\\75 rl(https://example.org/a.png)">p</p>',
    ],
    [
      "inline image-set",
      "<p style=\"background-image:image-set('https://example.org/a.png' 1x)\">p</p>",
    ],
    ["a font face", "<style>@font-face{font-family:x;src:url(https://example.org/f.woff)}</style>"],
    ["an SVG fill", '<svg><rect fill="url(https://example.org/p.svg#g)"/></svg>'],
    [
      "an SVG stroke with an escape",
      '<svg><rect stroke="\\75 rl(https://example.org/p.svg#g)"/></svg>',
    ],
    ["an SVG style", '<svg><rect style="fill:url(https://example.org/p.svg#g)"/></svg>'],
  ])("carries no fetching CSS value: %s", (_name, source) => {
    const values = carried(source);
    for (const value of values) {
      expect(fetches(value), value).toBe(false);
      expect(value, value).not.toContain('example.org/a.css")');
    }
  });

  it("keeps a gradient reference, a colour and a data: image", () => {
    const values = carried(
      '<svg><rect fill="url(#grad)" stroke="#336699"/></svg><p style="background:url(data:image/png;base64,AAAA)">p</p>',
    );
    expect(values).toContain("rect[fill]=url(#grad)");
    expect(values).toContain("rect[stroke]=#336699");
    expect(values.some((v) => v.includes("url(data:image/png;base64,AAAA)"))).toBe(true);
  });
});

/** Security re-check L4, L6: what a kept link and an SVG value are, exactly. */
describe("links and SVG values, read as the engine reads them", () => {
  const href = (source: string) => built(source).querySelector("a")?.getAttribute("href") ?? null;

  it.each([
    ["user info before the host", '<a href="https://bank.example@evil.example/">x</a>'],
    ["a password", '<a href="https://user:pw@example.org/">x</a>'],
    ["https without slashes", '<a href="https:example.org/x">x</a>'],
    ["an unparseable host", '<a href="https://exa mple.org/">x</a>'],
  ])("drops a web link with %s", (_name, source) => {
    expect(href(source)).toBeNull();
  });

  it("shows a web link as the URL parser makes it: punycode and encoded marks", () => {
    expect(href('<a href="https://bücher.example/a b">x</a>')).toBe(
      "https://xn--bcher-kva.example/a%20b",
    );
    // A right-to-left override in the path is percent-encoded, never shown as an override.
    expect(href('<a href="https://example.org/&#x202E;fdp.exe">x</a>')).toBe(
      "https://example.org/%E2%80%AEfdp.exe",
    );
  });

  it("strips controls and bidirectional marks from mail and keeper links", () => {
    expect(href('<a href="mailto:a&#x202E;moc.elpmaxe@b">x</a>')).toBe("mailto:amoc.elpmaxe@b");
    // An interior C0 control and a right-to-left mark (`&#x85;` is not one: HTML reads it as "…").
    expect(href('<a href="keeper://d/tgdrive/node/n&#x200F;1&#x07;x">x</a>')).toBe(
      "keeper://d/tgdrive/node/n1x",
    );
  });

  it("drops an SVG value that an escape or a comment would change", () => {
    const svg = (attr: string) =>
      built(`<svg><rect ${attr}/></svg>`).querySelector("rect")?.getAttribute("fill") ?? null;
    expect(svg('fill="re\\64"')).toBeNull();
    expect(svg('fill="red/**/"')).toBeNull();
    expect(svg('fill="url(#a)/**/"')).toBeNull();
    expect(svg('fill="red"')).toBe("red");
  });
});

describe("markup a browser repairs (C1-REQ-01)", () => {
  const editable = (source: string) => buildHtmlView(source).runs.length > 0;

  it.each([
    ["a stray end tag", "<body><p>one</foo>two</p><p>three</p></body>"],
    ["text loose in a table", "<body><table>oops<tr><td>cell</td></tr></table><p>after</p></body>"],
    [
      "equal texts that change places",
      "<body><table>same<tr><td>same</td></tr></table><p>after</p></body>",
    ],
    ["markup in a textarea", "<body><textarea><b>x</b></textarea><p>after</p></body>"],
    ["a form in a form", "<body><form>f<form>g</form>h</form><p>after</p></body>"],
    ["a tag dropped in a select", "<body><select><option>a<p>b</option></select><p>c</p></body>"],
    ["a NUL", "<body><p>a\u0000b</p><p>after</p></body>"],
  ])("offers no edit for %s", (_name, source) => {
    const view = buildHtmlView(source);
    expect(view.aligned).toBe(false);
    expect(view.runs).toEqual([]);
  });

  it.each([
    [
      "a full document",
      "<!doctype html>\n<html>\n<head>\n<title>t</title>\n</head>\n<body>\n<p>x</p>\n</body>\n</html>\n",
    ],
    ["a fragment", "\n<h1>T</h1>\n<p>x</p>\n"],
    ["a table laid out over lines", "<table>\n<tr>\n<td>cell</td>\n</tr>\n</table>\n<p>x</p>"],
    ["references", "<p>a &amp; b &copy; &nbsp; &lt;b&gt;</p><p>x</p>"],
    ["a lone less-than sign", "<p>1 < 2</p><p>x</p>"],
    ["CRLF line ends", "<body>\r\n<p>a\r\nb</p>\r\n<p>x</p></body>"],
    ["preformatted text after a newline", "<pre>\nfirst</pre><p>x</p>"],
  ])("still edits %s", (_name, source) => {
    expect(buildHtmlView(source).aligned).toBe(true);
    expect(editable(source)).toBe(true);
  });
});
