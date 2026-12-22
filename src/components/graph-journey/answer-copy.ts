/**
 * A query's answer to paste somewhere else (EXPERIENCE.md › The search stone): a Markdown table with
 * keeper's links, CSV for a spreadsheet, JSON for a program. What the stone cuts short of a text or
 * a number is copied as the drive gave it. A drive's text is only text there too: no mark of
 * Markdown, no formula of a spreadsheet.
 */
import { columnsOf, relationWords, shownOf, type Thing } from "./answer-cells";
import type { AnswerCell, AnswerPart } from "./use-search";

export type CopyAs = "markdown" | "csv" | "json";

/** What a column that says the drive is called, when a query has none of that name. */
const DRIVE = "drive";

const escaped = (text: string): string =>
  text.replace(/[\\|`*_<>~[\]]/g, "\\$&").replace(/\s*[\r\n]+\s*/g, " ");

/** `[Harbor walk](keeper://…)`. */
const linked = ({ title, node, hit }: Thing): string =>
  hit === null ? `#${escaped(title)}` : `[${escaped(title)}](${node.link})`;

function markdownCell(cell: AnswerCell): string {
  const shown = shownOf(cell);
  switch (shown.is) {
    case "thing":
      return linked(shown.thing);
    case "things":
      return [
        ...shown.things.map(linked),
        ...(shown.more > 0 ? [`and ${shown.more} more`] : []),
      ].join(", ");
    case "path":
      return (
        shown.steps
          .map(({ thing, way }) =>
            way === null ? linked(thing) : `${way.forward ? "→" : "←"} ${linked(thing)}`,
          )
          .join(" ") + (shown.more > 0 ? ` … ${shown.more} more` : "")
      );
    default:
      return escaped(cell.text);
  }
}

/** What a spreadsheet would run instead of show; a number below nothing, or a phone's, is no such. */
const FORMULA = /^[=+\-@\t\r](?![\d\s().,/-]*$)/;
const csvCell = (raw: string): string => {
  const text = FORMULA.test(raw) && Number.isNaN(Number(raw)) ? `'${raw}` : raw;
  return /[",\r\n]|^\s|\s$/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
};

/** A node as a program reads it. */
const jsonNode = ({ title, node }: Thing) => ({
  id: node.id,
  kind: node.kind,
  title,
  link: node.link,
});

function jsonCell(cell: AnswerCell): unknown {
  const shown = shownOf(cell);
  const ids = Array.isArray(cell.value) ? (cell.value as unknown[]) : [];
  switch (shown.is) {
    case "thing":
      return jsonNode(shown.thing);
    case "things":
      return [
        ...shown.things.map(jsonNode),
        ...ids.slice(shown.things.length).map((id) => ({ id })),
      ];
    case "path": {
      const nodes = ids.filter((_, at) => at % 2 === 0);
      return {
        nodes: [
          ...shown.steps.map(({ thing }) => jsonNode(thing)),
          ...nodes.slice(shown.steps.length).map((id) => ({ id })),
        ],
        relations: cell.relations.map((one) => ({ ...one, words: relationWords(one) })),
      };
    }
    default:
      return cell.value;
  }
}

export function copied(parts: readonly AnswerPart[], as: CopyAs): string {
  if (as === "json") {
    const drives = parts.map(({ drive, columns, rows }) => ({
      drive: drive.domain,
      rows: rows.map((row) =>
        Object.fromEntries(row.map((cell, at) => [columns[at] ?? `${at}`, jsonCell(cell)])),
      ),
    }));
    return `${JSON.stringify(drives, null, 2)}\n`;
  }
  const columns = parts[0]?.columns ?? [];
  // Several drives' rows are told apart by a column of their own.
  const several = parts.length > 1;
  const name = columns.includes(DRIVE) ? `${DRIVE} (keeper)` : DRIVE;
  const table = (text: (cell: AnswerCell) => string, word: (text: string) => string) => [
    [...(several ? [word(name)] : []), ...columns.map(word)],
    ...parts.flatMap(({ drive, rows }) =>
      rows.map((row) => [...(several ? [word(drive.domain)] : []), ...row.map(text)]),
    ),
  ];
  if (as === "csv") {
    return `${table((cell) => csvCell(cell.text), csvCell)
      .map((row) => row.join(","))
      .join("\n")}\n`;
  }
  const [head, ...rows] = table(markdownCell, escaped);
  const rule = [
    ...(several ? ["---"] : []),
    ...columnsOf(parts).map(({ numbers }) => (numbers ? "---:" : "---")),
  ];
  return `${[head, rule, ...rows].map((row) => `| ${row.join(" | ")} |`).join("\n")}\n`;
}
