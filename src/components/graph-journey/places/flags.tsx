/**
 * The pinned places: a cloth flag each, on the bank wherever the person walks (epic-journey-places,
 * E06-REQ-01…04, E06-REQ-11). The cloth and the name go there; the reading says what is true now and
 * may do one safe thing without leaving.
 *
 * A flag is planted, not laid over: a mossed rock of the river's own cut-outs, a wooden staff in it,
 * and the same feathered scrim under the words as on every stone. On a phone the cloths alone stand
 * in one row over the bottom bar.
 */
import { MapPin, Pin } from "lucide-react";
import {
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { useLongPress } from "@/hooks/use-long-press";
import { artSources } from "../art";
import { PlaceClothArt } from "./cloth";
import type { PlaceClock, PlaceCloth, PlaceIcon, PlaceReading, PlaceTone } from "./contract";
import { PlaceGlyph } from "./icons";
import type { FlagBox } from "./slots";

export interface Flag {
  slot: number;
  /** Stable while the pin is. */
  key: string;
  title: string;
  icon: PlaceIcon;
  cloth: PlaceCloth;
  reading: PlaceReading;
  /** The person stands there now. */
  here: boolean;
  /** Why it cannot be opened (its node is gone, its drive is not here), else `null`. */
  away: string | null;
}

export interface PlaceFlagsProps {
  /** By slot; `null` is an empty one, which draws nothing. */
  flags: readonly (Flag | null)[];
  boxes: readonly (FlagBox | null)[];
  /** The person's Motion: cloth sways and the live dot breathes only while it is on. */
  motion: boolean;
  onGo(slot: number): void;
  /** The reading was pressed and has no act of its own. */
  onReading(slot: number): void;
  onMenu(event: MouseEvent<HTMLElement>, slot: number): void;
}

// ── The clock ────────────────────────────────────────────────────────────────────────────────

/** Who shows a running clock: one interval for all of them, none while nobody can see it. */
const ticking = new Set<() => void>();
let beat: number | null = null;

function keepTime(): void {
  const wanted = ticking.size > 0 && document.visibilityState !== "hidden";
  if (wanted === (beat !== null)) return;
  if (beat !== null) {
    window.clearInterval(beat);
    beat = null;
    return;
  }
  beat = window.setInterval(() => {
    for (const tick of ticking) tick();
  }, 1000);
}

/** Back on screen: the clocks say the time at once, then go on. */
function onVisibility(): void {
  keepTime();
  if (beat !== null) for (const tick of ticking) tick();
}

function onTick(tick: () => void): () => void {
  if (ticking.size === 0) document.addEventListener("visibilitychange", onVisibility);
  ticking.add(tick);
  keepTime();
  return () => {
    ticking.delete(tick);
    keepTime();
    if (ticking.size === 0) document.removeEventListener("visibilitychange", onVisibility);
  };
}

const still = () => () => {};

/** `12:41`, and `1:02:09` once it is an hour. */
export function clockText({ baseMs, sinceMs }: PlaceClock, now: number): string {
  const run = sinceMs === null ? 0 : Math.max(0, now - sinceMs);
  const seconds = Math.floor((baseMs + run) / 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  const minutes = Math.floor(seconds / 60) % 60;
  const hours = Math.floor(seconds / 3600);
  return hours > 0
    ? `${hours}:${two(minutes)}:${two(seconds % 60)}`
    : `${minutes}:${two(seconds % 60)}`;
}

/** The one text a tick renders again. */
function Clock({ clock }: { clock: PlaceClock }) {
  const text = useSyncExternalStore(clock.sinceMs === null ? still : onTick, () =>
    clockText(clock, Date.now()),
  );
  return <span className="place-digits">{text}</span>;
}

// ── A flag ───────────────────────────────────────────────────────────────────────────────────

/** How long a refusal stays at its flag. */
const SAID_MS = 6_000;

/** The ground each slot has, of the river's own cut-outs: a rock, and what grows at its foot. */
export const GROUND: readonly { rock: string; floor: string | null }[] = [
  { rock: "rock-grass", floor: "floor-leaves" },
  { rock: "rock-fern", floor: "floor-lichen" },
  { rock: "rock-lichen", floor: "floor-fern" },
  { rock: "rock-grass", floor: "floor-pine" },
  // The near bank's stands in the water, with its own ripples.
  { rock: "rock-water", floor: null },
];
/** A compact flag's two lines need a block under them, not a slope. */
export const LOW_ROCK = "rock-lichen";

function Art({ name, className }: { name: string; className: string }) {
  const sources = artSources(name);
  if (sources === null) return null;
  return (
    <picture className={className} aria-hidden>
      <source type="image/avif" srcSet={sources.avif} sizes="22vw" />
      <source type="image/webp" srcSet={sources.webp} sizes="22vw" />
      <img src={sources.fallback} alt="" decoding="async" draggable={false} />
    </picture>
  );
}

/** Two lines beside the cloth, or the reading alone. */
const hasName = (box: FlagBox) =>
  box.form === "full" || (box.form === "compact" && box.height >= 48);

const spoken = ({ text, act }: PlaceReading) =>
  act === undefined ? text : `${text}. ${act.label}`;

/** What the reading shows: its mark, its words or its clock, and what a press does. */
function Reading({ reading, roomy }: { reading: PlaceReading; roomy: boolean }) {
  const { tone, text, clock, act } = reading;
  const running = clock !== undefined && clock.sinceMs !== null;
  return (
    <>
      {running || (tone === "live" && clock === undefined) ? (
        <span className="place-dot" />
      ) : tone === "warn" ? (
        <PlaceGlyph icon="warning" className="place-glyph" />
      ) : (
        clock === undefined &&
        reading.icon !== undefined && <PlaceGlyph icon={reading.icon} className="place-glyph" />
      )}
      {clock === undefined ? (
        <span className="place-text">{text}</span>
      ) : (
        <span className="place-text">
          {!running && roomy && "Paused "}
          <Clock clock={clock} />
        </span>
      )}
      {act?.icon !== undefined && (
        <span className="place-act">
          <PlaceGlyph icon={act.icon} />
        </span>
      )}
    </>
  );
}

/** What a node that is gone, or whose drive is not here, says in place of its reading. */
const AWAY: PlaceReading = { tone: "quiet", text: "Not here now" };

function PlaceFlag({
  flag,
  box,
  onGo,
  onReading,
  onMenu,
  press,
}: Pick<PlaceFlagsProps, "onGo" | "onReading" | "onMenu"> & {
  flag: Flag;
  box: FlagBox;
  press: ReturnType<typeof useLongPress>;
}) {
  const { slot, title, away, here } = flag;
  const reading = away === null ? flag.reading : AWAY;
  const { act } = reading;
  const says = useId();
  const [said, setSaid] = useState<string | null>(null);
  const clearing = useRef<number | undefined>(undefined);
  const busy = useRef(false);
  useEffect(() => () => window.clearTimeout(clearing.current), []);

  const say = (sentence: string | null) => {
    window.clearTimeout(clearing.current);
    setSaid(sentence);
    if (sentence !== null) clearing.current = window.setTimeout(() => setSaid(null), SAID_MS);
  };

  /** Not here: says why, and its menu offers to take the flag down. */
  const refuse = (event: MouseEvent<HTMLElement>, why: string) => {
    say(why);
    onMenu(event, slot);
  };

  const go = (event: MouseEvent<HTMLButtonElement>) => {
    if (away !== null) refuse(event, away);
    else if (here) event.currentTarget.focus();
    else onGo(slot);
  };

  const read = async (event: MouseEvent<HTMLButtonElement>) => {
    if (away !== null) return refuse(event, away);
    if (act === undefined) return onReading(slot);
    if (act.off) return say(act.off);
    // One at a time: a second press while the first is still on its way would undo it.
    if (busy.current) return;
    busy.current = true;
    try {
      say((await act.run()) ?? null);
    } catch {
      say(`${act.label} did not work.`);
    } finally {
      busy.current = false;
    }
  };

  const phone = box.form === "phone";
  const named = hasName(box);
  const { rock, floor } = GROUND[slot];
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the menu opens from either button in it
    <div
      className="place-flag"
      data-slot={slot}
      data-form={box.form}
      data-tone={reading.tone}
      data-here={here ? "" : undefined}
      data-away={away === null ? undefined : ""}
      style={
        {
          left: box.left,
          top: box.top,
          width: box.width,
          height: box.height,
          "--flag-h": `${box.height}px`,
        } as CSSProperties
      }
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        onMenu(event, slot);
      }}
      {...press}
    >
      {!phone && (
        <Art
          name={box.form === "compact" && floor !== null ? LOW_ROCK : rock}
          className="place-rock"
        />
      )}
      {!phone && floor !== null && <Art name={floor} className="place-floor" />}
      <button
        type="button"
        className="place-go"
        data-place-flag={slot}
        aria-label={`Go to ${title}`}
        aria-describedby={phone ? says : undefined}
        aria-current={here ? "location" : undefined}
        aria-keyshortcuts={`Alt+${slot + 1}`}
        title={title}
        onClick={go}
      >
        <PlaceClothArt icon={flag.icon} cloth={flag.cloth} />
        {phone && reading.tone !== "quiet" && (
          <span className="place-mark">
            {reading.tone === "warn" && <PlaceGlyph icon="warning" />}
          </span>
        )}
        {phone && (
          <span id={says} className="sr-only">
            {reading.text}
          </span>
        )}
      </button>
      {!phone && (
        <div className="place-words" data-lines={named ? 2 : 1}>
          {named && (
            // The cloth's own button says it; the name is a larger place to press.
            <span className="place-name" aria-hidden>
              {here && <MapPin className="place-here" />}
              <span>{title}</span>
            </span>
          )}
          <button
            type="button"
            className="place-reading"
            aria-label={spoken(reading)}
            aria-disabled={act?.off ? true : undefined}
            title={spoken(reading)}
            onClick={read}
          >
            <Reading reading={reading} roomy={box.width >= 168} />
          </button>
        </div>
      )}
      {said !== null && (
        <p className="place-said" role="alert">
          {said}
        </p>
      )}
    </div>
  );
}

