/**
 * What the card draws (E04-REQ-03, 06, 07). Every fact becomes a text node or a plain-text attribute,
 * never HTML, an address or a style. Words and their order follow `keeper:graph/v1`'s references
 * (`src/components/a2ui/graph-catalog.tsx`): kind, title, then the path.
 */
import type { AtlasCard, CardMember, CardStone, ShownStone } from "./contract";

/** As a reference in keeper says it, with the same words for every cause (E04-REQ-09). */
export const NOT_AVAILABLE = "Not available";
/** In a title's place, where the answer's bytes left no room for one. */
export const NO_TITLE = "No title";
export const READING = "Reading keeper's map…";
export const NO_CARD = "keeper could not show these stones.";

/** The acts of the card, and what it keeps to change one stone's row later. */
export interface Row {
  link: string;
  /** What the card calls the stone: no other of the card has the same. */
  name: string;
  /** Where a sentence about the stone stands. */
  facts: HTMLElement;
  pick: HTMLButtonElement;
  open: HTMLButtonElement;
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

/** A fact: its text in its own direction, `whole` on hover where the row cuts or rewrites it. */
function fact(document: Document, className: string, text: string, whole = text): HTMLElement {
  const made = element(document, "span", className, [text]);
  made.dir = "auto";
  made.title = whole;
  return made;
}

/** A date as people write it: an ISO time to its minute, with its offset; any other as it is. */
export function dateText(date: string): string {
  const time = /^(\d{4}-\d\d-\d\d)[Tt ](\d\d:\d\d)(?::\d\d(?:[.,]\d+)?)?([Zz]|[+-]\d\d:\d\d)?$/;
  const [, day, minute, offset] = time.exec(date) ?? [];
  if (day === undefined) return date;
  const zone = offset?.toUpperCase() === "Z" ? "UTC" : offset;
  return [day, minute, zone].filter((part) => part !== undefined).join(" ");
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

/** When keeper read the facts; the contract holds no time a `Date` cannot show. */
function readAt(document: Document, ms: number): HTMLElement {
  const date = new Date(ms);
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

/**
 * What the card calls a stone or a member: its title, with its place where another has that title, or
 * the place alone where it has none. A path would not do: two of one title may share theirs.
 */
function nameOf(card: AtlasCard): (title: string, place: string) => string {
  const seen = new Map<string, number>();
  for (const stone of card.stones) {
    if (stone.state === "unavailable") continue;
    for (const { title } of [stone, ...(stone.members ?? [])]) {
      seen.set(title, (seen.get(title) ?? 0) + 1);
    }
  }
  return (title, place) => {
    if (title === "") return place;
    return seen.get(title) === 1 ? title : `${title}, ${place}`;
  };
}

/** The kind, title and two acts of a stone or a member, with `details` below the title. */
function drawRow(document: Document, named: Named, name: string, details: HTMLElement[]) {
  const { link, kind, title } = named;
  const heading = fact(document, "title", title === "" ? NO_TITLE : title);
  heading.classList.toggle("untitled", title === "");
  const pick = button(document, "act pick", "Pick", `Pick ${name} for the agent`);
  pick.prepend(element(document, "span", "box"));
  pick.setAttribute("aria-pressed", "false");
  const open = button(document, "act open", "Open", `Open ${name} in keeper`);
  const facts = element(document, "div", "facts", [heading, ...details]);
  const row: Row = { link, name, facts, pick, open };
  const drawn = element(document, "div", "row", [
    fact(document, "kind", kind),
    facts,
    element(document, "div", "acts", [pick, open]),
  ]);
  return { row, drawn };
}

function drawStone(
  document: Document,
  stone: CardStone,
  place: number,
  called: ReturnType<typeof nameOf>,
  rows: Row[],
): HTMLElement {
  if (stone.state === "unavailable") {
    return element(document, "li", "stone", [
      element(document, "p", "unavailable", [NOT_AVAILABLE]),
    ]);
  }
  const details: HTMLElement[] = [];
  if (stone.path.length > 0) details.push(fact(document, "path", stone.path.join(" › ")));
  const { date = "" } = stone;
  const line = (day: string) => [countsText(stone), day].filter((part) => part !== "").join(" · ");
  if (line(date) !== "") {
    details.push(fact(document, "counts", line(dateText(date)), line(date)));
  }
  const { row, drawn } = drawRow(document, stone, called(stone.title, `stone ${place}`), details);
  rows.push(row);
  const item = element(document, "li", "stone", [drawn]);
  if (stone.members !== undefined && stone.members.length > 0) {
    const members = element(document, "ul", "members");
    members.setAttribute("aria-label", `In ${row.name}`);
    for (const [index, member] of stone.members.entries()) {
      const one = drawRow(document, member, called(member.title, `member ${index + 1}`), []);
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
  const called = nameOf(card);
  const stones = element(
    document,
    "ul",
    card.stones.length > 1 ? "stones many" : "stones",
    card.stones.map((stone, index) => drawStone(document, stone, index + 1, called, rows)),
  );
  const picked = element(document, "span", "picked", [pickedText(0)]);
  const foot = [...(rows.length > 0 ? [picked] : []), readAt(document, card.as_of_ms)];
  main.replaceChildren(stones, element(document, "footer", "", foot));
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
