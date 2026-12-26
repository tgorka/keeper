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
import { type LongPressDetail, useLongPress } from "@/hooks/use-long-press";
import { artSources } from "../art";
import type { Rect } from "../layout";
import { ReferenceMark, type Referring, referenceWords } from "../reference";
import { PlaceClothArt } from "./cloth";
import type {
  PlaceClock,
  PlaceCloth,
  PlaceIcon,
  PlaceReading,
  PlaceTone,
  PlaceVm,
} from "./contract";
import { PlaceGlyph } from "./icons";
import type { FlagBox } from "./slots";

export interface Flag {
  slot: number;
  /** Stable while the pin is. */
  key: string;
  title: string;
  /** The node it is of, once that was read. */
  node?: Referring;
  icon: PlaceIcon;
  cloth: PlaceCloth;
  reading: PlaceReading;
  /** The person stands there now. */
  here: boolean;
  /** Why it cannot be opened (its node is gone, its drive is not here), else `null`. */
  away: string | null;
}

export interface PlaceFlagsProps {
  pins?: { place: PlaceVm; box: Rect; here: boolean; go(): void };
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

/**
 * The release that ends a hold is no press: where the menu came up under the finger, it would choose
 * an entry. The next click is swallowed, unless something else was pressed first or it does not come.
 */
function ignoreRelease(flag: HTMLElement): void {
  let timer: number | undefined;
  const over = () => {
    window.clearTimeout(timer);
    window.removeEventListener("click", onClick, true);
    window.removeEventListener("pointerdown", over, true);
    window.removeEventListener("keydown", over, true);
    window.removeEventListener("pointerup", onLift, true);
    window.removeEventListener("pointercancel", onLift, true);
  };
  const onClick = (event: globalThis.MouseEvent) => {
    over();
    // On the flag itself the hold's own handlers do it (`useLongPress`).
    if (event.target instanceof Node && flag.contains(event.target)) return;
    event.preventDefault();
    event.stopPropagation();
  };
  const onLift = () => {
    timer = window.setTimeout(over, 500);
  };
  window.addEventListener("click", onClick, true);
  window.addEventListener("pointerdown", over, true);
  window.addEventListener("keydown", over, true);
  window.addEventListener("pointerup", onLift, true);
  window.addEventListener("pointercancel", onLift, true);
}

/** A held cloth opens its menu, as a right click does, where the finger is. */
function holdMenu({ target, clientX, clientY }: LongPressDetail): void {
  ignoreRelease(target);
  target.dispatchEvent(
    new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX, clientY }),
  );
}

/** Two lines beside the cloth, or the reading alone. */
const hasName = (box: FlagBox) =>
  box.form === "full" || (box.form === "compact" && box.height >= 48);

const spoken = ({ text, act }: PlaceReading) =>
  act === undefined ? text : `${text}. ${act.label}`;

/** What the reading says: its mark, and its words or its clock. */
function Says({ reading, roomy }: { reading: PlaceReading; roomy: boolean }) {
  const { tone, text, clock, icon } = reading;
  const running = clock !== undefined && clock.sinceMs !== null;
  if (clock !== undefined) {
    return (
      <>
        {running ? (
          <span className="place-dot" />
        ) : (
          // In a narrow flag the word says it alone: it stays, the sign goes.
          tone === "warn" && roomy && <PlaceGlyph icon="warning" className="place-glyph" />
        )}
        <span className="place-text" role="timer">
          {!running && "Paused "}
          <Clock clock={clock} />
        </span>
      </>
    );
  }
  const glyph = tone === "warn" ? "warning" : icon;
  return (
    <>
      {tone === "live" ? (
        <span className="place-dot" />
      ) : (
        glyph !== undefined && <PlaceGlyph icon={glyph} className="place-glyph" />
      )}
      <span className="place-text">{text}</span>
    </>
  );
}

