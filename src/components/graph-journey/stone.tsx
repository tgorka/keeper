/**
 * A stone of the river map (EXPERIENCE.md › Component patterns; RJ/AD-10): a cut-out boulder under
 * a DOM label on a scrim — header (kind icon, title, count), its sentence when it has one (D-72),
 * then the body its display mode asks for: the counts line (*title*), a few names (*names*) or
 * ordered rows (*records*). On a bank the sentence stands in place of the counts and the names. A leaf
 * is a row, never a stone (INV-13). Everything written on it comes from the frame (INV-12).
 */
import {
  ArrowLeft,
  ArrowUpRight,
  Database,
  FileText,
  FolderOpen,
  Link2,
  MapPin,
} from "lucide-react";
import {
  type CSSProperties,
  type MouseEvent,
  type ReactNode,
  useContext,
  useId,
  useRef,
} from "react";
import type {
  GraphRiverNodeVm,
  GraphRiverStoneVm,
  GraphStoneMode,
} from "@/lib/core/gen/operations";
import { graphemes } from "@/lib/truncate";
import { cn } from "@/lib/utils";
import { artSources } from "./art";
import { ASK_ABOUT } from "./ask-gate";
import { useCame } from "./came";
import { DriveLookContext, NodeDrives } from "./drive-marks";
import {
  countsLine,
  itemCount,
  itemsLine,
  type Rect,
  sentenceLines,
  shortDate,
  variantsLine,
} from "./layout";
import { ReferenceMark, referenceWords } from "./reference";
import { Said } from "./said";

export type StonePlace = "river" | "parent" | "right" | "source";

/** A name shorter than this is left whole. */
const LONG_NAME = 12;
/** The letters of a long name's end that always stand. */
const NAME_END = 7;
/** A name with a letter written from right to left: in two halves side by side it would be out of order. */
const RIGHT_TO_LEFT = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufefc]/;

/**
 * A name on one line, cut in its middle where it is long: neighbours often begin alike and differ at the end. Only
 * the drawing is in two (`river.css`); the name itself is whole, for whoever listens and on hover.
 */
function LineName({ name }: { name: string }) {
  const letters = [...graphemes(name)];
  if (letters.length <= LONG_NAME || RIGHT_TO_LEFT.test(name)) {
    return (
      <span className="journey-title-text" title={name}>
        {name}
      </span>
    );
  }
  return (
    <span
      className="journey-title-text"
      title={name}
      data-start={letters.slice(0, -NAME_END).join("")}
      data-end={letters.slice(-NAME_END).join("")}
    >
      <span className="sr-only">{name}</span>
    </span>
  );
}

/** The river motif marks the current location on compact and expanded stones. */
export function LocationFlag({ expanded = false }: { expanded?: boolean }) {
  return (
    <svg
      className={cn("journey-flag", expanded && "journey-expanded-flag")}
      viewBox="0 0 46 64"
      aria-hidden="true"
    >
      <path className="journey-flag-pole" d="M4 4V63" />
      <circle cx="4" cy="4" r="3" fill="var(--river-lantern)" />
      <path
        className="journey-flag-cloth"
        stroke="var(--journey-ink)"
        d="M5 8Q14 4 24 8T45 8L36 21l8 14q-9 4-20 0T5 35Z"
      />
      <path
        fill="none"
        stroke="var(--journey-ink)"
        strokeWidth="1.8"
        strokeLinecap="round"
        d="M11 15q5-3 10 0t10 0M11 21q5-3 10 0t10 0M11 27q5-3 10 0t10 0"
      />
    </svg>
  );
}

interface StoneBodyProps {
  compact: boolean;
  stone: GraphRiverStoneVm;
  mode: GraphStoneMode;
  selectedRow: string | null;
  onSelectRow(id: string, stone: string): void;
  onOpenRow?(node: GraphRiverNodeVm): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, node: GraphRiverNodeVm, stoneId: string): void;
  /** "All N entries →": the collection's full list in the search panel (E02-REQ-29). */
  onAllEntries?(stone: GraphRiverStoneVm): void;
}

/**
 * The lantern on the search's stone, where the flag stands on the current one (epic-journey-search,
 * DESIGN.md): the flag says where the person is, the lantern what answers them.
 */
export function Lantern() {
  return (
    <span className="journey-lamp" aria-hidden="true">
      <span className="journey-lamp-glow" />
      <svg viewBox="0 0 44 92" aria-hidden="true">
        <path className="journey-lamp-post" d="M22 57V92" />
        <path className="journey-lamp-iron" d="M22 7 38.5 21.5H5.5Z" />
        <path className="journey-lamp-frame" d="M10 22.5h24v28H10Z" />
        <path
          className="journey-lamp-pane"
          d="M12.5 25h8.2v10.6h-8.2ZM23.3 25h8.2v10.6h-8.2ZM12.5 38.2h8.2v10.2h-8.2ZM23.3 38.2h8.2v10.2h-8.2Z"
        />
        <path className="journey-lamp-iron" d="M6.5 51.5h31L34 57H10Z" />
        <circle cx="22" cy="4.4" r="2.9" fill="var(--river-lantern)" />
      </svg>
    </span>
  );
}

