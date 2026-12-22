/**
 * A feature's stone (epic-journey-places, E06-REQ-10…14): on the river's large stone what it says,
 * what it does and what it holds; on the right bank what it is connected to, each edge named. Drawn
 * from a {@link PlaceVm} alone, so a new feature needs nothing here.
 *
 * The stone is the current stone's: its cut-out, scrim, type and list (`river.css`). What differs is
 * the feature's own cloth where the red flag stands, and a column that keeps to the middle of the
 * rock while it is short.
 */
import {
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { artSources } from "../art";
import { DriveMark } from "../drive-marks";
import { edgeMiddle, edgePath, type Point, type Rect } from "../layout";
import type { DrawnEdge } from "../river-edges";
import { PlaceClothArt } from "./cloth";
import type {
  PlaceChoice,
  PlaceLink,
  PlaceReading,
  PlaceRow,
  PlaceTarget,
  PlaceVm,
} from "./contract";
import { PlaceGlyph } from "./icons";
import { ActButton, type Acts, fades, PlaceRows, useActs, useNow, useScrolled } from "./place-row";

interface FromPlace {
  onTarget(target: PlaceTarget): void;
  /** The listed drive a row names, for its mark. */
  driveOf(at: { domain: string; server?: string | null }): DomainVm | undefined;
}

/** A cut-out or a floor strip: decorative, AVIF then WebP (RJ/AD-12). */
function CutOut({ name, className, sizes }: { name: string; className: string; sizes: string }) {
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

// ── Choices ──────────────────────────────────────────────────────────────────────────────────

interface RadiosProps extends Pick<FromPlace, "driveOf"> {
  choice: PlaceChoice;
  /** What cannot be chosen says why. */
  onOff(reason: string): void;
  /** Two halves of one control, its label for a screen reader alone. */
  joined?: boolean;
}

/**
 * One choice of a few, as a radio group: one stop for Tab, the arrow keys move and choose. An
 * option that cannot be chosen is still reached, so its reason is heard.
 */
function Radios({ choice, driveOf, onOff, joined = false }: RadiosProps) {
  const id = useId();
  const { label, options, value } = choice;
  // Where the arrow keys stand when that is not what is chosen.
  const [at, setAt] = useState<string | null>(null);
  const stop = (options.find((o) => o.id === at) ?? options.find((o) => o.id === value))?.id;
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
    if (step === undefined || event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    event.stopPropagation();
    const radios = [...event.currentTarget.querySelectorAll<HTMLElement>('[role="radio"]')];
    const from = radios.indexOf(event.target as HTMLElement);
    const next = (from + step + radios.length) % radios.length;
    const option = options[next];
    radios[next].focus();
    setAt(option.id);
    if (!option.off && option.id !== value) choice.choose(option.id);
  };
  return (
    <div
      role="radiogroup"
      aria-labelledby={`${id}-label`}
      className={cn("place-stone-choice", joined && "place-stone-choice-joined")}
      onKeyDown={onKeyDown}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setAt(null);
      }}
    >
      <span id={`${id}-label`} className={joined ? "sr-only" : "place-stone-choice-label"}>
        {label}
      </span>
      {options.map((option, index) => {
        const drive = option.drive == null ? undefined : driveOf(option.drive);
        const off = option.off || null;
        return (
          // biome-ignore lint/a11y/useSemanticElements: a native radio that is disabled is skipped by the keys, and its reason with it.
          <button
            key={option.id}
            type="button"
            role="radio"
            className="place-stone-choice-option"
            aria-checked={option.id === value}
            aria-disabled={off !== null || undefined}
            aria-describedby={off === null ? undefined : `${id}-${index}`}
            tabIndex={option.id === (stop ?? options[0].id) ? 0 : -1}
            title={off ?? option.label}
            onClick={() => {
              if (off !== null) onOff(off);
              else if (option.id !== value) choice.choose(option.id);
            }}
          >
            {!joined && <span className="place-stone-choice-ring" aria-hidden />}
            {drive !== undefined && <DriveMark drive={drive} />}
            <span className="place-stone-choice-name">{option.label}</span>
            {off !== null && (
              <span id={`${id}-${index}`} hidden>
                {off}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

// ── The state ────────────────────────────────────────────────────────────────────────────────

/** Recorded time as a clock says it: `12:41`, `1:02:09`. */
export function clockFace(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  const two = (n: number) => String(n).padStart(2, "0");
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60];
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`;
}

/**
 * What is true now, in words, and a shape for each tone: a dot, a warning, two bars. A clock is
 * recorded time (`PlaceClock`), so its words are what it does; what warns keeps its own.
 */
function State({ reading }: { reading: PlaceReading }) {
  const { clock, tone } = reading;
  const now = useNow(clock !== undefined && clock.sinceMs !== null ? 1000 : null);
  const paused = clock !== undefined && clock.sinceMs === null;
  return (
    <p className="place-stone-state" data-tone={tone}>
      {tone === "live" && !paused ? (
        <span className="place-stone-state-dot" aria-hidden />
      ) : (
        <PlaceGlyph
          icon={tone === "warn" ? "warning" : paused ? "pause" : (reading.icon ?? "check")}
          className="place-stone-state-icon"
        />
      )}
      <span className="place-stone-state-words">
        {clock === undefined || tone === "warn" ? reading.text : paused ? "Paused" : "Recording"}
      </span>
      {clock !== undefined && (
        <span className="place-stone-state-clock">
          {clockFace(clock.baseMs + (clock.sinceMs === null ? 0 : now - clock.sinceMs))}
        </span>
      )}
    </p>
  );
}

/** A state the stone says by itself: what runs or needs the person. What is new is the rows'. */
const speaks = (reading: PlaceReading) =>
  reading.clock !== undefined || reading.tone === "live" || reading.tone === "warn";

/** The acts in one group, the main one last, where the hand ends. */
function ActsOf({ place, acts }: { place: PlaceVm; acts: Acts }) {
  const all = place.face.acts;
  if (all.length === 0) return null;
  const main = all.filter((act) => act.main);
  return (
    <div className={cn("place-stone-acts", main.length > 0 && "place-stone-acts-main")}>
      {[...all.filter((act) => !act.main), ...main].map((act) => (
        <ActButton key={act.id} act={act} id={act.id} acts={acts} />
      ))}
    </div>
  );
}

function Refusal({ acts }: { acts: Acts }) {
  // A new element each time: the same sentence twice is said twice.
  return acts.refusal === null ? null : (
    <p key={acts.refusal.at} className="place-stone-refusal" role="alert">
      <PlaceGlyph icon="warning" className="place-stone-state-icon" />
      <span>{acts.refusal.text}</span>
    </p>
  );
}

/**
 * A feature that answers an act by taking its control away (a notice marked seen, `New recording`
 * that asks where to) leaves the focus nowhere, and the next key goes to the page. It goes on where
 * the person was: to the row that took the place of theirs, to the choice now asked, else to
 * `[data-focus-home]`.
 */
function useKeptFocus(root: RefObject<HTMLElement | null>, rows: readonly PlaceRow[]) {
  const held = useRef<{ row: string | null; at: number } | null>(null);
  useLayoutEffect(() => {
    const el = root.current;
    const { activeElement } = document;
    if (held.current === null || el === null) return;
    if (activeElement !== null && activeElement !== document.body) return;
    const { row, at } = held.current;
    let next: HTMLElement | null | undefined;
    if (row === null) {
      next = el.querySelector<HTMLElement>(
        '.place-stone-choice:not(.place-stone-choice-joined) [tabindex="0"]',
      );
    } else {
      const drawn = [...el.querySelectorAll<HTMLElement>("[data-place-row]")];
      next = drawn.find((button) => button.dataset.placeRow === row);
      if (next === undefined && rows.some(({ id }) => id === row)) {
        // It was scrolled out of the list by hand: nothing was taken away.
        held.current = null;
        return;
      }
      next ??= drawn[Math.min(at, drawn.length - 1)];
    }
    (next ?? el.querySelector<HTMLElement>("[data-focus-home]"))?.focus();
  });
  return {
    onFocus: (event: FocusEvent<HTMLElement>) => {
      const own = event.target
        .closest("[data-index]")
        ?.querySelector<HTMLElement>("[data-place-row]");
      held.current = {
        row: own?.dataset.placeRow ?? null,
        at: [...event.currentTarget.querySelectorAll("[data-place-row]")].indexOf(own as Element),
      };
    },
    // A control taken from the page says no blur: only the person leaving does.
    onBlur: () => {
      held.current = null;
    },
  };
}

// ── The stone ────────────────────────────────────────────────────────────────────────────────

export interface PlaceStoneProps extends FromPlace {
  place: PlaceVm;
  bounds: Rect;
  /** The rock it is drawn on (`artSources`). */
  cutout: string;
  onlyFresh: boolean;
  onOnlyFresh(only: boolean): void;
  /** The pin control, or the question which flag to replace. */
  pin: ReactNode;
  /** The row the person came back to: marked until something else is chosen. */
  returnedTo: string | null;
  onRow(id: string): void;
}

/** Another place is another stone: nothing of one's selection, scroll or acts reaches the next. */
export function PlaceStone(props: PlaceStoneProps) {
  return <Stone key={props.place.id} {...props} />;
}

function Stone({
  place,
  bounds,
  cutout,
  onlyFresh,
  onOnlyFresh,
  pin,
  returnedTo,
  onRow,
  onTarget,
  driveOf,
}: PlaceStoneProps) {
  const { face, title } = place;
  const name = useId();
  const acts = useActs();
  // `null` until a row was chosen here; then the one chosen, or none after Escape.
  const [chosen, setChosen] = useState<{ row: string | null } | null>(null);
  const fresh = face.rows.filter((row) => row.fresh);
  // Nothing new is left once it was all seen: the stone shows what it holds.
  const only = onlyFresh && fresh.length > 0;
  const rows = only ? fresh : face.rows;

  const body = useRef<HTMLDivElement>(null);
  const focus = useKeptFocus(body, rows);
  const [view, read] = useScrolled(body);
  // What the column holds changes without its box changing.
  useLayoutEffect(read);

  return (
    <li
      className="journey-stone journey-stone-expanded place-stone"
      data-place="river"
      data-place-stone={place.id}
      data-placed=""
      style={bounds}
      onKeyDown={(event) => {
        if (event.key !== "Escape" || chosen === null || chosen.row === null) return;
        event.preventDefault();
        event.stopPropagation();
        setChosen({ row: null });
      }}
    >
      <CutOut name={cutout} className="journey-expanded-boulder" sizes="44vw" />
      <PlaceClothArt icon={place.icon} cloth={place.cloth} className="place-stone-cloth" />
      {/* biome-ignore lint/a11y/useSemanticElements: the place's name over all it says, not a form's fieldset. */}
      <div className="journey-face" role="group" aria-labelledby={name}>
        <div
          ref={body}
          className={cn(
            "place-stone-body",
            face.choices !== undefined &&
              face.choices.length > 0 &&
              face.acts.length > 0 &&
              "place-stone-asks",
            fades(view),
          )}
          onScroll={read}
          {...focus}
        >
          <div className="place-stone-head">
            <p className="journey-face-kicker place-stone-kicker">
              <PlaceGlyph icon={place.icon} className="place-stone-kicker-icon" />
              <span>On this device</span>
            </p>
            <div className="place-stone-pin">{pin}</div>
          </div>
          {/* The map puts the focus here when nothing on the stone had it. */}
          <h3
            id={name}
            className="place-stone-title"
            title={title}
            tabIndex={-1}
            data-focus-home=""
          >
            {title}
          </h3>
          {face.lead && (
            <p className="place-stone-lead" title={face.lead}>
              {face.lead}
            </p>
          )}
          {speaks(place.reading) && <State reading={place.reading} />}
          {face.choices?.map((choice) => (
            <Radios key={choice.id} choice={choice} driveOf={driveOf} onOff={acts.refuse} />
          ))}
          {(fresh.length > 0 || face.acts.length > 0) && (
            <div className="place-stone-steer">
              {fresh.length > 0 && (
                <Radios
                  joined
                  driveOf={driveOf}
                  onOff={acts.refuse}
                  choice={{
                    id: "fresh",
                    label: "Show",
                    value: only ? "new" : "all",
                    options: [
                      { id: "new", label: `New ${fresh.length}` },
                      { id: "all", label: `All ${face.rows.length}` },
                    ],
                    choose: (id) => onOnlyFresh(id === "new"),
                  }}
                />
              )}
              <ActsOf place={place} acts={acts} />
            </div>
          )}
          <Refusal acts={acts} />
          {rows.length > 0 ? (
            <PlaceRows
              // Another list, from its top.
              key={only ? "new" : "all"}
              label={`${title} entries`}
              rows={rows}
              width={bounds.width}
              returnedTo={chosen === null ? returnedTo : null}
              selected={chosen?.row ?? null}
              acts={acts}
              driveOf={driveOf}
              onTarget={onTarget}
              onSelect={(row) => {
                setChosen({ row });
                onRow(row);
              }}
            />
          ) : (
            face.empty && (
              <p className="place-stone-empty" role="status">
                {face.empty}
              </p>
            )
          )}
          {face.note && (
            <p className="place-stone-note" title={face.note}>
              {face.note}
            </p>
          )}
        </div>
      </div>
    </li>
  );
}

const NO_ROWS: readonly PlaceRow[] = [];

/**
 * The same feature on its own folder's stone: a strip above the folder's list, never over it. Two
 * lines at most, what is true and what can be done; the choices an act asks for stand between
 * them while it asks.
 */
export function PlaceStrip({
  place,
  pin,
  driveOf,
}: FromPlace & { place: PlaceVm; pin: ReactNode }) {
  const acts = useActs();
  const { face, reading } = place;
  const strip = useRef<HTMLDivElement>(null);
  const focus = useKeptFocus(strip, NO_ROWS);
  return (
    // biome-ignore lint/a11y/useSemanticElements: what the feature says on this stone, not a form's fieldset.
    <div
      ref={strip}
      role="group"
      aria-label={place.title}
      className="place-strip"
      data-place-strip={place.id}
      {...focus}
    >
      <div className="place-strip-says" tabIndex={-1} data-focus-home="">
        {(speaks(reading) || !face.lead) && <State reading={reading} />}
        {face.lead && (
          <p className="place-strip-lead" title={face.lead}>
            {face.lead}
          </p>
        )}
      </div>
      <div className="place-stone-pin">{pin}</div>
      {face.choices !== undefined && face.choices.length > 0 && (
        <div className="place-strip-choices">
          {face.choices.map((choice) => (
            <Radios key={choice.id} choice={choice} driveOf={driveOf} onOff={acts.refuse} />
          ))}
        </div>
      )}
      <ActsOf place={place} acts={acts} />
      <Refusal acts={acts} />
    </div>
  );
}

// ── The bank ─────────────────────────────────────────────────────────────────────────────────

/** The bank's rocks in turn, as the landscapes lay them (`slots.json`). */
const ROCKS = [
  { cutout: "rock-lichen", floor: "floor-fern" },
  { cutout: "rock-fern", floor: "floor-leaves" },
  { cutout: "rock-grass", floor: "floor-lichen" },
] as const;

/** Its neighbours on the right bank, in `boxes`' order. One without a box is not drawn. */
export function PlaceBank({
  links,
  boxes,
  onTarget,
  driveOf,
}: FromPlace & { links: readonly PlaceLink[]; boxes: readonly Rect[] }) {
  const move = (event: KeyboardEvent<HTMLElement>) => {
    const all = [
      ...(event.currentTarget.closest("ul")?.querySelectorAll<HTMLElement>("[data-place-link]") ??
        []),
    ];
    const to = {
      ArrowUp: all.indexOf(event.currentTarget) - 1,
      ArrowDown: all.indexOf(event.currentTarget) + 1,
      Home: 0,
      End: all.length - 1,
    }[event.key];
    if (to === undefined || event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    event.stopPropagation();
    all[to]?.focus();
  };
  return links.slice(0, boxes.length).map((link, index) => {
    const rock = ROCKS[index % ROCKS.length];
    const drive = link.drive == null ? undefined : driveOf(link.drive);
    const go = (event: MouseEvent) => {
      event.stopPropagation();
      onTarget(link.target);
    };
    return (
      // biome-ignore lint/a11y/useKeyWithClickEvents: the keys are the button's; the whole rock takes the pointer, as every stone's does.
      <li
        key={link.id}
        className="journey-stone place-link"
        data-place="right"
        data-placed=""
        style={boxes[index]}
        onClick={go}
      >
        <CutOut name={rock.cutout} className="journey-cutout" sizes="20vw" />
        <CutOut name={rock.floor} className="journey-floor" sizes="20vw" />
        <div className="journey-label" data-scrim="scrim">
          {/* Where the map has no room for the edge's name, the stone says it. */}
          <p className="place-link-verb" aria-hidden>
            {link.verb}
          </p>
          <h3 className="journey-title">
            <button
              type="button"
              className="journey-stone-button"
              data-place-link={link.id}
              onClick={go}
              onKeyDown={move}
            >
              <span className="sr-only">{link.verb}: </span>
              <PlaceGlyph icon={link.icon} className="journey-kind" />
              <span className="journey-title-text" title={link.title}>
                {link.title}
              </span>
            </button>
          </h3>
          {(link.detail || drive !== undefined) && (
            <p className="journey-counts place-link-detail">
              {drive !== undefined && (
                <>
                  <span className="sr-only">
                    in {drive.domain}
                    {link.detail && ", "}
                  </span>
                  <DriveMark drive={drive} />
                </>
              )}
              {link.detail && <span title={link.detail}>{link.detail}</span>}
            </p>
          )}
        </div>
      </li>
    );
  });
}

/** An edge between a feature's stone and a neighbour: `river-edges.tsx`'s, with its own name. */
export interface NamedEdge extends DrawnEdge {
  verb: string;
}

/** How much of a rock's width its words take: an edge ends where they begin. */
const FACE = 0.89;
const LABEL = 0.8;

/**
 * The edges from a feature's stone to its neighbours, in whatever unit the boxes are in: the edge
 * layer draws them when both are given in the stage's (`STAGE`). They leave the stone fanned out,
 * each half-way to its neighbour's height, so two never share a line; on a phone, where the bank
 * stands over the stone, they leave its top.
 */
export function bankEdges(
  links: readonly PlaceLink[],
  boxes: readonly Rect[],
  stoneBox: Rect,
): NamedEdge[] {
  const stone: Point = {
    x: stoneBox.left + stoneBox.width / 2,
    y: stoneBox.top + stoneBox.height / 2,
  };
  return links.slice(0, boxes.length).map((link, index) => {
    const box = boxes[index];
    const to: Point = { x: box.left + box.width / 2, y: box.top + box.height / 2 };
    const beside = box.left >= stone.x + stoneBox.width / 4;
    const lean = (from: number, towards: number, most: number) =>
      from + Math.max(-most, Math.min(most, (towards - from) / 2));
    const [near, far]: [Point, Point] = beside
      ? [
          {
            x: stone.x + (stoneBox.width * FACE) / 2,
            y: lean(stone.y, to.y, stoneBox.height * 0.35),
          },
          { x: to.x - (box.width * LABEL) / 2, y: to.y },
        ]
      : [
          {
            x: lean(stone.x, to.x, stoneBox.width * 0.35),
            y: to.y < stone.y ? stoneBox.top : stoneBox.top + stoneBox.height,
          },
          { x: to.x, y: to.y < stone.y ? box.top + box.height : box.top },
        ];
    // The arrow is at the end of the path.
    const [start, end] = link.inward ? [far, near] : [near, far];
    return {
      id: `place:${link.id}`,
      links: true,
      verb: link.verb,
      path: edgePath(start, end),
      middle: edgeMiddle(start, end),
    };
  });
}
