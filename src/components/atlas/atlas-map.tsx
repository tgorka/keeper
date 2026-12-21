import { useState } from "react";
import { ShareSelection, type ViewPairing } from "@/components/context-view/share-selection";
import { validRef } from "@/lib/context-view/paired-view";
import { type AtlasLand, type AtlasPlace, isGeographicPoint, PlaceMap } from "./place-map";

export interface AtlasMapProps {
  places: readonly AtlasPlace[];
  /** Local geographic outlines in degrees, on the same sheet as the places. */
  land: readonly AtlasLand[];
  /** The host maps visible feature ids to approved synchronized file revisions. */
  pairing: ViewPairing;
}

export function AtlasMap(props: AtlasMapProps) {
  return <AtlasSession key={props.pairing.target.pair} {...props} />;
}

function AtlasSession({ places, land, pairing }: AtlasMapProps) {
  // A new file or revision for the same local feature needs a fresh pairing.
  const [approved] = useState(
    () => new Map(Array.from(pairing.refs, ([id, ref]) => [id, { ...ref }])),
  );
  const [chosen, setChosen] = useState<string[]>([]);
  const [highlighted, setHighlighted] = useState<string | null>(null);

  const pins = new Map<string, AtlasPlace>();
  const seen = new Set<string>();
  for (const place of places) {
    const { id, label } = place;
    // Never let one receipt light up two pins or resolve an ambiguous feature.
    if (seen.has(id)) {
      pins.delete(id);
      continue;
    }
    seen.add(id);
    const original = approved.get(id);
    const current = pairing.refs.get(id);
    if (
      id &&
      label.trim() &&
      isGeographicPoint(place) &&
      original &&
      current &&
      validRef(current) &&
      original.entry_id === current.entry_id &&
      original.revision === current.revision
    ) {
      pins.set(id, place);
    }
  }

  // Choosing a pin only offers it for review. ShareSelection owns consent and
  // removes a shared reference as soon as its row disappears.
  const rows = chosen.flatMap((id) => {
    const pin = pins.get(id);
    return pin ? [{ id, label: pin.label }] : [];
  });
  const selected = rows.map(({ id }) => id);
  if (selected.length !== chosen.length) setChosen(selected);

  function toggle(id: string) {
    if (selected.includes(id)) setChosen(selected.filter((current) => current !== id));
    else if (selected.length < 2) setChosen([...selected, id]);
  }

  return (
    <section
      aria-label="Keeper Atlas"
      className="flex min-w-0 flex-col gap-3 text-sm text-foreground"
    >
      <PlaceMap
        places={Array.from(pins.values())}
        land={land}
        selected={selected}
        highlighted={highlighted}
        onToggle={toggle}
      />
      <p>
        Choose up to two pins, then check the places to share. To replace a pin, deselect it first.
      </p>
      <ShareSelection surface="atlas" pairing={pairing} rows={rows} onHighlight={setHighlighted} />
    </section>
  );
}
