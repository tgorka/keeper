/**
 * A file's leading `---` block, folded over its text: a page begins with its own words, and one quiet line
 * says that there are properties and shows them. For a file whose properties no form draws
 * (`RawRenderedView.frontmatterInForm`), so on the River's map, in an older version and in a file that
 * nobody may write here. Read by the notes' own reader (`readFrontmatter`) and drawn as text alone: no
 * value is Markdown, HTML or a link. The bytes of the file are not touched.
 */
import { ChevronRight } from "lucide-react";
import {
  nestedRows,
  type PropertyEntry,
  readFrontmatter,
} from "@/components/notes/properties-panel";

const MARK = "\u{feff}";
/** A key at the margin, in any script or in quotes. */
const KEY = /^(?:"[^"]*"|'[^']*'|[^\s:#[\]{}-][^:]*):(?:\s|$)/;
/** What may stand under a key, or between two: a comment, a list, a deeper line, a closing bracket. */
const UNDER = /^(?:\s|$|#|-(?:\s|$)|[\]}])/;

/** How many keys the lines have, or 0 when any of them is prose: a text may begin with a `---` rule. */
function keysOf(lines: readonly string[]): number {
  let keys = 0;
  for (const line of lines) {
    if (KEY.test(line)) keys += 1;
    else if (!UNDER.test(line)) return 0;
  }
  return keys;
}

const inside = (block: string): string[] => {
  const lines = block.replace(MARK, "").trimEnd().split(/\r?\n/);
  return lines.slice(1, -1);
};

/**
 * The bytes at the head of `content` that are its properties, with the line end after them and one empty
 * line: what is left begins with the page's own words. `null` when it has none.
 */
export function frontBlockOf(content: string): string | null {
  const from = content.startsWith(MARK) ? MARK.length : 0;
  const { block } = readFrontmatter(from === 0 ? content : content.slice(from));
  if (block === null) return null;
  const to = from + block.to;
  if (keysOf(inside(content.slice(0, to))) === 0) return null;
  const after = /^[ \t]*(?:\r?\n(?:[ \t]*\r?\n)?|$)/.exec(content.slice(to));
  return after === null ? null : content.slice(0, to + after[0].length);
}

function shownValue({ text, items, nested, nestedLines }: PropertyEntry): string {
  if (!nested) return items.length > 0 ? items.join(", ") : text;
  return nestedRows(nestedLines)
    .map(({ depth, key, text, item }) => {
      const said = key === "" ? text : `${key}: ${text}`;
      return `${"  ".repeat(depth)}${item ? "– " : ""}${said}`.trimEnd();
    })
    .filter((line) => line.trim() !== "–")
    .join("\n");
}

export function FoldedProperties({ block }: { block: string }) {
  const lines = inside(block);
  const { entries, unparsed } = readFrontmatter(block.replace(MARK, ""));
  const keys = keysOf(lines);
  const type = entries.find(({ key, text }) => key === "type" && text !== "")?.text;
  return (
    <details
      data-slot="front-matter"
      className="group max-h-1/2 shrink-0 overflow-auto border-b px-3 text-xs"
    >
      <summary className="flex cursor-pointer list-none items-center gap-1.5 py-1.5 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring [&::-webkit-details-marker]:hidden">
        <ChevronRight
          className="size-3.5 shrink-0 transition-transform group-open:rotate-90 motion-reduce:transition-none"
          aria-hidden
        />
        <span className="truncate">
          {type === undefined ? "" : `${type} · `}
          {keys === 1 ? "1 property" : `${keys} properties`}
        </span>
      </summary>
      {unparsed ? (
        // What the reader does not take apart is shown as it is written, whole.
        <pre className="whitespace-pre-wrap break-words pb-2 pl-5 font-mono">
          {lines.join("\n")}
        </pre>
      ) : (
        <dl className="grid grid-cols-[minmax(5rem,max-content)_minmax(0,1fr)] gap-x-3 gap-y-1 pb-2 pl-5">
          {entries.map((entry, at) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: a key may stand there twice; the order is the file's.
            <div key={at} className="contents">
              <dt className="max-w-40 truncate text-muted-foreground" title={entry.key}>
                {entry.key}
              </dt>
              <dd className="whitespace-pre-wrap break-words">{shownValue(entry) || "–"}</dd>
            </div>
          ))}
        </dl>
      )}
    </details>
  );
}
