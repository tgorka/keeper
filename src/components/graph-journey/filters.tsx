/**
 * The filter chips the current stone shows while it is filtered (journey E02-REQ-27 … E02-REQ-29):
 * Incoming, priority bands, folders or files, `#tag` / `−#tag`, `key=value`.
 */
import { useRef } from "react";
import { AddChip, Chip, TagChip } from "./chips";
import { type Added, BANDS, withNamedProperty } from "./find-rules";
import { KINDS } from "./find-words";
import { PRIORITY_LABEL } from "./layout";
import { TagInput } from "./tag-input";
import type { Finder } from "./use-finder";
import { useTagChips } from "./use-tag-chips";

export function Filters({ finder }: { finder: Finder }) {
  const { filters } = finder;
  const excludedTags = filters.excludedTags ?? [];
  const set = (next: Partial<typeof filters>) => finder.setFilters({ ...filters, ...next });
  const { box, add, toggle, remove } = useTagChips(
    { tags: filters.tags, excludedTags },
    finder.narrow,
    finder.say,
  );
  const latest = useRef(filters.properties);
  latest.current = filters.properties;
  const addProperty = (raw: string) => {
    const take = ({ list, notice }: Added) => {
      if (list !== latest.current) finder.narrow({ properties: list });
      finder.say(notice);
      return notice === null;
    };
    const added = withNamedProperty(() => latest.current, raw, finder.propertiesCalled);
    return added instanceof Promise ? added.then(take) : take(added);
  };

  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset.
    <div ref={box} role="group" aria-label="Filters" className="journey-face-chips">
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
        <TagChip
          key={`#${tag}`}
          tag={tag}
          excluded={false}
          onToggle={() => toggle(tag, false)}
          onRemove={() => remove(tag, false)}
        />
      ))}
      {excludedTags.map((tag) => (
        <TagChip
          key={`-#${tag}`}
          tag={tag}
          excluded
          onToggle={() => toggle(tag, true)}
          onRemove={() => remove(tag, true)}
        />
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
      <TagInput
        label="Filter by tag"
        placeholder="#tag"
        selectedTags={filters.tags}
        excludedTags={excludedTags}
        loadTags={finder.loadTags}
        onAdd={add}
        surface="stone"
      />
      <AddChip label="Filter by property" placeholder="key=value" onAdd={addProperty} />
    </div>
  );
}
