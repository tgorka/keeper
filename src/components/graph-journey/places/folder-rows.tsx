/** What the stone of a feature's own folder shows where that folder holds nothing (all-in-river, Story 4.5). */
import { type FocusEvent, useCallback, useEffect, useRef, useState } from "react";
import type { PlaceTarget, PlaceVm } from "./contract";
import { PlaceGlyph } from "./icons";
import { PlaceRows, type PlaceRowsProps, useActs } from "./place-row";

/** The stone of a folder that holds nothing, as `river-stone-face.tsx` has it. */
export interface BareAt {
  of: string;
  width: number;
  touch: boolean;
  /** The row the person came back to, and the one to focus as they come. */
  returnedTo: string | null;
  reveal: string | null;
  onRevealed(): void;
  /** Whether somebody's pointer or focus is on the rows: then nothing takes their place. */
  onThem(on: boolean): void;
  /** Whether the folder spans more than one drive on the map. */
  several?: boolean;
}

/** The rows that are no lines of the strip above already. */
const own = (place: PlaceVm | undefined) =>
  place?.face.rows.filter(({ part }) => part === undefined) ?? [];

/**
 * The feature's rows, in the place of the folder's. Whichever way a person came, by its flag, by a line of Activity or on foot, what it
 * counts is there, and never "Nothing here yet." beside a number. They speak of this folder's drives alone, as the count does; what is
 * about no drive, or another, is on the feature's own stone, and a line says so.
 */
export function FolderRows({
  place,
  whole,
  driveOf,
  onTarget,
  of,
  width,
  touch,
  returnedTo,
  reveal,
  onRevealed,
  onThem,
  several = false,
}: BareAt &
  Pick<PlaceRowsProps, "driveOf"> & {
    /** What it says of the drives of this folder, and what it says of all. */
    place: PlaceVm;
    whole: PlaceVm | undefined;
    /** `through`: the row it was pressed on, to come back to. */
    onTarget(target: PlaceTarget, through: string | null): void;
  }) {
  const acts = useActs();
  const [picked, setPicked] = useState<string | null>(null);
  /** The same at once: a row is chosen and left through by one press. */
  const through = useRef<string | null>(null);
  const rows = own(place);
  const here = new Set(rows.map(({ id }) => id));
  const shown = new Set(place.face.rows.map(({ id }) => id));
  const more = place.more ?? whole?.face.rows.some(({ id }) => !shown.has(id)) ?? false;

  const sought = reveal !== null && here.has(reveal) ? reveal : null;

  const on = useRef({ pointer: false, focus: false });
  // On words alone nobody is about to press anything.
  const some = rows.length > 0;
  const say = useCallback(
    (what: Partial<typeof on.current>) => {
      Object.assign(on.current, what);
      onThem(some && (on.current.pointer || on.current.focus));
    },
    [some, onThem],
  );
  useEffect(() => {
    say({});
    return () => onThem(false);
  }, [say, onThem]);
  const onBlur = ({ currentTarget, relatedTarget }: FocusEvent<HTMLElement>) =>
    say({ focus: currentTarget.contains(relatedTarget) });

  // Its lines above are what there is; an empty string means inline controls stand in the strip.
  const empty = place.face.rows.length > 0 ? "" : place.face.empty;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: it only hears whether somebody is on the rows, which are controls.
    <div
      className="place-bare"
      onPointerEnter={() => say({ pointer: true })}
      onPointerLeave={() => say({ pointer: false })}
      onFocus={() => say({ focus: true })}
      onBlur={onBlur}
    >
      {acts.refusal !== null && (
        <p key={acts.refusal.at} className="place-stone-refusal" role="alert">
          <PlaceGlyph icon="warning" className="place-stone-state-icon" />
          <span>{acts.refusal.text}</span>
        </p>
      )}
      {place.face.refused != null && (
        <p key={place.face.refused.at} className="place-stone-refusal" role="alert">
          <PlaceGlyph icon="warning" className="place-stone-state-icon" />
          <span>{place.face.refused.text}</span>
        </p>
      )}
      {some ? (
        <PlaceRows
          label={`${place.title} entries`}
          of={of}
          rows={rows}
          width={width}
          touch={touch}
          returnedTo={picked === null ? returnedTo : null}
          selected={picked}
          reveal={sought}
          onRevealed={onRevealed}
          openAt={0}
          onTop={() => {}}
          acts={acts}
          driveOf={driveOf}
          onTarget={(target) => onTarget(target, through.current)}
          onSelect={(id) => {
            through.current = id;
            setPicked(id);
          }}
        />
      ) : (
        empty !== "" && (
          <p className="journey-face-empty" role="status">
            {empty}
          </p>
        )
      )}
      {more && (
        <p className="place-bare-more">
          There is more that is not about {several ? "these drives" : "this folder’s drive"}. It is
          under All of {place.title}.
        </p>
      )}
    </div>
  );
}
