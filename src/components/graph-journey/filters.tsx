/**
 * The filter chips the current stone shows while it is filtered (journey E02-REQ-27 … E02-REQ-29):
 * Incoming, priority bands, folders or files, `#tag`, `key=value`.
 */
import { AddChip, BANDS, Chip, KINDS } from "./finder";
import { PRIORITY_LABEL } from "./layout";
import type { Finder } from "./use-finder";

export function Filters({ finder }: { finder: Finder }) {
  const { filters } = finder;
  const set = (next: Partial<typeof filters>) => finder.setFilters({ ...filters, ...next });
  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset.
    <div role="group" aria-label="Filters" className="journey-face-chips">
      <Chip pressed={filters.incoming} onClick={() => set({ incoming: !filters.incoming })}>
        Incoming
      </Chip>
      {BANDS.map((band) => (
        <Chip
          key={band}
          pressed={filters.priorities.includes(band)}
          onClick={() =>
            set({
              priorities: filters.priorities.includes(band)
                ? filters.priorities.filter((b) => b !== band)
                : [...filters.priorities, band],
            })
          }
        >
          {PRIORITY_LABEL[band]}
        </Chip>
      ))}
      {KINDS.map(({ id, label }) => (
        <Chip
          key={id}
          pressed={filters.kind === id}
          onClick={() => set({ kind: filters.kind === id ? null : id })}
        >
          {label}
        </Chip>
      ))}
      {filters.tags.map((tag) => (
        <Chip
          key={`#${tag}`}
          pressed
          onClick={() => set({ tags: filters.tags.filter((t) => t !== tag) })}
        >
          #{tag}
          <span className="sr-only"> (remove)</span>
        </Chip>
      ))}
      {filters.properties.map((pair) => (
        <Chip
          key={pair}
          pressed
          onClick={() => set({ properties: filters.properties.filter((p) => p !== pair) })}
        >
          {pair}
          <span className="sr-only"> (remove)</span>
        </Chip>
      ))}
      <AddChip label="Filter by tag" placeholder="#tag" onAdd={finder.addTag} />
      <AddChip label="Filter by property" placeholder="key=value" onAdd={finder.addProperty} />
    </div>
  );
}
