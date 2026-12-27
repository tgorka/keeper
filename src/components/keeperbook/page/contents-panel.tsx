import { type KeyboardEvent, useEffect, useId, useRef, useState } from "react";
import { Input } from "@/components/ui/input";
import { plainWords } from "@/lib/keeperbook/sanitize";
import type { ImageElement, PageDoc, PageElement, PageModel } from "@/lib/keeperbook/types";
import { savedWhen } from "@/lib/typed-fields";
import { ChromeButton } from "./chrome-button";
import { PanelLabel } from "./chrome-popover";
import { bandTops } from "./page-geometry";
import { linksIn } from "./words";

export interface ContentsItem {
  readonly key: string;
  readonly row: number;
  readonly x: number;
  readonly kind: "text" | "picture" | "strokes";
  readonly words: string;
  readonly ids: readonly string[];
}

/**
 * What stands on the page, row by row and from left to right. The strokes of a row are one item; those of them that are
 * `chosen` stay one of their own, so that what is written beside them meanwhile is never taken for chosen too.
 */
export function contentsOf(doc: PageDoc, chosen: readonly string[] = []): readonly ContentsItem[] {
  const tops = bandTops(doc.bands);
  const items: ContentsItem[] = [];
  const strokes = new Map<string, { band: string; x: number; ids: string[] }>();
  const own = new Set(chosen);
  const rowOf = (element: PageElement) => (tops.get(element.band) ?? 0) / 40 + 1;
  for (const element of doc.elements.values()) {
    if (element.type === "stroke") {
      const key = own.has(element.id) ? `chosen ${element.band}` : element.band;
      const group = strokes.get(key);
      if (group === undefined) {
        strokes.set(key, { band: element.band, x: element.x, ids: [element.id] });
      } else {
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
  for (const [key, { band, x, ids }] of strokes) {
    items.push({
      key: `strokes ${key}`,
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
  readonly model: PageModel;
  readonly writable: boolean;
  /** Somebody else changed what was chosen here, so it is not chosen any more. */
  onLost(): void;
  onLinks(id: string): void;
  onSelect(item: ContentsItem): void;
  onMove(ids: readonly string[], dx: number, dy: number): void;
  onResize(ids: readonly string[], larger: boolean): void;
  onDuplicate(ids: readonly string[]): void;
  onDelete(ids: readonly string[]): void;
  /** Describes the picture if its words are still `over`; else answers what they are now and changes nothing. */
  onDescribe(id: string, words: string, over: string): string | null;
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
  const { doc, model, writable } = props;
  const [chosen, setChosen] = useState<readonly string[]>([]);
  /** Somebody changed the chosen picture while its description is being written: nothing else is done to it. */
  const stale = useRef(false);
  const describing = useRef(false);
  const items = contentsOf(doc, chosen);
  const current = items.find((item) => item.ids.some((id) => chosen.includes(id)));

  const lose = useRef<() => void>(() => {});
  lose.current = () => {
    stale.current = false;
    setChosen([]);
    props.onLost();
  };
  useEffect(
    () =>
      model.subscribe(({ origin, touched }) => {
        if (origin !== "remote") return;
        if (!chosen.some((id) => touched?.has(id) ?? true)) return;
        // Words that are being typed are not thrown away; they are asked about when they are sent.
        if (describing.current) stale.current = true;
        else lose.current();
      }),
    [model, chosen],
  );
  /** Everything done here is done to what was chosen, and to nothing that joined it since. */
  const withChosen = (act: (ids: readonly string[]) => void) => {
    if (stale.current) lose.current();
    else act(chosen.filter((id) => model.doc.elements.has(id)));
  };

  const onKeyDown = (event: KeyboardEvent, item: ContentsItem) => {
    const step = ARROWS[event.key];
    if (step === undefined || !writable || item !== current) return;
    event.preventDefault();
    const by = event.shiftKey ? 40 : 1;
    withChosen((ids) => props.onMove(ids, step[0] * by, step[1] * by));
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
          const linked = on && first?.type === "text" && linksIn(first.html).length > 0;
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
                  stale.current = false;
                  setChosen(item.ids);
                  props.onSelect(item);
                }}
                onKeyDown={(event) => onKeyDown(event, item)}
              >
                <span className="truncate">{item.words}</span>
              </ChromeButton>
              {on && (writable || linked) && (
                <div className="flex flex-wrap gap-x-1 pb-1 pl-2">
                  {linked && (
                    <ChromeButton label="Links" onClick={() => props.onLinks(item.ids[0])}>
                      Links
                    </ChromeButton>
                  )}
                  {writable && item.kind === "text" && (
                    <ChromeButton label="Edit text" onClick={() => props.onEdit(item.ids[0])}>
                      Edit text
                    </ChromeButton>
                  )}
                  {writable && (
                    <>
                      <ChromeButton
                        label="Smaller"
                        onClick={() => withChosen((ids) => props.onResize(ids, false))}
                      >
                        Smaller
                      </ChromeButton>
                      <ChromeButton
                        label="Larger"
                        onClick={() => withChosen((ids) => props.onResize(ids, true))}
                      >
                        Larger
                      </ChromeButton>
                      <ChromeButton label="Duplicate" onClick={() => withChosen(props.onDuplicate)}>
                        Duplicate
                      </ChromeButton>
                      <ChromeButton label="Delete" onClick={() => withChosen(props.onDelete)}>
                        Delete
                      </ChromeButton>
                    </>
                  )}
                  {writable && first?.type === "image" && (
                    <Description
                      key={first.id}
                      picture={first}
                      writing={describing}
                      onDescribe={props.onDescribe}
                    />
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

/**
 * The words for a picture. Until something is typed the field shows what the page says. Words typed over a description
 * that somebody else changed meanwhile are a conflict, and while it stands nothing writes them but Enter or its button: no way
 * of leaving the field or the menu does.
 */
function Description({
  picture,
  writing,
  onDescribe,
}: {
  readonly picture: ImageElement;
  /** Told while there are words here that are not sent. */
  readonly writing: { current: boolean };
  onDescribe: ContentsPanelProps["onDescribe"];
}) {
  const id = useId();
  const [draft, setDraft] = useState<{ readonly words: string; readonly over: string } | null>(
    null,
  );
  const [theirs, setTheirs] = useState<string | null>(null);
  writing.current = draft !== null;
  const live = useRef({ draft, theirs, id: picture.id, onDescribe });
  live.current = { draft, theirs, id: picture.id, onDescribe };

  const give = () => {
    setTheirs(null);
    setDraft(null);
  };
  const send = (meant: boolean) => {
    if (draft === null || (theirs !== null && !meant)) return;
    const refused = onDescribe(picture.id, draft.words.trim(), theirs ?? draft.over);
    if (refused === null) give();
    else setTheirs(refused);
  };
  useEffect(
    () => () => {
      // Closed over words that were not sent. They are, unless somebody else has written there too.
      const last = live.current;
      writing.current = false;
      if (last.draft === null || last.theirs !== null) return;
      last.onDescribe(last.id, last.draft.words.trim(), last.draft.over);
    },
    [writing],
  );
  return (
    <div className="w-full">
      <Input
        {...savedWhen(draft === null)}
        aria-label="Picture description"
        aria-describedby={theirs === null ? undefined : id}
        placeholder="Picture description"
        className="h-11 w-full"
        value={draft?.words ?? picture.alt}
        onChange={(event) =>
          setDraft({ words: event.target.value, over: draft?.over ?? picture.alt })
        }
        onBlur={() => send(false)}
        onKeyDown={(event) => {
          if (event.key === "Enter") send(true);
        }}
      />
      {theirs !== null && (
        <>
          <p id={id} role="alert" className="px-1 py-1 text-sm">
            {theirs === ""
              ? "Somebody else took the description away."
              : `Somebody else described it as: ${theirs}`}
          </p>
          <div className="flex flex-wrap gap-x-1">
            <ChromeButton label="Replace it" onClick={() => send(true)}>
              Replace it
            </ChromeButton>
            <ChromeButton label="Keep theirs" onClick={give}>
              Keep theirs
            </ChromeButton>
          </div>
        </>
      )}
    </div>
  );
}