/** The body by display mode (E02-REQ-13). Rows only from `stone.rows` (E02-REQ-12). */
function StoneBody({
  compact,
  stone,
  mode,
  selectedRow,
  onSelectRow,
  onOpenRow,
  onRowContextMenu,
  onAllEntries,
}: StoneBodyProps) {
  if (mode === "records" && stone.rows.length > 0) {
    // Bank and source labels have room for one row. Clipping extra buttons would leave
    // them in the tab order. Opening the bank stone shows all its files.
    const rows = compact ? stone.rows.slice(0, 1) : stone.rows;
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
                  onClick={(event) => {
                    event.stopPropagation();
                    onSelectRow(row.node.id, stone.node.id);
                  }}
                  onDoubleClick={(event) => {
                    event.stopPropagation();
                    onOpenRow?.(row.node);
                  }}
                  onContextMenu={(event) => {
                    if (onRowContextMenu === undefined) return;
                    event.stopPropagation();
                    onRowContextMenu(event, row.node, stone.node.id);
                  }}
                >
                  {row.node.source === undefined ? (
                    <FileText className="journey-row-icon" aria-hidden />
                  ) : (
                    <Link2 className="journey-row-icon" aria-hidden />
                  )}
                  <span className="journey-row-title">{row.node.title}</span>
                  <ReferenceMark node={row.node} />
                  {row.variants !== undefined && (
                    <span className="journey-row-variants">{variantsLine(row.variants)}</span>
                  )}
                  <NodeDrives id={row.node.id} />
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
        {!compact &&
          stone.entries > stone.rows.length &&
          (onAllEntries === undefined ? (
            <p className="journey-all">All {stone.entries} entries →</p>
          ) : (
            <button
              type="button"
              className="journey-all journey-all-button"
              onClick={(event) => {
                event.stopPropagation();
                onAllEntries(stone);
              }}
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
  if (stone.collections < 0) return null;
  return <p className="journey-counts">{countsLine(stone)}</p>;
}

export interface StoneProps {
  stone: GraphRiverStoneVm;
  place: StonePlace;
  /** Its centre and width, in percent of the stage. */
  x: number;
  y: number;
  scale: number;
  bounds?: Rect;
  cutout: string | null;
  floor: string | null;
  scrim: "scrim" | "scrim-strong";
  /** The drive's root: the current stone's eyebrow says so. */
  root: boolean;
  selectedRow: string | null;
  onActivate(stone: GraphRiverStoneVm, place: StonePlace): void;
  onSelectRow(id: string, stone: string): void;
  onOpenRow?(node: GraphRiverNodeVm): void;
  onStoneContextMenu?(
    event: MouseEvent<HTMLElement>,
    stone: GraphRiverStoneVm,
    place: StonePlace,
  ): void;
  onRowContextMenu?(event: MouseEvent<HTMLElement>, node: GraphRiverNodeVm, stoneId: string): void;
  onPreview?(stone: GraphRiverStoneVm): void;
  onAllEntries?(stone: GraphRiverStoneVm): void;
  /** Over the name instead of what its place says. */
  eyebrow?: string;
  /** Under the name instead of what it holds. */
  note?: string;
  /** The person is on it, though another stone stands in the river. */
  here?: boolean;
  /** Optional 32 px icon action to start a conversation about the current stone. */
  ask?: {
    title: string;
    shortcut?: string;
    icon?: ReactNode;
    onAsk(options?: { keyboard?: boolean }): void;
  } | null;
}

/**
 * Whether a pointer click inside `.journey-stone` landed on a nested interactive control (a leaf
 * row, an "All entries" button, or an explicit no-activate region) rather than
 * on the stone itself (0.14.2 E04-REQ-04).
 */
function isNestedStoneControl(target: EventTarget | null, stoneEl: HTMLElement): boolean {
  if (!(target instanceof Element)) return false;
  const interactive = target.closest(
    'button, a, input, select, textarea, [role="link"], [role="button"], [data-stone-no-activate]',
  );
  if (interactive === null || interactive === stoneEl) return false;
  if (interactive.classList.contains("journey-stone-button")) return false;
  return stoneEl.contains(interactive);
}

/** A cut-out or a floor strip: decorative, AVIF then WebP (RJ/AD-12: `alt=""`). */
function Art({ name, className, sizes }: { name: string; className: string; sizes: string }) {
  const sources = artSources(name);
  if (sources === null) return null;
  return (
    <picture className={className} aria-hidden>
      {sources.avif !== "" && <source type="image/avif" srcSet={sources.avif} sizes={sizes} />}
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
  const { stone, place, x, y, scale, cutout, floor, scrim, root } = props;
  const { mode } = stone.view;
  const current = stone.role === "current";
  const parent = place === "parent";
  // The current stone says what it holds unless it lists records (riverlight 01, 03). A source
  // stone shows only its source rows, each a row an incoming link leaves (riverlight 05).
  const body = stone.role === "source" ? "records" : current && mode !== "records" ? "title" : mode;
  const rowed = body === "records" && stone.rows.length > 0;
  const said = useId();
  const lines =
    stone.sentence == null || props.note !== undefined
      ? 0
      : sentenceLines(props.bounds, scale, parent || current ? 2 : rowed ? 1 : 0);
  const { atlas } = useContext(DriveLookContext);
  const marked = !current && (atlas?.several ?? false) && atlas?.isRoot(stone.node.id) === false;
  const eyebrow =
    props.eyebrow ?? (current ? (root ? "Drive root" : "Current") : parent ? "Parent" : null);
  const style = { "--x": x, "--y": y, "--w": scale, ...props.bounds } as CSSProperties;
  const sizes = `${Math.ceil(scale)}vw`;
  const count = itemCount(stone);
  const li = useRef<HTMLLIElement>(null);
  // The wheel steps the bank's stones on under the pointer.
  useCame(li, x, y, props.bounds?.left, props.bounds?.top);
  const onStoneClick = (event: MouseEvent<HTMLLIElement>) => {
    if (event.defaultPrevented || isNestedStoneControl(event.target, event.currentTarget)) return;
    props.onActivate(stone, place);
  };
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: keyboard focus and Enter activation live on the inner `<button className="journey-stone-button">` for screen-reader & roving-focus compliance; this handler widens pointer clicks to the entire stone boulder and scrim (E04-REQ-04).
    <li
      ref={li}
      className="journey-stone"
      data-stone={stone.node.id}
      data-stone-title={stone.node.title}
      data-place={place}
      data-mode={mode}
      data-placed={props.bounds ? "" : undefined}
      style={style}
      onClick={onStoneClick}
      onContextMenu={(event) => {
        if (props.onStoneContextMenu === undefined) return;
        event.stopPropagation();
        props.onStoneContextMenu(event, stone, place);
      }}
      onMouseEnter={() => props.onPreview?.(stone)}
    >
      {cutout !== null && <Art name={cutout} className="journey-cutout" sizes={sizes} />}
      {floor !== null && <Art name={floor} className="journey-floor" sizes={sizes} />}
      {current && <LocationFlag />}
      <div className={cn("journey-label", current && "journey-label-current")} data-scrim={scrim}>
        {eyebrow !== null && (
          <div className="journey-stone-head">
            <p className="journey-eyebrow">
              {current ? (
                <MapPin className="journey-eyebrow-icon" aria-hidden />
              ) : (
                <ArrowLeft className="journey-eyebrow-icon" aria-hidden />
              )}
              {eyebrow}
            </p>
            {current && props.ask != null && (
              <button
                type="button"
                className="journey-stone-ask"
                data-testid="stone-ask-about"
                data-ask-node={stone.node.id}
                data-ask-title={stone.node.title}
                aria-label={ASK_ABOUT}
                title={props.ask.title}
                aria-keyshortcuts={props.ask.shortcut}
                onClick={(event) => {
                  event.stopPropagation();
                  props.ask?.onAsk({ keyboard: event.detail === 0 });
                }}
              >
                {props.ask.icon}
              </button>
            )}
          </div>
        )}
        <h3 className="journey-title">
          <button
            type="button"
            className="journey-stone-button"
            data-stone-button={stone.node.id}
            data-stone-title={stone.node.title}
            aria-current={current || props.here ? "location" : undefined}
            aria-label={
              props.eyebrow === undefined
                ? undefined
                : `${eyebrow} ${stone.node.title}${referenceWords(stone.node)}`
            }
            aria-describedby={lines > 0 ? said : undefined}
            onClick={(event) => {
              event.stopPropagation();
              props.onActivate(stone, place);
            }}
            onFocus={() => props.onPreview?.(stone)}
          >
            {/* A bank holds folders alone: on a map of several drives their marks say more. */}
            {!marked && (
              <KindIcon root={(root && current) || atlas?.isRoot(stone.node.id) === true} />
            )}
            {place === "right" || place === "source" ? (
              <LineName name={stone.node.title} />
            ) : (
              <span className="journey-title-text">{stone.node.title}</span>
            )}
            <ReferenceMark node={stone.node} />
            <NodeDrives id={stone.node.id} />
            {!current && !parent && count > 0 && (
              <span className="journey-chip">
                <span aria-hidden>{count}</span>
                <span className="sr-only">({itemsLine(stone)})</span>
              </span>
            )}
          </button>
        </h3>
        {stone.sentence != null && lines > 0 && (
          <Said id={said} said={stone.sentence} lines={lines} hover />
        )}
        {parent || props.note !== undefined ? (
          <p className="journey-counts">{props.note ?? itemsLine(stone)}</p>
        ) : lines > 0 && !rowed && !current ? null : (
          <StoneBody
            compact={place === "right" || stone.role === "source"}
            stone={stone}
            mode={body}
            selectedRow={props.selectedRow}
            onSelectRow={props.onSelectRow}
            onOpenRow={props.onOpenRow}
            onRowContextMenu={props.onRowContextMenu}
            onAllEntries={stone.role === "source" ? undefined : props.onAllEntries}
          />
        )}
      </div>
    </li>
  );
}
