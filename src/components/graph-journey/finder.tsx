/**
 * The map's search field (Flow C step 1), blended into the scenery at its top, and the filter chips
 * the current stone shows while it is filtered (journey E02-REQ-27 … E02-REQ-29): Incoming, priority
 * bands, folders or files, `#tag`, `key=value`. Every string a node supplies is React text (INV-12).
 */
import { Search, X } from "lucide-react";
import { forwardRef, type ReactNode, useState } from "react";
import type { GraphRiverPriority } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { MAX_TEXT } from "./find-rules";
import { PRIORITY_LABEL, useSearchChordLabel } from "./layout";
import type { Finder } from "./use-finder";

const BANDS: GraphRiverPriority[] = ["high", "normal", "low"];
const KINDS = [
  { id: "Collection", label: "Folders" },
  { id: "Resource", label: "Files" },
];

export interface SearchFieldProps {
  finder: Finder;
  /** What is searched, in words: the field's name. */
  within: string;
  /** Escape on an empty field: give focus back to the map. */
  onLeave(): void;
  /** Ends the search and gives focus back to the current stone; absent while there is none. */
  onClear?(): void;
  /** Words typed: the current stone shows its filters. */
  onSearch(): void;
}

/** The map's search field: the search chord focuses it. */
export const SearchField = forwardRef<HTMLInputElement, SearchFieldProps>(function SearchField(
  { finder, within, onLeave, onSearch, onClear },
  ref,
) {
  const chord = useSearchChordLabel();
  return (
    <div className="journey-search">
      <Search className="journey-search-icon" aria-hidden />
      <input
        ref={ref}
        type="search"
        className="journey-search-input"
        aria-label={`Search ${within}`}
        placeholder={`Search ${within}`}
        maxLength={MAX_TEXT}
        value={finder.text}
        onChange={(event) => {
          if (event.target.value.trim() !== "") onSearch();
          finder.setText(event.target.value);
        }}
        onKeyDown={(event) => {
          if (event.key !== "Escape") return;
          event.preventDefault();
          event.stopPropagation();
          if (onClear) onClear();
          else if (finder.text !== "") finder.setText("");
          else onLeave();
        }}
      />
      {finder.text !== "" ? (
        <button
          type="button"
          className="journey-icon-button"
          aria-label="Clear search"
          onClick={onClear ?? (() => finder.setText(""))}
        >
          <X className="size-3.5" aria-hidden />
        </button>
      ) : (
        <kbd className="journey-kbd">{chord}</kbd>
      )}
    </div>
  );
});

/** The words a title holds, with every match of `text` marked (React text only, INV-12). */
export function Highlighted({ title, text }: { title: string; text: string }) {
  const needle = text.trim().toLowerCase();
  if (needle === "") return <>{title}</>;
  const parts: ReactNode[] = [];
  const lower = title.toLowerCase();
  let at = 0;
  for (let found = lower.indexOf(needle); found >= 0; found = lower.indexOf(needle, at)) {
    if (found > at) parts.push(title.slice(at, found));
    parts.push(<mark key={found}>{title.slice(found, found + needle.length)}</mark>);
    at = found + needle.length;
  }
  if (at < title.length) parts.push(title.slice(at));
  return <>{parts}</>;
}

function Chip({
  pressed,
  onClick,
  children,
}: {
  pressed: boolean;
  onClick(): void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      className={cn("journey-chip-button", pressed && "journey-chip-on")}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

/** A chip added from a field: `#tag` or `key=value`. */
function AddChip({
  label,
  placeholder,
  onAdd,
}: {
  label: string;
  placeholder: string;
  onAdd(value: string): void;
}) {
  const [value, setValue] = useState("");
  return (
    <input
      className="journey-input journey-chip-input"
      aria-label={label}
      placeholder={placeholder}
      value={value}
      onChange={(event) => setValue(event.target.value)}
      onKeyDown={(event) => {
        if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
        event.preventDefault();
        const next = value.trim();
        if (next !== "") onAdd(next);
        setValue("");
      }}
    />
  );
}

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
