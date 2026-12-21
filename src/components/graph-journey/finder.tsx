/**
 * Search & filters, the right panel beside the river (journey E02-REQ-27 … E02-REQ-29; riverlight
 * 04/08, river A03 04), and the header's search field that opens it: "Search in" the drive or the
 * focus collection, filter chips (Incoming, priority bands, `#tag`, kind, `key=value`), results
 * with their path, the match highlighted and the date, a sort, Reset and the empty sentence — or a
 * collection's Entries in order, virtualised. Every string a node supplies is React text (INV-12).
 * Agents draw only in the empty slot under the results (RJ/AD-7, journey E03).
 */
import { Database, FileText, FolderOpen, PanelRightClose, Search, X } from "lucide-react";
import { forwardRef, type MouseEvent, type ReactNode, useId, useState } from "react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import type { GraphRiverPriority } from "@/lib/core/gen/operations";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { cn } from "@/lib/utils";
import { AgentSlot } from "./agent-slot";
import { MAX_TEXT } from "./find-rules";
import { PRIORITY_LABEL, shortDate, useSearchChordLabel } from "./layout";
import { type Finder, type FinderHit, filtered, type SearchScope } from "./use-finder";
import { VirtualList } from "./virtual-list";

/** A result row's height, in pixels: two lines. */
const ROW_HEIGHT = 52;

const BANDS: GraphRiverPriority[] = ["high", "normal", "low"];
const KINDS = [
  { id: "", label: "Any kind" },
  { id: "Collection", label: "Collections" },
  { id: "Resource", label: "Files" },
];
const SEARCH_SORTS = [
  { id: "title", label: "Title" },
  { id: "date", label: "Date" },
];
const ENTRY_SORTS = [
  { id: "order", label: "Drive order" },
  { id: "date", label: "Date" },
  { id: "title", label: "Title" },
];

export interface SearchFieldProps {
  finder: Finder;
  domain: string | null;
  /** Escape on an empty field: give focus back to the map. */
  onLeave(): void;
  /** Journey closes its whole on-stone filter and returns focus to the current stone. */
  onClear?(): void;
  /** Words typed: the person asks for the search panel. */
  onSearch(): void;
}

