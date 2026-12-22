/**
 * What the card draws (E04-REQ-03, 06, 07). Every fact becomes a text node or a plain-text attribute,
 * never HTML, an address or a style. Words and their order follow `keeper:graph/v1`'s references
 * (`src/components/a2ui/graph-catalog.tsx`): kind, title, then the path.
 */
import type { AtlasCard, CardMember, CardStone, ShownStone } from "./contract";

/** As a reference in keeper says it, with the same words for every cause (E04-REQ-09). */
export const NOT_AVAILABLE = "Not available";
export const READING = "Reading keeper's map…";
export const NO_CARD = "keeper could not show these stones.";

/** The acts of the card, and what it keeps to change one stone's row later. */
export interface Row {
  link: string;
  title: string;
  pick: HTMLButtonElement;
  open: HTMLButtonElement;
  note: HTMLElement;
}

export interface Drawn {
  rows: Row[];
  /** The line that says what the agent gets. */
  picked: HTMLElement;
}

type Named = Pick<CardMember, "link" | "kind" | "title">;

function element<K extends keyof HTMLElementTagNameMap>(
  document: Document,
  tag: K,
  className: string,
  children: readonly (Node | string)[] = [],
): HTMLElementTagNameMap[K] {
  const made = document.createElement(tag);
  made.className = className;
  made.append(...children);
  return made;
}

/** A fact: its text in its own direction, whole on hover where the row cuts it. */
function fact(document: Document, className: string, text: string): HTMLElement {
  const made = element(document, "span", className, [text]);
  made.dir = "auto";
  made.title = text;
  return made;
}

const number = new Intl.NumberFormat("en");
const counted = (count: number, one: string, many: string) =>
  `${number.format(count)} ${count === 1 ? one : many}`;

/** What a collection holds; nothing for a stone that is none. */
export function countsText({ entries, collections }: ShownStone): string {
  if (entries === undefined && collections === undefined) return "";
  const parts = [
    entries ? counted(entries, "entry", "entries") : "",
    collections ? counted(collections, "collection", "collections") : "",
  ].filter((part) => part !== "");
  return parts.length === 0 ? "Empty" : parts.join(", ");
}

/** The line about the picks (E04-REQ-04, "Said"). */
export function pickedText(count: number): string {
  return count === 0
    ? "Pick a stone, and the agent gets its link with your next message."
    : `The agent gets ${counted(count, "pick", "picks")} with your next message.`;
}

const moment = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "short" });

/** When keeper read the facts, or `null` for a time beyond a calendar's. */
function readAt(document: Document, ms: number): HTMLElement | null {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return null;
  const time = element(document, "time", "", [moment.format(date)]);
  time.dateTime = date.toISOString();
  return element(document, "span", "read", ["Read ", time]);
}

function button(document: Document, className: string, text: string, label: string) {
  const made = element(document, "button", className, [text]);
  made.type = "button";
  made.setAttribute("aria-label", label);
  return made;
}

/** The kind, title and two acts of a stone or a member, with `details` below the title. */
function drawRow(document: Document, named: Named, details: HTMLElement[]) {
  const { link, kind, title } = named;
  const name = title === "" ? kind : title;
  const pick = button(document, "act pick", "Pick", `Pick ${name} for the agent`);
  pick.prepend(element(document, "span", "box"));
  pick.setAttribute("aria-pressed", "false");
  const open = button(document, "act open", "Open", `Open ${name} in keeper`);
  const note = element(document, "p", "note");
  note.hidden = true;
  const row: Row = { link, title: name, pick, open, note };
  const drawn = element(document, "div", "row", [
    fact(document, "kind", kind),
    element(document, "div", "facts", [fact(document, "title", title), ...details, note]),
    element(document, "div", "acts", [pick, open]),
  ]);
  return { row, drawn };
}

function drawStone(document: Document, stone: CardStone, rows: Row[]): HTMLElement {
  if (stone.state === "unavailable") {
    return element(document, "li", "stone", [
      element(document, "p", "unavailable", [NOT_AVAILABLE]),
    ]);
  }
  const details: HTMLElement[] = [];
  if (stone.path.length > 0) details.push(fact(document, "path", stone.path.join(" › ")));
  const counts = [countsText(stone), stone.date ?? ""].filter((part) => part !== "").join(" · ");
  if (counts !== "") details.push(fact(document, "counts", counts));
  const { row, drawn } = drawRow(document, stone, details);
  rows.push(row);
  const item = element(document, "li", "stone", [drawn]);
  if (stone.members !== undefined && stone.members.length > 0) {
    const members = element(document, "ul", "members");
    members.setAttribute("aria-label", `In ${row.title}`);
    for (const member of stone.members) {
      const one = drawRow(document, member, []);
      rows.push(one.row);
      members.append(element(document, "li", "member", [one.drawn]));
    }
    item.append(members);
  }
  if (stone.more)
    item.append(element(document, "p", "more", [`and ${number.format(stone.more)} more`]));
  return item;
}

/** Draws `card` in `main`, in the order given. */
export function drawCard(main: HTMLElement, card: AtlasCard): Drawn {
  const document = main.ownerDocument;
  const rows: Row[] = [];
  const stones = element(
    document,
    "ul",
    card.stones.length > 1 ? "stones many" : "stones",
    card.stones.map((stone) => drawStone(document, stone, rows)),
  );
  const picked = element(document, "span", "picked", [pickedText(0)]);
  const read = readAt(document, card.as_of_ms);
  const foot = [...(rows.length > 0 ? [picked] : []), ...(read === null ? [] : [read])];
  main.replaceChildren(stones, ...(foot.length > 0 ? [element(document, "footer", "", foot)] : []));
  main.removeAttribute("aria-busy");
  return { rows, picked };
}

/** Places for `count` stones while keeper reads them. */
export function drawPlaces(main: HTMLElement, count: number): void {
  const document = main.ownerDocument;
  const stones = element(document, "div", "stones many");
  stones.setAttribute("aria-hidden", "true");
  for (let place = 0; place < count; place += 1) {
    stones.append(
      element(document, "div", "stone place", [
        element(document, "span", "bar"),
        element(document, "span", "bar long"),
      ]),
    );
  }
  main.replaceChildren(stones, element(document, "footer", "", [READING]));
  main.setAttribute("aria-busy", "true");
}

/** One sentence in the card's place. */
export function drawSentence(main: HTMLElement, sentence: string): void {
  main.replaceChildren(element(main.ownerDocument, "p", "sentence", [sentence]));
  main.removeAttribute("aria-busy");
}
