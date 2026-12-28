/**
 * The filter chips the current stone shows while it is filtered (journey E02-REQ-27 … E02-REQ-29):
 * Incoming, priority bands, folders or files, `#tag` / `−#tag`, `key=value`.
 */
import { useLayoutEffect, useRef } from "react";
import { AddChip, Chip, TagChip } from "./chips";
import { BANDS, KINDS } from "./find-rules";
import { PRIORITY_LABEL } from "./layout";
import { TagInput } from "./tag-input";
import type { Finder } from "./use-finder";

export function Filters({ finder }: { finder: Finder }) {
  const { filters } = finder;
  const excludedTags = filters.excludedTags ?? [];
  const groupRef = useRef<HTMLDivElement>(null);
  const refocusTag = useRef<string | null>(null);
  const set = (next: Partial<typeof filters>) => finder.setFilters({ ...filters, ...next });

  useLayoutEffect(() => {
    const tag = refocusTag.current;
    if (tag === null) return;
    refocusTag.current = null;
    const buttons = groupRef.current?.querySelectorAll<HTMLButtonElement>("[data-tag-toggle]");
    if (buttons === undefined) return;
    for (const button of buttons) {
      if (button.dataset.tagToggle === tag) {
        button.focus({ preventScroll: true });
        break;
      }
    }
  });

  const toggle = (tag: string, fromExcluded: boolean) => {
    const active = document.activeElement;
    const hadFocus = active instanceof HTMLElement && active.dataset.tagToggle === tag;
    if (finder.toggleTag(tag, fromExcluded) && hadFocus) {
      refocusTag.current = tag;
    }
  };

  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset.
    <div ref={groupRef} role="group" aria-label="Filters" className="journey-face-chips">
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
          onRemove={() => finder.removeTag(tag, false)}
        />
      ))}
      {excludedTags.map((tag) => (
        <TagChip
          key={`-#${tag}`}
          tag={tag}
          excluded
          onToggle={() => toggle(tag, true)}
          onRemove={() => finder.removeTag(tag, true)}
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
        onAdd={finder.addTag}
        surface="stone"
      />
      <AddChip label="Filter by property" placeholder="key=value" onAdd={finder.addProperty} />
    </div>
  );
}
