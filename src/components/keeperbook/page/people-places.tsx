import type { PageView } from "@/lib/keeperbook/tools";
import type { PageDoc } from "@/lib/keeperbook/types";
import { pageColor } from "./look";
import { topOf } from "./page-geometry";
import type { Person } from "./people";
import { PersonSign } from "./person-mark";

const NAME_HEIGHT = 28;

/** Where the surface puts a person's sign too: the end of a stroke, the upper right corner of anything else. */
function lastPlace(doc: PageDoc, id: string | null) {
  const element = id === null ? undefined : doc.elements.get(id);
  if (element === undefined) return null;
  const top = topOf(doc, element);
  if (element.type !== "stroke") return { x: element.x + element.w, y: top };
  const { points } = element;
  return {
    x: element.x + (points[points.length - 2] ?? 0) / 10,
    y: top + (points[points.length - 1] ?? 0) / 10,
  };
}

/**
 * Everybody's last place for as long as People is open (design §5). The surface shows a place only for a moment
 * after somebody touched it.
 */
export function PeoplePlaces({
  people,
  doc,
  view,
  width,
}: {
  readonly people: readonly Person[];
  readonly doc: PageDoc;
  readonly view: PageView | null;
  /** Of the page's window, in pixels. */
  readonly width: number;
}) {
  const { scale, x, y } = view ?? { scale: 1, x: 0, y: 0 };
  const taken: { readonly from: number; readonly to: number; readonly top: number }[] = [];
  return people.map((person) => {
    const place = lastPlace(doc, person.elementId);
    if (place === null) return null;
    const at = { x: (place.x - x) * scale, y: (place.y - y) * scale };
    // Near enough for turning a name to the inside; it is drawn by the browser and never measured.
    const wide = person.name.length * 8 + 16;
    const left = at.x + 12 + wide > width;
    const from = left ? at.x - 12 - wide : at.x + 12;
    let top = at.y - 12 - NAME_HEIGHT < 0 ? at.y + 12 : at.y - 12 - NAME_HEIGHT;
    for (const other of taken) {
      const beside = from >= other.to || from + wide <= other.from;
      if (!beside && Math.abs(top - other.top) < NAME_HEIGHT + 4) top = other.top + NAME_HEIGHT + 4;
    }
    taken.push({ from, to: from + wide, top });
    return (
      <div
        key={person.actorId}
        className="pointer-events-none absolute size-0"
        style={{ left: place.x, top: place.y, transform: `scale(${1 / scale})` }}
      >
        <span className="absolute -top-1.5 -left-1.5 rounded-full bg-(--kb-paper) p-0.5">
          <PersonSign sign={person.sign} />
        </span>
        <span
          className="absolute whitespace-nowrap rounded-sm bg-(--kb-paper) px-2 py-1 text-title"
          style={{
            top: top - at.y,
            ...(left ? { right: 12 } : { left: 12 }),
            color: pageColor(person.sign.ink),
          }}
        >
          {person.name}
        </span>
      </div>
    );
  });
}
