/**
 * The filter chips the current stone shows while it is filtered (journey E02-REQ-27 … E02-REQ-29):
 * Incoming, priority bands, folders or files, `#tag`, `key=value`; and the chips themselves, which
 * the search bar shares (`search-bar.tsx`). Every string a node supplies is React text (INV-12).
 */
import { type ReactNode, useState } from "react";
import type { GraphRiverPriority } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { PRIORITY_LABEL } from "./layout";
import type { Finder } from "./use-finder";

export const BANDS: GraphRiverPriority[] = ["high", "normal", "low"];
export const KINDS: { id: "Collection" | "Resource"; label: string }[] = [
  { id: "Collection", label: "Folders" },
  { id: "Resource", label: "Files" },
];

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

/**
 * A filter that is on or off. One that cannot be pressed now is `aria-disabled`, not `disabled`: a
 * press on a disabled button reaches nobody, and would take the cursor from the field beside it.
 */
export function Chip({
  pressed,
  disabled = false,
  title,
  onClick,
  children,
}: {
  pressed: boolean;
  disabled?: boolean;
  title?: string;
  onClick(): void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      aria-disabled={disabled || undefined}
      title={title}
      className={cn("journey-chip-button", pressed && "journey-chip-on")}
      onClick={disabled ? undefined : onClick}
    >
      {children}
    </button>
  );
}

/** A chip added from a field: `#tag` or `key=value`. What is not taken stays, to be put right. */
export function AddChip({
  label,
  placeholder,
  onAdd,
}: {
  label: string;
  placeholder: string;
  onAdd(value: string): boolean | Promise<boolean>;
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
        const then = (taken: boolean) => {
          if (taken) setValue((now) => (now.trim() === next ? "" : now));
        };
        const taken = next === "" || onAdd(next);
        if (typeof taken === "boolean") then(taken);
        else void taken.then(then);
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