/** The header's large search field (Flow C step 1): the search chord focuses it. */
export const SearchField = forwardRef<HTMLInputElement, SearchFieldProps>(function SearchField(
  { finder, domain, onLeave, onSearch, onClear },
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
        aria-label={`Search ${domain ?? "this drive"}`}
        placeholder="Search notes, sessions, files and collections"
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
          if (onClear) {
            onClear();
            return;
          }
          if (finder.text !== "") {
            finder.setText("");
            return;
          }
          if (finder.mode === "search") finder.setOpen(false);
          onLeave();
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
      <span className="journey-domain-chip">
        <Database className="size-3.5" aria-hidden />
        {domain ?? "No drive"}
      </span>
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

export function Filters({ finder, inline = false }: { finder: Finder; inline?: boolean }) {
  const { filters } = finder;
  const set = (next: Partial<typeof filters>) => finder.setFilters({ ...filters, ...next });
  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset.
    <div
      role="group"
      aria-label="Filters"
      className={inline ? "journey-face-chips" : "journey-chips"}
    >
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
      {inline &&
        KINDS.slice(1).map(({ id, label }) => (
          <Chip
            key={id}
            pressed={filters.kind === id}
            onClick={() => set({ kind: filters.kind === id ? null : id })}
          >
            {id === "Collection" ? "Folders" : label}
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
      {!inline && (
        <select
          className="journey-input journey-chip-input"
          aria-label="Kind"
          value={filters.kind ?? ""}
          onChange={(event) => set({ kind: event.target.value === "" ? null : event.target.value })}
        >
          {KINDS.map((kind) => (
            <option key={kind.id} value={kind.id}>
              {kind.label}
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

function HitRow({
  hit,
  text,
  selected,
  entries,
  onPick,
  onOpenRow,
  onRowContextMenu,
}: {
  hit: FinderHit;
  text: string;
  selected: boolean;
  entries: boolean;
  onPick(hit: FinderHit): void;
  onOpenRow?(hit: FinderHit): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, hit: FinderHit): void;
}) {
  const date = shortDate(hit.node.date);
  // The path below the drive's root: the domain chip already names the drive.
  const path = hit.path.slice(1).map((node) => node.title);
  const Icon = hit.node.kind === "Collection" ? FolderOpen : FileText;
  return (
    <button
      type="button"
      data-vrow
      data-hit={hit.node.id}
      aria-current={selected ? "true" : undefined}
      className="journey-hit"
      onClick={() => onPick(hit)}
      onDoubleClick={() => onOpenRow?.(hit)}
      onContextMenu={(event) => {
        if (onRowContextMenu === undefined) return;
        event.stopPropagation();
        onRowContextMenu(event, hit);
      }}
    >
      <Icon className="journey-hit-icon" aria-hidden />
      <span className="journey-hit-text">
        <span className="journey-hit-title">
          {entries ? hit.node.title : <Highlighted title={hit.node.title} text={text} />}
        </span>
        <span className="journey-hit-sub">
          {entries
            ? `${PRIORITY_LABEL[hit.node.priority]} priority`
            : path.length > 0
              ? path.join(" › ")
              : (hit.path[0]?.title ?? "")}
        </span>
      </span>
      {date !== null && <time dateTime={hit.node.date ?? undefined}>{date}</time>}
    </button>
  );
}

export interface FinderPanelProps {
  finder: Finder;
  domain: string | null;
  /** The focus collection: "Search in" may narrow to it (not at the root). */
  focusTitle: string | null;
  selected: string | null;
  onPick(hit: FinderHit): void;
  onOpenRow?(hit: FinderHit): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, hit: FinderHit): void;
  onFold(): void;
  /**
   * keeper's resolver of the node links an agent surface in the finder's slot names (RJ/AD-7); the
   * slot stays empty without one.
   */
  agentResolver?: NodeRefResolver;
}

export function FinderPanel(props: FinderPanelProps) {
  const { finder, domain, focusTitle, selected } = props;
  const heading = useId();
  const listHeading = useId();
  const { results } = finder;
  const entries = finder.mode === "entries";
  const sorts = entries ? ENTRY_SORTS : SEARCH_SORTS;
  const drive = domain ?? "this drive";
  return (
    <aside className="journey-panel journey-panel-right" aria-labelledby={heading}>
      <header className="journey-panel-header">
        <h2 id={heading} className="journey-panel-title">
          <Search className="size-4" aria-hidden /> Search &amp; filters
        </h2>
        <div className="flex items-center gap-1">
          {!entries && filtered(finder.filters) && (
            <button type="button" className="journey-text-button" onClick={finder.reset}>
              Reset
            </button>
          )}
          <button
            type="button"
            className="journey-icon-button"
            aria-label="Fold search and filters"
            data-fold
            onClick={props.onFold}
          >
            <PanelRightClose className="size-4" aria-hidden />
          </button>
        </div>
      </header>
      <div className="journey-panel-body">
        {!entries && (
          <section className="journey-panel-section" aria-label="Search in">
            <label className="journey-select-row">
              Search in
              <select
                className="journey-input"
                value={finder.scope}
                onChange={(event) => finder.setScope(event.target.value as SearchScope)}
              >
                {focusTitle !== null && <option value="collection">{focusTitle}</option>}
                {focusTitle !== null && (
                  <option value="subtree">{focusTitle} (and subfolders)</option>
                )}
                <option value="drive">{drive}</option>
              </select>
            </label>
            <Filters finder={finder} />
            {finder.notice !== null && (
              <p className="journey-field-error" role="status">
                {finder.notice}
              </p>
            )}
          </section>
        )}
        <section className="journey-panel-section journey-results" aria-labelledby={listHeading}>
          <div className="journey-panel-row">
            <h3 id={listHeading} className="journey-panel-heading">
              {entries ? `${finder.entriesOf?.title ?? ""} entries` : "Results"}{" "}
              {results.status === "ready" && <span className="journey-count">{results.count}</span>}
            </h3>
            <label className="journey-select-row">
              <span className="sr-only">Sort</span>
              <select
                className="journey-input"
                aria-label="Sort"
                value={finder.sort}
                onChange={(event) => finder.setSort(event.target.value)}
              >
                {sorts.map((sort) => (
                  <option key={sort.id} value={sort.id}>
                    {sort.label}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {!entries && finder.text.trim() === "" && !filtered(finder.filters) && (
            <p className="journey-muted">
              Type in the search field or toggle a filter to search {drive}.
            </p>
          )}
          {results.status === "loading" && results.hits.length === 0 && (
            <p className="journey-muted" role="status">
              Searching…
            </p>
          )}
          {results.status === "failed" && (
            <div className="journey-panel-error" role="alert">
              <p>{results.error}</p>
              <button type="button" className="journey-text-button" onClick={finder.retry}>
                Retry
              </button>
            </div>
          )}
          {results.status === "ready" && results.count === 0 && !entries && (
            <div className="journey-empty">
              <p>
                Nothing in {drive} matches “{finder.text.trim()}” with these filters.
              </p>
              <button type="button" className="journey-text-button" onClick={finder.reset}>
                Reset
              </button>
            </div>
          )}
          {results.status === "ready" && results.count === 0 && entries && (
            <p className="journey-muted">Nothing here yet</p>
          )}
          {results.hits.length > 0 && (
            <VirtualList
              // A new list starts at its top: no scroll left over from a longer one.
              key={results.key}
              items={results.hits}
              total={results.count}
              rowHeight={ROW_HEIGHT}
              label={entries ? `${finder.entriesOf?.title ?? ""} entries` : "Results"}
              keyOf={(hit) => hit.node.id}
              onNearEnd={finder.loadMore}
              renderRow={(hit) => (
                <HitRow
                  hit={hit}
                  text={finder.text}
                  selected={hit.node.id === selected}
                  entries={entries}
                  onPick={props.onPick}
                  onOpenRow={props.onOpenRow}
                  onRowContextMenu={props.onRowContextMenu}
                />
              )}
            />
          )}
        </section>
        <div className="journey-agent-slot" data-slot={JOURNEY_FINDER_AGENT_SLOT}>
          {props.agentResolver !== undefined && (
            <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={props.agentResolver} />
          )}
        </div>
      </div>
    </aside>
  );
}
