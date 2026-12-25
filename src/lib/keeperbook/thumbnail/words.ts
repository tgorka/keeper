/** The words of a text box set in lines, near enough to the page's own for a small picture. */

export interface Run {
  readonly text: string;
  readonly bold: boolean;
  readonly italic: boolean;
  readonly code: boolean;
  readonly marked: boolean;
  readonly struck: boolean;
}

/** One line of a box before it is wrapped: its runs, and how far a list pushes it in. */
interface Paragraph {
  readonly runs: Run[];
  readonly indent: number;
  readonly bullet: "dot" | "todo" | "done" | null;
}

export interface PlacedRun extends Run {
  readonly x: number;
  readonly width: number;
}

export interface WordLine {
  readonly runs: readonly PlacedRun[];
  readonly indent: number;
  readonly bullet: Paragraph["bullet"];
}

const PLAIN: Omit<Run, "text"> = {
  bold: false,
  italic: false,
  code: false,
  marked: false,
  struck: false,
};

const STYLE_OF: Readonly<Record<string, Partial<Run>>> = {
  B: { bold: true },
  I: { italic: true },
  CODE: { code: true },
  MARK: { marked: true },
  S: { struck: true },
};

/** Parsed in a document of its own: nothing in it runs and nothing is loaded. */
function paragraphs(html: string): Paragraph[] {
  const body = new DOMParser().parseFromString(html, "text/html").body;
  const out: Paragraph[] = [{ runs: [], indent: 0, bullet: null }];
  const start = (indent: number, bullet: Paragraph["bullet"]) => {
    const last = out[out.length - 1];
    if (last.runs.length === 0 && last.bullet === null) {
      out.pop();
    }
    out.push({ runs: [], indent, bullet });
  };
  const walk = (node: Node, style: Omit<Run, "text">, indent: number) => {
    for (const child of node.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        const text = child.nodeValue ?? "";
        if (text !== "") {
          out[out.length - 1].runs.push({ ...style, text });
        }
        continue;
      }
      const name = child.nodeName;
      if (name === "BR") {
        out.push({ runs: [], indent, bullet: null });
      } else if (name === "UL" || name === "OL") {
        walk(child, style, indent + 1);
        start(indent, null);
      } else if (name === "LI") {
        const done = (child as Element).classList.contains("done");
        const todo = child.parentElement?.classList.contains("todo") === true;
        start(indent, todo ? (done ? "done" : "todo") : "dot");
        walk(child, done ? { ...style, struck: true } : style, indent);
      } else {
        walk(child, { ...style, ...STYLE_OF[name] }, indent);
      }
    }
  };
  walk(body, PLAIN, 0);
  return out;
}

/**
 * Lines of at most `width`, no more than `most` of them. `measure` gives the width of a piece of text in its
 * style, `indentWidth` how far one level of a list goes in.
 */
export function wordLines(
  html: string,
  width: number,
  most: number,
  indentWidth: number,
  measure: (text: string, run: Run) => number,
): WordLine[] {
  const lines: WordLine[] = [];
  for (const { runs, indent, bullet } of paragraphs(html)) {
    const room = Math.max(1, width - indent * indentWidth);
    let line: PlacedRun[] = [];
    let x = 0;
    let first = true;
    const flush = () => {
      lines.push({ runs: line, indent, bullet: first ? bullet : null });
      line = [];
      x = 0;
      first = false;
    };
    const place = (text: string, run: Run, w: number) => {
      const last = line[line.length - 1];
      if (last !== undefined && last.x + last.width === x && sameStyle(last, run)) {
        line[line.length - 1] = { ...last, text: last.text + text, width: last.width + w };
      } else {
        line.push({ ...run, text, x, width: w });
      }
      x += w;
    };
    for (const run of runs) {
      for (const piece of run.text.match(/\s+|\S+/g) ?? []) {
        if (lines.length >= most) {
          return lines;
        }
        const w = measure(piece, run);
        if (x + w <= room) {
          place(piece, run, w);
          continue;
        }
        if (piece.trim() === "") {
          // A space at the end of a full line hangs over its edge.
          x += w;
          continue;
        }
        if (x > 0) {
          flush();
        }
        if (w <= room) {
          place(piece, run, w);
          continue;
        }
        // A word longer than the box is broken where the box ends.
        for (const letter of piece) {
          const one = measure(letter, run);
          if (x > 0 && x + one > room) {
            flush();
            if (lines.length >= most) {
              return lines;
            }
          }
          place(letter, run, one);
        }
      }
    }
    flush();
    if (lines.length >= most) {
      return lines.slice(0, most);
    }
  }
  return lines;
}

function sameStyle(a: Run, b: Run): boolean {
  return (
    a.bold === b.bold &&
    a.italic === b.italic &&
    a.code === b.code &&
    a.marked === b.marked &&
    a.struck === b.struck
  );
}
