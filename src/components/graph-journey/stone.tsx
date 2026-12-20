/**
 * A stone of the river map (EXPERIENCE.md › Component patterns; RJ/AD-10): a cut-out boulder under
 * a DOM label on a scrim — header (kind icon, title, count), then the body its display mode asks
 * for: the counts line (*title*), a few names (*names*) or ordered rows (*records*). A leaf is a
 * row, never a stone (INV-13). Everything written on it comes from the frame (INV-12).
 */
import {
  ArrowLeft,
  ArrowUpRight,
  ChevronsLeft,
  ChevronsRight,
  Database,
  FileText,
  FolderOpen,
  MapPin,
} from "lucide-react";
import type { CSSProperties } from "react";
import type { GraphRiverStoneVm, GraphStoneMode } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { artSources } from "./art";
import { countsLine, itemCount, itemsLine, shortDate } from "./layout";

export type StonePlace = "river" | "parent" | "right" | "source" | "chart";

interface StoneBodyProps {
  stone: GraphRiverStoneVm;
  mode: GraphStoneMode;
  selectedRow: string | null;
  onSelectRow(id: string, stone: string): void;
  /** "All N entries →": the collection's full list in the search panel (E02-REQ-29). */
  onAllEntries?(stone: GraphRiverStoneVm): void;
}

/** The body by display mode (E02-REQ-13). Rows only from `stone.rows` (E02-REQ-12). */
function StoneBody({ stone, mode, selectedRow, onSelectRow, onAllEntries }: StoneBodyProps) {
  if (mode === "records" && stone.rows.length > 0) {
    // A source stone's label holds one row (its height is bounded, river.css): the rows past it
    // would be clipped out of view yet still take focus, so only the first is drawn.
    const rows = stone.role === "source" ? stone.rows.slice(0, 1) : stone.rows;
    return (
      <>
        <ul className="journey-rows" aria-label={`${stone.node.title} entries`}>
          {rows.map((row) => {
            const selected = row.node.id === selectedRow;
            const date = shortDate(row.node.date);
            return (
              <li key={row.node.id}>
                {/* biome-ignore lint/a11y/useSemanticElements: a row is a link (EXPERIENCE.md
                    › Microcopy and accessibility) to a node that opens inside keeper, never an
                    href the webview would follow. */}
                <button
                  type="button"
                  role="link"
                  className="journey-row"
                  data-row={row.node.id}
                  data-row-of={stone.node.id}
                  aria-current={selected ? "true" : undefined}
                  onClick={() => onSelectRow(row.node.id, stone.node.id)}
                >
                  <FileText className="journey-row-icon" aria-hidden />
                  <span className="journey-row-title">{row.node.title}</span>
                  {date !== null && (
                    <>
                      <span className="sr-only">, </span>
                      <time dateTime={row.node.date ?? undefined}>{date}</time>
                    </>
                  )}
                  <ArrowUpRight className="journey-row-icon" aria-hidden />
                </button>
              </li>
            );
          })}
        </ul>
        {stone.role !== "source" &&
          stone.entries > stone.rows.length &&
          (onAllEntries === undefined ? (
            <p className="journey-all">All {stone.entries} entries →</p>
          ) : (
            <button
              type="button"
              className="journey-all journey-all-button"
              onClick={() => onAllEntries(stone)}
            >
              All {stone.entries} entries →
            </button>
          ))}
      </>
    );
  }
  if (mode === "names" && stone.rows.length > 0) {
    return (
      <p className="journey-names">
        {stone.rows
          .slice(0, 3)
          .map((row) => row.node.title)
          .join(" · ")}
      </p>
    );
  }
  return <p className="journey-counts">{countsLine(stone)}</p>;
}

export interface StoneProps {
  stone: GraphRiverStoneVm;
  place: StonePlace;
  /** Its centre and width, in percent of the stage. */
  x: number;
  y: number;
  scale: number;
  cutout: string | null;
  floor: string | null;
  scrim: "scrim" | "scrim-strong";
  /** The drive's root: the current stone's eyebrow says so. */
  root: boolean;
  selectedRow: string | null;
  onActivate(stone: GraphRiverStoneVm, place: StonePlace): void;
  onSelectRow(id: string, stone: string): void;
  onPreview?(stone: GraphRiverStoneVm): void;
  onAllEntries?(stone: GraphRiverStoneVm): void;
  /** Chart: whether its children are drawn as a bank, and how to change that. */
  unfold?: { unfolded: boolean; onToggle(): void };
}