/** Moves a flag's sentence over the menu that opened with it, or under it where there is no room. */
function clearOfMenu(sentence: HTMLElement): void {
  sentence.style.translate = "";
  const menu = document.querySelector('[role="menu"]')?.getBoundingClientRect();
  if (menu === undefined) return;
  const own = sentence.getBoundingClientRect();
  const beside =
    own.right <= menu.left ||
    own.left >= menu.right ||
    own.bottom <= menu.top ||
    own.top >= menu.bottom;
  if (beside) return;
  const over = menu.top - 6 - own.bottom;
  const least = (sentence.closest(".journey-map")?.getBoundingClientRect().top ?? 0) + 8;
  sentence.style.translate = `0 ${own.top + over >= least ? over : menu.bottom + 6 - own.top}px`;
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
  const sentence = useRef<HTMLParagraphElement>(null);
  const clearing = useRef<number | undefined>(undefined);
  const busy = useRef(false);
  useEffect(() => () => window.clearTimeout(clearing.current), []);

  const say = (words: string | null) => {
    window.clearTimeout(clearing.current);
    setSaid(words);
    if (words !== null) clearing.current = window.setTimeout(() => setSaid(null), SAID_MS);
  };

  /** Not here: says why, and its menu offers to take the flag down. */
  const refuse = (event: MouseEvent<HTMLElement>, why: string) => {
    say(why);
    onMenu(event, slot);
    // Both are up before the next frame is drawn, and the menu has found its place by then.
    requestAnimationFrame(() => {
      if (sentence.current !== null) clearOfMenu(sentence.current);
    });
  };

  const go = (event: MouseEvent<HTMLButtonElement>) => {
    if (away !== null) refuse(event, away);
    else if (reading.press) reading.press();
    else if (here) event.currentTarget.focus();
    else onGo(slot);
  };

  const read = async (event: MouseEvent<HTMLButtonElement>) => {
    if (away !== null) return refuse(event, away);
    if (reading.press) return reading.press();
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
  const clocked = reading.clock !== undefined;
  const narrow = box.width <= 168 ? "" : undefined;
  const { rock, floor } = GROUND[slot];
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the menu opens from either button in it
    <div
      className="place-flag"
      data-slot={slot}
      data-place-pin={flag.key.startsWith("place:") ? flag.key.slice(6) : undefined}
      data-form={box.form}
      data-shaded={box.shaded ? "" : undefined}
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
          // Whose turn the breeze is (places.css).
          "--slot": slot,
        } as CSSProperties
      }
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        onMenu(event, slot);
      }}
      {...press}
    >
      <button
        type="button"
        className="place-go"
        data-place-flag={slot}
        aria-label={`Go to ${title}${referenceWords(flag.node)}`}
        aria-describedby={phone ? says : undefined}
        aria-current={here ? "location" : undefined}
        aria-keyshortcuts={`Alt+${slot + 1}`}
        title={title}
        onClick={go}
      >
        <PlaceClothArt icon={flag.icon} cloth={flag.cloth} />
        {flag.node !== undefined && <ReferenceMark node={flag.node} />}
        {phone && reading.tone !== "quiet" && (
          <span className="place-mark">
            {reading.tone === "warn" && <PlaceGlyph icon="warning" />}
          </span>
        )}
      </button>
      {/* After the button, whose state lights them (places.css); what lies on what is the z-index's. */}
      {!phone && (
        <Art
          name={box.form === "compact" && floor !== null ? LOW_ROCK : rock}
          className="place-rock"
        />
      )}
      {!phone && floor !== null && <Art name={floor} className="place-floor" />}
      {phone && (
        <span id={says} className="sr-only">
          {reading.text}
        </span>
      )}
      {!phone && (
        <div className="place-words" data-lines={named ? 2 : 1}>
          {named && (
            // The cloth's own button says it; the name is a larger place to press.
            <span className="place-name" aria-hidden>
              {here && <MapPin className="place-here" />}
              <span>{title}</span>
            </span>
          )}
          {/* A clock stands beside its button, not in it: a name that ticked would be read out again
              and again, and one that did not would say another time than the one shown. */}
          <span className={clocked ? "place-timed" : "contents"} data-narrow={narrow}>
            {clocked && <Says reading={reading} roomy={narrow === undefined} />}
            <button
              type="button"
              className="place-reading"
              aria-label={spoken(reading)}
              aria-disabled={act?.off ? true : undefined}
              title={spoken(reading)}
              onClick={read}
            >
              {!clocked && <Says reading={reading} roomy={narrow === undefined} />}
              {act?.icon !== undefined && (
                <span className="place-act">
                  <PlaceGlyph icon={act.icon} />
                </span>
              )}
            </button>
          </span>
        </div>
      )}
      {said !== null && (
        <p ref={sentence} className="place-said" role="alert">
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

/** Says aloud that a place now needs the person, whatever it said before, and nothing else a reading
 * does. A flag that goes up warning is seen by whoever put it there. */
function useWarning(flags: readonly (Flag | null)[]): string {
  const [said, setSaid] = useState("");
  const tones = useRef(new Map<string, PlaceTone>());
  useEffect(() => {
    const before = tones.current;
    const up = flags.filter((flag) => flag !== null);
    tones.current = new Map(up.map(({ key, reading }) => [key, reading.tone]));
    const warns = up.filter(({ reading }) => reading.tone === "warn");
    const turned = warns.filter(({ key }) => before.has(key) && before.get(key) !== "warn");
    if (turned.length > 0) {
      setSaid(turned.map(({ title, reading }) => `${title}: ${reading.text}`).join(". "));
    } else if (warns.length === 0) {
      // Settled: the same words are news again the next time.
      setSaid("");
    }
  }, [flags]);
  return said;
}

export function PlaceFlags({
  flags,
  boxes,
  pins,
  motion,
  onGo,
  onReading,
  onMenu,
}: PlaceFlagsProps) {
  const press = useLongPress({ onLongPress: holdMenu });
  const warning = useWarning(flags);
  const up = flags.flatMap((flag, slot) => {
    const box = boxes[slot];
    return flag !== null && box != null ? [{ flag, box }] : [];
  });
  if (up.length === 0 && !pins) return null;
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
      {pins && (
        <div
          className="place-flag"
          data-form="compact"
          data-here={pins.here ? "" : undefined}
          style={{ ...pins.box, "--flag-h": `${pins.box.height}px` } as CSSProperties}
        >
          <button
            type="button"
            className="place-go"
            aria-label={`${pins.place.title} ${pins.place.reading.text}`}
            onClick={pins.go}
            aria-current={pins.here ? "location" : undefined}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
            }}
          >
            <PlaceClothArt icon={pins.place.icon} cloth={pins.place.cloth} />
            <span className="place-words">
              <span className="place-name">{pins.place.title}</span>
              <span className="place-text">{pins.place.reading.text}</span>
            </span>
          </button>
          <Art name={LOW_ROCK} className="place-rock" />
        </div>
      )}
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

/** On the current stone: pin it, or unpin it. */
export function PinButton({ title, pinned, onToggle }: PinButtonProps) {
  const label = pinned ? `Pinned. Unpin ${title}` : `Pin ${title}`;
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
  /** What is to have a flag. */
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