/** The row's own ground on a phone: a dark strip from its first cloth to its last. */
function Tray({ boxes }: { boxes: readonly FlagBox[] }) {
  const left = Math.min(...boxes.map((box) => box.left));
  const right = Math.max(...boxes.map((box) => box.left + box.width));
  const [{ top, height }] = boxes;
  return (
    <div
      className="place-tray"
      aria-hidden
      style={{ left: left - 4, top: top - 2, width: right - left + 8, height: height + 4 }}
    />
  );
}

/** Says aloud that a quiet place now needs the person, and nothing else a reading does. */
function useWarning(flags: readonly (Flag | null)[]): string {
  const [said, setSaid] = useState("");
  const tones = useRef(new Map<string, PlaceTone>());
  useEffect(() => {
    const before = tones.current;
    const up = flags.filter((flag) => flag !== null);
    tones.current = new Map(up.map(({ key, reading }) => [key, reading.tone]));
    const warns = up.filter(({ reading }) => reading.tone === "warn");
    const turned = warns.filter(({ key }) => before.get(key) === "quiet");
    if (turned.length > 0) {
      setSaid(turned.map(({ title, reading }) => `${title}: ${reading.text}`).join(". "));
    } else if (warns.length === 0) {
      // Settled: the same words are news again the next time.
      setSaid("");
    }
  }, [flags]);
  return said;
}