/** A cut-out or a floor strip: decorative, AVIF then WebP (RJ/AD-12: `alt=""`). */
function Art({ name, className, sizes }: { name: string; className: string; sizes: string }) {
  const sources = artSources(name);
  if (sources === null) return null;
  return (
    <picture className={className} aria-hidden>
      <source type="image/avif" srcSet={sources.avif} sizes={sizes} />
      <source type="image/webp" srcSet={sources.webp} sizes={sizes} />
      <img src={sources.fallback} alt="" decoding="async" draggable={false} />
    </picture>
  );
}

function KindIcon({ root }: { root: boolean }) {
  const Icon = root ? Database : FolderOpen;
  return <Icon className="journey-kind" aria-hidden />;
}

export function Stone(props: StoneProps) {
  const { stone, place, x, y, scale, cutout, floor, scrim, root, unfold } = props;
  // Drawn as the frame answers it: a Chart zoom stop is a `graph.river` input, never a relabel.
  const mode = stone.view.mode;
  const current = stone.role === "current";
  const parent = place === "parent";
  const eyebrow = current ? (root ? "Drive root" : "Current") : parent ? "Parent" : null;
  const style = { "--x": x, "--y": y, "--w": scale } as CSSProperties;
  const sizes = `${Math.ceil(scale)}vw`;
  const count = itemCount(stone);
  return (
    <li
      className="journey-stone"
      data-stone={stone.node.id}
      data-place={place}
      data-mode={mode}
      style={style}
    >
      {cutout !== null && <Art name={cutout} className="journey-cutout" sizes={sizes} />}
      {floor !== null && <Art name={floor} className="journey-floor" sizes={sizes} />}
      {current && place !== "chart" && (
        <svg className="journey-flag" viewBox="0 0 24 32" aria-hidden="true">
          <path className="journey-flag-pole" d="M4 2 V31" />
          <path className="journey-flag-cloth" d="M5 3 H21 L17 8.5 L21 14 H5 Z" />
        </svg>
      )}
      <div className={cn("journey-label", current && "journey-label-current")} data-scrim={scrim}>
        {eyebrow !== null && (
          <p className="journey-eyebrow">
            {current ? (
              <MapPin className="journey-eyebrow-icon" aria-hidden />
            ) : (
              <ArrowLeft className="journey-eyebrow-icon" aria-hidden />
            )}
            {eyebrow}
          </p>
        )}
        <h3 className="journey-title">
          <button
            type="button"
            className="journey-stone-button"
            data-stone-button={stone.node.id}
            aria-current={current ? "location" : undefined}
            onClick={() => props.onActivate(stone, place)}
            onFocus={() => props.onPreview?.(stone)}
            onMouseEnter={() => props.onPreview?.(stone)}
          >
            <KindIcon root={current && root} />
            <span
              className="journey-title-text"
              // A bank or source title is one line, ellipsed when long: the whole name on hover.
              title={place === "right" || place === "source" ? stone.node.title : undefined}
            >
              {stone.node.title}
            </span>
            {!current && !parent && count > 0 && (
              <span className="journey-chip">
                <span aria-hidden>{count}</span>
                <span className="sr-only">({itemsLine(stone)})</span>
              </span>
            )}
          </button>
          {unfold !== undefined && (
            <button
              type="button"
              className="journey-unfold"
              aria-pressed={unfold.unfolded}
              aria-label={`${unfold.unfolded ? "Fold" : "Unfold"} ${stone.node.title}`}
              onClick={unfold.onToggle}
            >
              {unfold.unfolded ? (
                <ChevronsLeft className="size-3.5" aria-hidden />
              ) : (
                <ChevronsRight className="size-3.5" aria-hidden />
              )}
            </button>
          )}
        </h3>
        {parent ? (
          <p className="journey-counts">{itemsLine(stone)}</p>
        ) : (
          <StoneBody
            stone={stone}
            // Journey's current stone says what it holds unless it lists records (riverlight 01,
            // 03); Chart's centre draws its mode as answered, like every Chart stone. A source
            // stone shows only its source rows, each a row an incoming link leaves (riverlight 05).
            mode={
              stone.role === "source"
                ? "records"
                : current && place !== "chart" && mode !== "records"
                  ? "title"
                  : mode
            }
            selectedRow={props.selectedRow}
            onSelectRow={props.onSelectRow}
            onAllEntries={stone.role === "source" ? undefined : props.onAllEntries}
          />
        )}
      </div>
    </li>
  );
}
