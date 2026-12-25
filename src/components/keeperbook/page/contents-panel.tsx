import { type KeyboardEvent, useState } from "react";
import { Input } from "@/components/ui/input";
import { plainWords } from "@/lib/keeperbook/sanitize";
import type { ImageElement, PageDoc, PageElement } from "@/lib/keeperbook/types";
import { ChromeButton } from "./chrome-button";
import { PanelLabel } from "./chrome-popover";
import { bandTops } from "./page-geometry";

export interface ContentsItem {
  readonly key: string;
  readonly row: number;
  readonly x: number;
  readonly kind: "text" | "picture" | "strokes";
  readonly words: string;
  readonly ids: readonly string[];
}

/** What stands on the page, row by row and from left to right. The strokes of a row are one item. */
export function contentsOf(doc: PageDoc): readonly ContentsItem[] {
  const tops = bandTops(doc.bands);
  const items: ContentsItem[] = [];
  const strokes = new Map<string, { x: number; ids: string[] }>();
  const rowOf = (element: PageElement) => (tops.get(element.band) ?? 0) / 40 + 1;
  for (const element of doc.elements.values()) {
    if (element.type === "stroke") {
      const group = strokes.get(element.band);
      if (group === undefined) strokes.set(element.band, { x: element.x, ids: [element.id] });
      else {
        group.x = Math.min(group.x, element.x);
        group.ids.push(element.id);
      }
      continue;
    }
    const words = element.type === "text" ? plainWords(element.html) : element.alt;
    items.push({
      key: element.id,
      row: rowOf(element),
      x: element.x,
      kind: element.type === "text" ? "text" : "picture",
      words: words === "" ? (element.type === "text" ? "Text box" : "Picture") : words,
      ids: [element.id],
    });
  }
  for (const [band, { x, ids }] of strokes) {
    items.push({
      key: `strokes ${band}`,
      row: (tops.get(band) ?? 0) / 40 + 1,
      x,
      kind: "strokes",
      words: ids.length === 1 ? "1 stroke" : `${ids.length} strokes`,
      ids,
    });
  }
  return items.sort((a, b) => a.row - b.row || a.x - b.x);
}

export interface ContentsPanelProps {
  readonly doc: PageDoc;
  readonly writable: boolean;
  onSelect(item: ContentsItem): void;
  onMove(ids: readonly string[], dx: number, dy: number): void;
  onResize(ids: readonly string[], larger: boolean): void;
  onDuplicate(ids: readonly string[]): void;
  onDelete(ids: readonly string[]): void;
  onDescribe(picture: ImageElement, alt: string): void;
  onEdit(id: string): void;
  onRows(rows: number): void;
}

const ARROWS: Readonly<Record<string, readonly [number, number]>> = {
  ArrowLeft: [-1, 0],
  ArrowRight: [1, 0],
  ArrowUp: [0, -1],
  ArrowDown: [0, 1],
};

/** The page as a list: the way to everything on it without a pen and without seeing it. */
export function ContentsPanel(props: ContentsPanelProps) {
  const { doc, writable } = props;
  const [chosen, setChosen] = useState<readonly string[]>([]);
  const items = contentsOf(doc);
  // A group is found again by any of its strokes when it has moved to another row.
  const current = items.find((item) => item.ids.some((id) => chosen.includes(id)));
  const onKeyDown = (event: KeyboardEvent, item: ContentsItem) => {
    const step = ARROWS[event.key];
    if (step === undefined || !writable || item !== current) return;
    event.preventDefault();
    const by = event.shiftKey ? 40 : 1;
    props.onMove(chosen, step[0] * by, step[1] * by);
  };
  let row = 0;
  return (
    <>
      {items.length === 0 && <p className="p-2 text-sm">Nothing on this page yet.</p>}
      <ul>
        {items.map((item) => {
          const heading = item.row !== row;
          row = item.row;
          const on = item === current;
          const first = doc.elements.get(item.ids[0]);
          return (
            // Kept while it moves from row to row, or the keyboard would lose it.
            <li key={item.kind === "strokes" ? `strokes ${item.ids[0]}` : item.key}>
              {heading && <PanelLabel>Row {item.row}</PanelLabel>}
              <ChromeButton
                label={item.words}
                pressed={on}
                aria-description={
                  on && writable
                    ? "Arrow keys move it. With Shift they move it by a row."
                    : undefined
                }
                className="w-full justify-start"
                onClick={() => {
                  setChosen(item.ids);
                  props.onSelect(item);
                }}
                onKeyDown={(event) => onKeyDown(event, item)}
              >
                <span className="truncate">{item.words}</span>
              </ChromeButton>
              {on && writable && (
                <div className="flex flex-wrap gap-x-1 pb-1 pl-2">
                  {item.kind === "text" && (
                    <ChromeButton label="Edit text" onClick={() => props.onEdit(item.ids[0])}>
                      Edit text
                    </ChromeButton>
                  )}
                  <ChromeButton label="Smaller" onClick={() => props.onResize(item.ids, false)}>
                    Smaller
                  </ChromeButton>
                  <ChromeButton label="Larger" onClick={() => props.onResize(item.ids, true)}>
                    Larger
                  </ChromeButton>
                  <ChromeButton label="Duplicate" onClick={() => props.onDuplicate(item.ids)}>
                    Duplicate
                  </ChromeButton>
                  <ChromeButton label="Delete" onClick={() => props.onDelete(item.ids)}>
                    Delete
                  </ChromeButton>
                  {first?.type === "image" && (
                    <Description key={first.id} picture={first} onDescribe={props.onDescribe} />
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ul>
      {writable && (
        <div className="mt-2 flex flex-wrap border-border border-t pt-2">
          <ChromeButton label="Add row" onClick={() => props.onRows(1)}>
            Add row
          </ChromeButton>
          <ChromeButton label="Remove empty row" onClick={() => props.onRows(-1)}>
            Remove empty row
          </ChromeButton>
        </div>
      )}
    </>
  );
}

function Description({
  picture,
  onDescribe,
}: {
  readonly picture: ImageElement;
  onDescribe(picture: ImageElement, alt: string): void;
}) {
  const [alt, setAlt] = useState(picture.alt);
  const save = () => {
    if (alt.trim() !== picture.alt) onDescribe(picture, alt.trim());
  };
  return (
    <Input
      aria-label="Picture description"
      placeholder="Picture description"
      className="h-11 w-full"
      value={alt}
      onChange={(event) => setAlt(event.target.value)}
      onBlur={save}
      onKeyDown={(event) => {
        if (event.key === "Enter") save();
      }}
    />
  );
}