export function PlaceFlags({ flags, boxes, motion, onGo, onReading, onMenu }: PlaceFlagsProps) {
  const press = useLongPress();
  const warning = useWarning(flags);
  const up = flags.flatMap((flag, slot) => {
    const box = boxes[slot];
    return flag !== null && box != null ? [{ flag, box }] : [];
  });
  if (up.length === 0) return null;
  const row = up.map(({ box }) => box).filter((box) => box.form === "phone");
  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of places on a map, not a form's fieldset.
    <div
      role="group"
      aria-label="Pinned places"
      className="place-flags"
      data-motion={motion ? "on" : "off"}
    >
      {row.length > 0 && <Tray boxes={row} />}
      {up.map(({ flag, box }) => (
        <PlaceFlag
          key={`${flag.slot} ${flag.key}`}
          flag={flag}
          box={box}
          onGo={onGo}
          onReading={onReading}
          onMenu={onMenu}
          press={press}
        />
      ))}
      <p className="sr-only" role="status">
        {warning}
      </p>
    </div>
  );
}

// ── On the current stone ─────────────────────────────────────────────────────────────────────

export interface PinButtonProps {
  title: string;
  pinned: boolean;
  onToggle(): void;
}

/** On the current stone: put its flag up, or take it down. */
export function PinButton({ title, pinned, onToggle }: PinButtonProps) {
  const label = pinned ? `Pinned. Take the flag of ${title} down` : `Pin ${title}`;
  return (
    <button
      type="button"
      className="place-pin"
      data-pinned={pinned ? "" : undefined}
      aria-label={label}
      title={label}
      onClick={(event) => {
        // The whole stone is one large button under it.
        event.stopPropagation();
        onToggle();
      }}
    >
      <Pin aria-hidden />
      <span>{pinned ? "Pinned" : "Pin"}</span>
    </button>
  );
}

export interface ReplaceFlagProps {
  /** What is being pinned. */
  title: string;
  flags: readonly (Flag | null)[];
  onReplace(slot: number): void;
  onCancel(): void;
}

/** Every slot is taken: which flag gives its place. Stands on the current stone. */
export function ReplaceFlag({ title, flags, onReplace, onCancel }: ReplaceFlagProps) {
  const heading = useId();
  const first = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // The question is asked because of a press: the answer is the next one.
    const asked = document.activeElement;
    first.current?.focus();
    return () => {
      if (asked instanceof HTMLElement && asked.isConnected) asked.focus();
    };
  }, []);
  const onKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // Escape answers this question only: the map's own ladder starts after it.
      event.preventDefault();
      event.stopPropagation();
      onCancel();
    },
    [onCancel],
  );
  const up = flags.flatMap((flag, slot) => (flag === null ? [] : [{ flag, slot }]));
  return (
    // biome-ignore lint/a11y/useSemanticElements: a question's answers, not a form's fieldset.
    <div role="group" aria-labelledby={heading} className="place-replace" onKeyDown={onKeyDown}>
      <p id={heading} className="place-replace-ask">
        All five flags are up. Which one gives its place to {title}?
      </p>
      <ul>
        {up.map(({ flag, slot }, i) => (
          <li key={flag.key}>
            <button
              ref={i === 0 ? first : undefined}
              type="button"
              aria-label={`Replace ${flag.title}`}
              title={flag.title}
              onClick={(event) => {
                event.stopPropagation();
                onReplace(slot);
              }}
            >
              <PlaceClothArt icon={flag.icon} cloth={flag.cloth} />
              <span>{flag.title}</span>
            </button>
          </li>
        ))}
      </ul>
      <button
        type="button"
        className="place-pin"
        onClick={(event) => {
          event.stopPropagation();
          onCancel();
        }}
      >
        Cancel
      </button>
    </div>
  );
}
