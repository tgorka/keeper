/**
 * A feature's stone (epic-journey-places, E06-REQ-10…14): on the river's large stone what it says,
 * what it does and what it holds; on the right bank what it is connected to, each edge named. Drawn
 * from a {@link PlaceVm} alone, so a new feature needs nothing here.
 *
 * The stone is the current stone's: its cut-out, scrim, type and list (`river.css`). What differs is
 * the feature's own cloth where the red flag stands, and a column that keeps to the middle of the
 * rock while it is short.
 */
import { ChevronLeft } from "lucide-react";
import {
  type ComponentType,
  type CSSProperties,
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { toast } from "sonner";
import { underDialog } from "@/lib/chord";
import type { DomainVm, GraphRiverEdgeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { savedWhen } from "@/lib/field-marks";
import {
  DRAWN_FACE,
  MULTI_STONE_FACE,
  type MultiStoneSpec,
  multiStoneRoom,
  OF_A_CONVERSATION,
  ofAView,
  roomAskWater,
  STONE_BAR_PX,
  type StoneNeeds,
  stoneRoom,
} from "@/lib/places/stone-room";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";
import { artSources } from "../art";
import { useCame } from "../came";
import { DriveMark } from "../drive-marks";
import {
  edgeMiddle,
  edgePath,
  type KeyAction,
  type Landscape,
  type PlacedStone,
  type Point,
  type Rect,
  uprightPath,
} from "../layout";
import type { DrawnEdge } from "../river-edges";
import type { PlacedRoomStone, WritingLayout } from "../writing-layout";
import { PlaceClothArt } from "./cloth";
import type {
  DrawnFaceProps,
  PlaceBodyProps,
  PlaceChoice,
  PlaceControl,
  PlaceFace,
  PlaceField,
  PlaceLink,
  PlaceReading,
  PlaceRow,
  PlaceSetting,
  PlaceTarget,
  PlaceVm,
  ThreadAt,
} from "./contract";
import { PlaceGlyph } from "./icons";
import { ActButton, type Acts, fades, PlaceRows, useActs, useNow, useScrolled } from "./place-row";

/** What stands on the map's own stones comes with the stone, not with the map. */
export { FolderRows } from "./folder-rows";
export { historyRows } from "./history-rows";
export { newSearch } from "./kept-search-stone";
export { askingFirst, searchesFace, settingsFace, withSettings } from "./own-faces";
export { pinsFace } from "./pins-stone";
export { standRoom } from "./room-stone";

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
      {sources.avif !== "" && <source type="image/avif" srcSet={sources.avif} sizes={sizes} />}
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
  /** The id of what else is said of it. */
  of?: string;
}

/**
 * One choice of a few, as a radio group: one stop for Tab, the arrow keys move and choose. An
 * option that cannot be chosen is still reached, so its reason is heard.
 */
function Radios({ choice, driveOf, onOff, joined = false, of }: RadiosProps) {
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
      aria-describedby={of}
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

/**
 * One line of text the person may give. While it has the focus what is typed stands: the feature
 * answers a letter by publishing again, which comes after the next one is typed.
 */
function Field({ field }: { field: PlaceField }) {
  const id = useId();
  const [typed, setTyped] = useState<string | null>(null);
  return (
    <div className="place-stone-field">
      <label htmlFor={id} className="place-stone-choice-label">
        {field.label}
      </label>
      <input
        {...field.typed}
        id={id}
        type="text"
        autoComplete="off"
        placeholder={field.placeholder}
        value={typed ?? field.value}
        onChange={(event) => {
          setTyped(event.target.value);
          field.change(event.target.value);
        }}
        onBlur={() => setTyped(null)}
        onKeyDown={(event) => {
          // A letter is the text's. Escape is the question's, and a chord is keeper's.
          if (event.key === "Escape" || event.ctrlKey || event.metaKey || event.altKey) return;
          event.stopPropagation();
        }}
      />
    </div>
  );
}

// ── Settings ─────────────────────────────────────────────────────────────────────────────────

interface ControlProps<K extends PlaceControl["kind"]> {
  control: Extract<PlaceControl, { kind: K }>;
  off: boolean;
  /** A change of it is on its way. */
  busy: boolean;
  /** The ids of its label, and of whose value it is and why it is off. */
  label: string;
  of: string;
  change(does: () => Promise<string | null>): Promise<void>;
}

/**
 * A number, taken when the person leaves it or presses Enter, and kept within its bounds. What is
 * typed stands until it was answered; Escape takes it back first, and only then leaves the settings.
 */
function NumberControl({ control, off, busy, label, of, change }: ControlProps<"number">) {
  const { value, unit, min, max } = control;
  const id = useId();
  const [typed, setTyped] = useState<string | null>(null);
  const take = () => {
    if (typed === null) return;
    const asked = typed.trim() === "" ? Number.NaN : Number(typed);
    const next = Math.min(max, Math.max(min, Math.round(asked)));
    if (Number.isNaN(next) || next === value) setTyped(null);
    else
      void change(() => control.put(next)).then(() =>
        setTyped((now) => (now === typed ? null : now)),
      );
  };
  return (
    <span className="place-setting-number">
      <input
        {...savedWhen(typed === null)}
        type="text"
        inputMode="numeric"
        autoComplete="off"
        aria-labelledby={`${label} ${id}`}
        aria-describedby={off ? of : `${of} ${id}-within`}
        aria-disabled={off || undefined}
        aria-busy={busy || undefined}
        readOnly={off}
        title={`${min} to ${max} ${unit}`}
        value={typed ?? String(value)}
        onChange={(event) => setTyped(event.target.value)}
        onBlur={take}
        onKeyDown={(event) => {
          if (event.ctrlKey || event.metaKey || event.altKey) return;
          if (event.key === "Escape") {
            if (typed === null) return;
            event.preventDefault();
            setTyped(null);
          } else if (event.key === "Enter") take();
          event.stopPropagation();
        }}
      />
      <span id={id}>{unit}</span>
      <span id={`${id}-within`} hidden>
        {min} to {max} {unit}
      </span>
    </span>
  );
}

function SwitchControl({ control, off, busy, label, of, change }: ControlProps<"switch">) {
  const { on } = control;
  return (
    <button
      type="button"
      role="switch"
      className="place-setting-switch"
      aria-checked={on}
      aria-labelledby={label}
      aria-describedby={of}
      aria-disabled={off || undefined}
      aria-busy={busy || undefined}
      onClick={(event) => {
        event.stopPropagation();
        // What it stands at is not settled while a change is on its way: a second press waits for it.
        if (!off && !busy) void change(() => control.turn(!on));
      }}
    >
      <span className="place-setting-knob" aria-hidden />
      <span aria-hidden>{on ? "On" : "Off"}</span>
    </button>
  );
}

/**
 * One setting: its name, whose value it is, and what changes it. A control that is off is still
 * reached by Tab, so that whose value it is, and why it cannot be changed, is heard there.
 */
function Setting({ setting, driveOf }: { setting: PlaceSetting } & Pick<FromPlace, "driveOf">) {
  const { label, value, control, layer } = setting;
  const id = useId();
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const turn = useRef(0);
  const here = useRef(false);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const change = async (does: () => Promise<string | null>) => {
    turn.current += 1;
    const mine = turn.current;
    setBusy(true);
    setRefusal(null);
    const said = await does().catch((raw: unknown) => {
      logFailure("river.place-setting")(raw);
      return syncErrorMessage(raw, "This setting could not be changed. Try again.");
    });
    // An older change that is answered later says nothing of the newer one.
    if (mine !== turn.current) return;
    setBusy(false);
    setRefusal(said);
    // The settings were closed meanwhile, and their row with them: it is said all the same.
    if (said !== null && !here.current) toast.error(`${label}: ${said}`);
  };
  const off = Boolean(setting.off);
  const shared = { off, busy, label: `${id}-label`, of: `${id}-of`, change };
  const drive = setting.drive == null ? undefined : driveOf(setting.drive);
  return (
    <li className="place-setting" data-setting={setting.id}>
      <span id={shared.label} className="place-setting-label">
        {drive !== undefined && <DriveMark drive={drive} />}
        {label}
      </span>
      {control === null && <span className="place-setting-value">{value}</span>}
      {control?.kind === "number" && <NumberControl control={control} {...shared} />}
      {control?.kind === "switch" && <SwitchControl control={control} {...shared} />}
      {control?.kind === "choice" && (
        <Radios
          joined
          driveOf={driveOf}
          onOff={() => {}}
          of={shared.of}
          choice={{
            ...control,
            id: setting.id,
            label,
            options: control.options.map((option) => ({ ...option, off: setting.off })),
            choose: (chosen) => {
              if (!busy) void change(() => control.choose(chosen));
            },
          }}
        />
      )}
      <p id={shared.of} className="place-setting-of">
        <span>{layer}</span>{" "}
        {setting.off && <span className="place-setting-off">{setting.off}</span>}
      </p>
      {refusal !== null && (
        <p className="place-stone-refusal" role="alert">
          <PlaceGlyph icon="warning" className="place-stone-state-icon" />
          <span>{refusal}</span>
        </p>
      )}
    </li>
  );
}

const asksFor = ({ choices, fields, settings }: PlaceFace) =>
  (choices?.length ?? 0) + (fields?.length ?? 0) + (settings?.length ?? 0) > 0;

/** What a place says to who does not see its lead change. */
function Heard({ face }: { face: PlaceFace }) {
  if (face.heard === undefined) return null;
  return (
    <p role="status" className="sr-only">
      {face.heard}
    </p>
  );
}

/** What a stone asks in place: its choices, then what may be written, or its settings. */
function Asked({
  face,
  driveOf,
  onOff,
}: { face: PlaceFace } & Pick<RadiosProps, "driveOf" | "onOff">) {
  return (
    <>
      {face.choices?.map((choice) => (
        <Radios key={choice.id} choice={choice} driveOf={driveOf} onOff={onOff} />
      ))}
      {face.fields?.map((field) => (
        <Field key={field.id} field={field} />
      ))}
      {face.settings !== undefined && face.settings.length > 0 && (
        <ul className="place-settings" aria-label="Settings">
          {face.settings.map((setting) => (
            <Setting key={setting.id} setting={setting} driveOf={driveOf} />
          ))}
        </ul>
      )}
    </>
  );
}

/**
 * While a feature asks something in place, the question can be taken back: `null` when none is, else
 * what does it. The focus then goes back to the act that asked, or to the stone — unless a `crumb`
 * sub-view owns its own row/scroll focus restoration (`skipFocusRestore`).
 */
function useQuestion(
  root: RefObject<HTMLElement | null>,
  cancel: PlaceFace["cancel"],
  acts: Acts,
  skipFocusRestore = false,
): (() => void) | null {
  const asked = useRef<string | null>(null);
  const open = useRef(false);
  const taken = useRef(false);
  useLayoutEffect(() => {
    const asks = cancel !== undefined;
    if (asks === open.current) return;
    open.current = asks;
    if (asks) {
      asked.current = acts.last.current;
      taken.current = false;
    } else if (taken.current && !skipFocusRestore) {
      const by = CSS.escape(asked.current ?? "");
      const act = root.current?.querySelector<HTMLElement>(`[data-act="${by}"]`);
      (act ?? root.current?.querySelector<HTMLElement>("[data-focus-home]"))?.focus();
    }
  });
  return cancel === undefined
    ? null
    : () => {
        taken.current = true;
        cancel();
      };
}

// ── The state ────────────────────────────────────────────────────────────────────────────────

/** Recorded time as a clock says it: `12:41`, `1:02:09`. */
export function clockFace(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  const two = (n: number) => String(n).padStart(2, "0");
  const [h, m, s] = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60];
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`;
}

/** How much of a loud moment each bar of the meter takes: the middle ones the most. */
const BARS = [0.42, 0.66, 0.88, 1, 0.8, 0.58, 0.36];

/**
 * How loud it is, beside the running clock: that something is heard, not a measure to read. It moves
 * by `level` alone (`places.css`), and not at all while paused or with Motion off.
 */
function Meter({ level, still }: { level: number; still: boolean }) {
  const loud = Math.max(0, Math.min(1, level));
  return (
    <span className="place-stone-meter" data-still={still ? "" : undefined} aria-hidden>
      {BARS.map((part) => (
        <span
          key={part}
          style={{ "--loud": (0.14 + 0.86 * loud * part).toFixed(2) } as CSSProperties}
        />
      ))}
    </span>
  );
}

/**
 * What is true now, in words, and a shape for each tone: a dot, a warning, two bars. A clock is
 * recorded time (`PlaceClock`), so its words are what it does; what warns keeps its own.
 */
function State({ reading, level }: { reading: PlaceReading; level: PlaceFace["level"] }) {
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
      {clock !== undefined && level != null && Number.isFinite(level) && (
        <Meter level={level} still={paused} />
      )}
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

/** The acts in one group: what takes a question back first, the main one last, where the hand ends. */
function ActsOf({
  place,
  acts,
  onCancel,
  onTarget,
}: {
  place: PlaceVm;
  acts: Acts;
  onCancel: (() => void) | null;
  onTarget?: (target: PlaceTarget) => void;
}) {
  const all = place.face.acts;
  if (all.length === 0 && onCancel === null) return null;
  const main = all.filter((act) => act.main);
  return (
    <div className={cn("place-stone-acts", main.length > 0 && "place-stone-acts-main")}>
      {onCancel !== null && (
        <button
          type="button"
          className="place-stone-act place-stone-act-quiet"
          onClick={(event) => {
            event.stopPropagation();
            onCancel();
          }}
        >
          {place.face.cancelLabel ?? (place.face.done ? "Done" : "Cancel")}
        </button>
      )}
      {[...all.filter((act) => !act.main), ...main].map((act) => (
        <ActButton key={act.id} act={act} id={act.id} acts={acts} onTarget={onTarget} />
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

/** Why something asked for from elsewhere was not done: for as long as the face says it, and beside no act's own. */
function RefusedElsewhere({ refused }: Pick<PlaceFace, "refused">) {
  return refused == null ? null : (
    <p key={refused.at} ref={toSight} className="place-stone-refusal" role="alert">
      <PlaceGlyph icon="warning" className="place-stone-state-icon" />
      <span>{refused.text}</span>
    </p>
  );
}

/** Nobody pressed anything on the stone: it may be scrolled, or its settings may be long. */
const toSight = (el: HTMLElement | null) => el?.scrollIntoView({ block: "nearest" });

/**
 * A feature that answers an act by taking its control away (a notice marked seen, `New recording`
 * that asks where to) leaves the focus nowhere, and the next key goes to the page. It goes on where
 * the person was: to the row that took the place of theirs, to the pin control, to what is asked
 * now, else to `[data-focus-home]`.
 */
function useKeptFocus(root: RefObject<HTMLElement | null>, rows: readonly PlaceRow[]) {
  const held = useRef<{ row: string | null; at: number; pin: boolean } | null>(null);
  useLayoutEffect(() => {
    const el = root.current;
    const { activeElement } = document;
    if (held.current === null || el === null) return;
    if (activeElement !== null && activeElement !== document.body) return;
    const { row, at, pin } = held.current;
    let next: HTMLElement | null | undefined;
    if (pin) {
      next = el.querySelector<HTMLElement>(".place-stone-pin button");
    } else if (row === null) {
      next = el.querySelector<HTMLElement>(
        '.place-stone-choice:not(.place-stone-choice-joined) [tabindex="0"], .place-stone-field input, .place-setting :is(input, [role="switch"], [tabindex="0"])',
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
        pin: event.target.closest(".place-stone-pin") !== null,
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
  /** Its rows are pressed with a finger. */
  touch?: boolean;
  /** The rock it is drawn on (`artSources`). */
  cutout: string;
  onlyFresh: boolean;
  onOnlyFresh(only: boolean): void;
  /** The pin control, or the question which flag to replace. */
  pin: ReactNode;
  /** The row the person came back to: marked until something else is chosen. */
  returnedTo: string | null;
  /** The row chosen on the stone; `null` when it was let go. */
  onRow(id: string | null): void;
  /** How the person had it when they left: read once, as the stone comes to stand. */
  kept?: KeptPlace | null;
  /** How they have it now, as either changes. It is called at every scroll: keep it, draw nothing. */
  onKept?(kept: KeptPlace): void;
}

/** What a visit keeps of a feature's stone: the row chosen on it, and how far its list is scrolled. */
export interface KeptPlace {
  row: string | null;
  top: number;
  /** What stood on a drawn face, though it had no name yet. Absent on every other stone. */
  at?: ThreadAt | typeof NAMELESS;
}

/** Escape, and not the one that ends a composed letter. */
const isEscape = (event: KeyboardEvent) =>
  event.key === "Escape" && !event.defaultPrevented && !event.nativeEvent.isComposing;

const NON_TYPING_INPUT_TYPES = new Set(["checkbox", "radio", "button", "submit", "reset"]);

/** Whether `target` is a typing/select field whose first Escape blurs it rather than leaving the view. */
const isTypingField = (target: EventTarget | null): target is HTMLElement => {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target.matches("textarea, select")) return true;
  if (target instanceof HTMLInputElement) {
    return !NON_TYPING_INPUT_TYPES.has(target.type.toLowerCase());
  }
  return false;
};

/** A press on the rock or its words, on nothing that does something of its own. */
const isBare = ({ target, currentTarget }: MouseEvent) =>
  target instanceof Element &&
  currentTarget.contains(target) &&
  target.closest(
    "button, input, textarea, select, label, a, .place-row, .place-stone-pin, .place-stone-surface",
  ) === null;

/** Loaded `PlaceFace.body` components cached by loader function so reopening a category has no flash. */
const BODY_CACHE = new WeakMap<NonNullable<PlaceFace["body"]>, ComponentType<PlaceBodyProps>>();

/** Lazy inline body rendered inside the ordinary `Stone` (never `DrawnStone`). */
function StoneBody({
  load,
  bodyKey,
  title,
  stone,
  onTarget,
}: PlaceBodyProps & {
  load: NonNullable<PlaceFace["body"]>;
  title: string;
  stone: RefObject<HTMLLIElement | null>;
}) {
  const [loaded, setLoaded] = useState<{
    loader: NonNullable<PlaceFace["body"]>;
    Component: ComponentType<PlaceBodyProps>;
  } | null>(() => {
    const cached = BODY_CACHE.get(load);
    return cached === undefined ? null : { loader: load, Component: cached };
  });
  const [failedLoader, setFailedLoader] = useState<NonNullable<PlaceFace["body"]> | null>(null);
  const failed = failedLoader === load;
  useCame(stone, loaded?.loader === load ? load : null, bodyKey, failed);

  useEffect(() => {
    if (loaded?.loader === load) return;
    const cached = BODY_CACHE.get(load);
    if (cached !== undefined) {
      setLoaded({ loader: load, Component: cached });
      setFailedLoader((prev) => (prev === load ? null : prev));
      return;
    }
    if (failed) return;
    let live = true;
    load().then(
      (Component) => {
        BODY_CACHE.set(load, Component);
        if (live) {
          setLoaded({ loader: load, Component });
          setFailedLoader((prev) => (prev === load ? null : prev));
        }
      },
      (raw: unknown) => {
        logFailure("river.place-body")(raw);
        if (live) setFailedLoader(() => load);
      },
    );
    return () => {
      live = false;
    };
  }, [load, loaded, failed]);

  if (loaded !== null && loaded.loader === load) {
    const Body = loaded.Component;
    return (
      // biome-ignore lint/a11y/noStaticElementInteractions: suppresses single-key map shortcuts bubbling from inline form controls
      <div
        className="dark room-river place-stone-surface"
        // Also of a menu or a question the body opened: they stand elsewhere on the page, and React brings
        // their keys here all the same. An arrow would leave the stone, and the question with it; so would
        // Alt with one, Alt with a flag's number and the mouse's own Back, which go on from the body itself.
        onKeyDown={(event) => {
          if (event.key === "Escape" || event.key === "Tab") return;
          const inside = event.currentTarget.contains(event.target as Node);
          if (inside && (event.ctrlKey || event.metaKey || event.altKey)) return;
          event.stopPropagation();
          // What the map did not take, a webview does by itself: it goes back in the page's own history.
          const steps = event.altKey && /^Arrow(Left|Right)$/.test(event.key);
          if (steps && !isTypingField(event.target)) event.preventDefault();
        }}
        onMouseUp={(event) => {
          if (event.button !== 3 && event.button !== 4) return;
          if (event.currentTarget.contains(event.target as Node)) return;
          event.preventDefault();
          event.stopPropagation();
        }}
      >
        <Body bodyKey={bodyKey} onTarget={onTarget} />
      </div>
    );
  }

  return (
    <div className="place-stone-body-state">
      <p className="place-stone-empty" role="status">
        {failed ? "This could not be loaded." : `Opening ${title}…`}
      </p>
      {failed && (
        <div className="place-stone-acts">
          <button type="button" className="place-stone-act" onClick={() => setFailedLoader(null)}>
            Try again
          </button>
        </div>
      )}
    </div>
  );
}

/** `All` only of all there is: a list of the newest is called that, and what belongs to one of them is none. */
const allLabel = ({ rows, total }: PlaceFace): string => {
  const listed = total === undefined ? rows.length : rows.filter(({ inset }) => !inset).length;
  return `${(total ?? listed) > listed ? "Newest" : "All"} ${listed}`;
};

/** Another place is another stone: nothing of one's selection, scroll or acts reaches the next. */
export function PlaceStone(props: PlaceStoneProps) {
  const { id, face } = props.place;
  return face.draw === undefined ? (
    <Stone key={id} {...props} />
  ) : (
    <DrawnStone key={id} {...props} draw={face.draw} />
  );
}

/** Around a drawn face: nothing on it scrolls, is chosen or is pinned by the map. */
const NEITHER = { row: null, top: 0 } as const;
const NAMELESS = { environmentId: null, threadId: null } as const;

/**
 * The stone of a face the feature draws itself (D-122). Until that has come the stone says so under the
 * place's title, and where it did not, that, with a way to try again; Escape leads off it all the while.
 */
function DrawnStone({
  place,
  bounds,
  cutout,
  onTarget,
  kept = null,
  onKept,
  draw,
}: PlaceStoneProps & { draw: NonNullable<PlaceFace["draw"]> }) {
  const { face, title } = place;
  const [Face, setFace] = useState<ComponentType<DrawnFaceProps> | null>(null);
  const [failed, setFailed] = useState(false);
  const stone = useRef<HTMLLIElement>(null);
  useCame(stone, Face, failed);
  // Also of one that is left before its face came, a visit knows that it was a drawn one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: as it comes to stand.
  useEffect(() => onKept?.({ ...NEITHER, at: kept?.at ?? NAMELESS }), []);
  /** The title that goes as the face comes had the keyboard: the face's own has it then. */
  const had = useRef(false);
  useLayoutEffect(() => {
    if (Face !== null && had.current) {
      stone.current
        ?.querySelector<HTMLElement>("[data-focus-home]")
        ?.focus({ preventScroll: true });
    }
  }, [Face]);
  useEffect(() => {
    if (Face !== null || failed) return;
    let here = true;
    draw().then(
      (came) => {
        if (!here) return;
        had.current = stone.current?.contains(document.activeElement) === true;
        setFace(() => came);
      },
      (raw: unknown) => {
        logFailure("river.place-face")(raw);
        if (here) setFailed(true);
      },
    );
    return () => {
      here = false;
    };
  }, [draw, Face, failed]);
  return (
    <li
      ref={stone}
      className="journey-stone journey-stone-expanded place-stone place-drawn"
      data-place="river"
      data-place-stone={place.id}
      data-placed=""
      style={bounds}
    >
      <CutOut name={cutout} className="journey-expanded-boulder" sizes="65vw" />
      <PlaceClothArt icon={place.icon} cloth={place.cloth} className="place-stone-cloth" />
      {/* biome-ignore lint/a11y/useSemanticElements: the place's name over all it says, not a form's fieldset. */}
      <div className="journey-face" role="group" aria-label={title}>
        {Face !== null ? (
          <Face
            title={title}
            links={face.links}
            note={face.note}
            Glyph={PlaceGlyph}
            onTarget={onTarget}
            kept={kept?.at?.threadId ? kept.at : null}
            onKept={(at) => onKept?.({ ...NEITHER, at: at ?? NAMELESS })}
          />
        ) : (
          <div className="place-stone-body">
            <h3 className="place-stone-title" title={title} tabIndex={-1} data-focus-home="">
              {title}
            </h3>
            <p className="place-stone-empty" role="status">
              {failed ? "This could not be loaded." : `Opening ${title}…`}
            </p>
            {failed && (
              <div className="place-stone-acts">
                <button type="button" className="place-stone-act" onClick={() => setFailed(false)}>
                  Try again
                </button>
              </div>
            )}
          </div>
        )}
      </div>
    </li>
  );
}

/** Half of the light switch at the house, whose middle is `house.left`, and some air beside it. */
const LIGHT_PX = 65;

/**
 * The layout of a map a drawn face stands on: a wider rock, and between it and the edges of the map what
 * is left for the bank and for the stone they came from. The flags, the house and its light stay where
 * they are, whole and in reach. Without the room for it the layout is handed back as it was.
 */
export function wide(
  layout: WritingLayout | null,
  size: { width: number; height: number },
  { face }: Pick<PlaceVm, "face">,
): WritingLayout | null {
  if (layout === null || face.draw === undefined) return layout;
  return widened(layout, size, OF_A_CONVERSATION);
}

/**
 * The same rock for a view of keeper's own that asks for `width` (and optional `height` floor,
 * preferred face width `prefer`, and multi-stone tiers `stones`, D-123). The bank is folded away
 * under it, so what stands there keeps the room it had. When `stones` is given, the widest fitting
 * multi-stone tier is tried first before falling back to a single rock. The layout comes back as
 * it was where the map has no such stone.
 */
export const forRoom = (
  layout: WritingLayout | null,
  size: { width: number; height: number },
  width: number,
  height?: number,
  prefer?: number,
  stones?: MultiStoneSpec,
): WritingLayout | null => {
  if (layout === null) return null;
  if (stones !== undefined) {
    const multi = widenedMulti(layout, size, stones);
    if (multi !== null) return multi;
  }
  return widened(layout, size, ofAView(width, height, prefer));
};

/**
 * Decorative rocks rendered under a multi-stone room (`D-123`): reuses the landscape's rock cutout
 * art with the same feathered face scrim as a single room stone, strictly `aria-hidden` and `inert`
 * so the River's water gaps remain live between stones.
 */
export function RoomStones({
  stones,
  cutout,
}: {
  stones: readonly PlacedRoomStone[];
  cutout: string;
}) {
  return (
    <ul className="journey-stones room-multi-stones" aria-hidden="true" inert>
      {stones.map((stone) => (
        <li
          key={stone.id}
          className="journey-stone journey-stone-expanded room-multi-stone"
          data-room-stone={stone.id}
          data-placed=""
          style={stone.rect}
        >
          <CutOut name={cutout} className="journey-expanded-boulder" sizes="33vw" />
          <div className="room-multi-face" />
        </li>
      ))}
    </ul>
  );
}

/**
 * One for each layout and what needs the room: a layout is another one with each size, and the map asks at every drawing. What
 * needs it is a part of the key, or a view would have a conversation's rock.
 */
const WIDE = new WeakMap<WritingLayout, Map<string, WritingLayout>>();
const WIDE_MULTI = new WeakMap<WritingLayout, WeakMap<MultiStoneSpec, WritingLayout | null>>();

function widenedMulti(
  layout: WritingLayout,
  size: { width: number; height: number },
  spec: MultiStoneSpec,
): WritingLayout | null {
  let made = WIDE_MULTI.get(layout);
  if (made === undefined) {
    made = new WeakMap();
    WIDE_MULTI.set(layout, made);
  }
  if (made.has(spec)) return made.get(spec) ?? null;
  const next = widenMulti(layout, size, spec);
  made.set(spec, next);
  return next;
}

/** Minimum width of the unfolded Ask conversation (`talk-bounds.ts`), for face clearance. */
const TALK_MIN_WIDTH = 300;
const TALK_MIN_GAP_PX = 6;

function widenMulti(
  layout: WritingLayout,
  size: { width: number; height: number },
  spec: MultiStoneSpec,
): WritingLayout | null {
  const { river, side, ask, house } = layout;
  if (river.height * MULTI_STONE_FACE.height < spec.height + STONE_BAR_PX) return null;
  const multi = multiStoneRoom(size, house.left + LIGHT_PX, spec);
  if (multi === null) return null;
  const placed: PlacedRoomStone[] = multi.rocks.map(({ id, left, width }) => ({
    id,
    rect: { left, top: river.top, width, height: river.height },
  }));
  const minLeft = Math.min(...multi.rocks.map((rock) => rock.left));
  const maxRight = Math.max(...multi.rocks.map((rock) => rock.left + rock.width));
  const bounds: Rect = {
    left: minLeft,
    top: river.top,
    width: maxRight - minLeft,
    height: river.height,
  };
  const water = roomAskWater(size.width, {
    left: minLeft,
    width: maxRight - minLeft,
    channel: multi.channel,
  });
  const last = multi.rocks[multi.rocks.length - 1];
  const lastFaceRight = last.left + last.width * (MULTI_STONE_FACE.left + MULTI_STONE_FACE.width);
  const talkClear =
    water !== null &&
    water.left + water.width - Math.max(TALK_MIN_WIDTH, water.width) - lastFaceRight >=
      TALK_MIN_GAP_PX;
  if (!talkClear || water === null) {
    return { ...layout, river: bounds, stones: placed, askBeside: false };
  }
  const askWidth = Math.min(310, water.width * 0.9);
  return {
    ...layout,
    river: bounds,
    stones: placed,
    side: { ...side, left: water.left, width: water.width },
    ask: {
      left: water.left + (water.width - askWidth) / 2,
      top: river.top + river.height - 64,
      width: askWidth,
      height: ask.height,
    },
    askBeside: true,
  };
}

function widened(
  layout: WritingLayout,
  size: { width: number; height: number },
  needs: StoneNeeds,
): WritingLayout {
  const made = WIDE.get(layout) ?? new Map<string, WritingLayout>();
  WIDE.set(layout, made);
  const key = [needs.width, needs.prefer ?? "", needs.height, needs.map, needs.bank].join();
  const known = made.get(key) ?? widen(layout, size, needs);
  made.set(key, known);
  return known;
}

function widen(
  layout: WritingLayout,
  size: { width: number; height: number },
  needs: StoneNeeds,
): WritingLayout {
  const { river, side, ask, parent, house } = layout;
  const room = stoneRoom(size, house.left + LIGHT_PX, needs);
  // An Inspector takes of the height too.
  const low = river.height * DRAWN_FACE.height < needs.height + STONE_BAR_PX;
  if (room === null || low) return layout;
  const { left, width, channel, bank } = room;
  if (needs.bank === 0) {
    const water = roomAskWater(size.width, room);
    if (water === null) {
      return { ...layout, river: { ...river, left, width }, askBeside: false };
    }
    const askWidth = Math.min(310, water.width * 0.9);
    return {
      ...layout,
      river: { ...river, left, width },
      side: { ...side, left: water.left, width: water.width },
      ask: {
        left: water.left + (water.width - askWidth) / 2,
        top: river.top + river.height - 64,
        width: askWidth,
        height: ask.height,
      },
      askBeside: true,
    };
  }
  const back = Math.min(255, left - 12);
  return {
    ...layout,
    river: { ...river, left, width },
    side: { ...side, left: left + width + channel, width: bank },
    parent: {
      ...parent,
      left: (left - back) / 2,
      width: back,
      height: Math.min(back * 0.79, river.height * 0.34),
    },
  };
}

function Stone({
  place,
  bounds,
  touch,
  cutout,
  onlyFresh,
  onOnlyFresh,
  pin,
  returnedTo,
  onRow,
  onTarget,
  driveOf,
  kept = null,
  onKept,
}: PlaceStoneProps) {
  const { face, title } = place;
  const name = useId();
  const acts = useActs();
  const [chosen, setChosen] = useState(kept?.row ?? null);
  // Until a row is chosen or let go here, the one the person came back to is marked.
  const [touched, setTouched] = useState(false);
  const fresh = face.rows.filter((row) => row.fresh);
  // Nothing new is left once it was all seen: the stone shows what it holds.
  const only = onlyFresh && fresh.length > 0;
  const rows = only ? fresh : face.rows;

  // One that left (a notice settled) is no longer there to be let go.
  const picked = face.rows.some(({ id }) => id === chosen) ? chosen : null;

  // The scroll is one list's: the other of `New` and `All` opens at its own top.
  const at = useRef({ row: chosen, top: kept?.top ?? 0, onlyFresh });
  const say = useRef(onKept);
  say.current = onKept;
  const keep = (row: string | null, top: number) => {
    const last = at.current;
    at.current = { row, top, onlyFresh };
    if (last.row !== row || last.top !== top) say.current?.({ row, top });
  };
  const choose = (row: string | null) => {
    setTouched(true);
    setChosen(row);
    keep(row, at.current.top);
    onRow(row);
  };

  const stone = useRef<HTMLLIElement>(null);
  useCame(stone, face.crumb, face.bodyKey, Boolean(face.settings));
  const body = useRef<HTMLDivElement>(null);
  const latestFace = useRef(face);
  latestFace.current = face;
  // Defer onLeave by one microtask so React StrictMode's synchronous mount→cleanup→remount
  // never wipes a pre-selected state (e.g. direct reveal onto a Settings stone category).
  const stoneMounted = useRef(true);
  useEffect(() => {
    stoneMounted.current = true;
    return () => {
      stoneMounted.current = false;
      queueMicrotask(() => {
        if (!stoneMounted.current) latestFace.current.onLeave?.();
      });
    };
  }, []);
  const wasCrumb = useRef<string | undefined>(undefined);
  const wasView = useRef<string | undefined>(undefined);
  const appliedReturnSeq = useRef<number>(face.returnTo?.seq ?? 0);
  const [announcement, setAnnouncement] = useState("");
  const [restoredRow, setRestoredRow] = useState<string | null>(null);
  const pendingReturn =
    face.crumb === undefined &&
    face.returnTo != null &&
    face.returnTo.seq !== appliedReturnSeq.current
      ? face.returnTo
      : null;

  const takeBack = useQuestion(
    body,
    face.cancel,
    acts,
    face.crumb !== undefined || wasCrumb.current !== undefined,
  );

  // Entry into a `crumb` sub-view focuses its back control ("All settings") and announces it;
  // returning to the top-level list restores the saved scroll offset and category row focus.
  // One whose name changes under the person (a room that was looked up) is still the same view.
  useLayoutEffect(() => {
    const prevCrumb = wasCrumb.current;
    const prevView = wasView.current;
    const view = face.crumb === undefined ? undefined : (face.bodyKey ?? face.crumb);
    wasCrumb.current = face.crumb;
    wasView.current = view;
    if (view !== undefined && view !== prevView) {
      if (body.current !== null) body.current.scrollTop = 0;
      stone.current
        ?.querySelector<HTMLElement>("[data-place-back], [data-focus-home]")
        ?.focus({ preventScroll: true });
      setAnnouncement(`${title}, ${face.crumb}`);
      return;
    }
    if (
      face.crumb === undefined &&
      face.returnTo != null &&
      face.returnTo.seq !== appliedReturnSeq.current
    ) {
      appliedReturnSeq.current = face.returnTo.seq;
      const { row: targetRow, top, bodyTop = 0 } = face.returnTo;
      at.current = { ...at.current, row: null, top };
      setChosen(null);
      setTouched(false);
      setRestoredRow(targetRow);
      const scroller = stone.current?.querySelector<HTMLElement>(".journey-face-scroller");
      if (scroller != null) scroller.scrollTop = top;
      if (body.current !== null) body.current.scrollTop = bodyTop;
      const by = CSS.escape(targetRow);
      // An act opens such a view too: then the focus is that act's again.
      const rowEl = stone.current?.querySelector<HTMLElement>(
        `[data-place-row="${by}"], [data-act="${by}"]`,
      );
      if (rowEl != null) {
        rowEl.focus({ preventScroll: true });
      } else {
        stone.current
          ?.querySelector<HTMLElement>("[data-focus-home]")
          ?.focus({ preventScroll: true });
      }
      const restoredTitle =
        face.rows.find((candidate) => candidate.id === targetRow)?.title ?? prevCrumb ?? title;
      setAnnouncement(restoredTitle);
    }
  }, [face.crumb, face.bodyKey, face.returnTo, face.rows, title]);

  const focus = useKeptFocus(body, rows);
  const drilled = face.crumb !== undefined;
  const asks = asksFor(face) && takeBack !== null && !drilled;
  const steers = face.acts.length > 0 || (!drilled && takeBack !== null);
  const [view, readView] = useScrolled(body);
  // While it asks, the acts stay in sight: whether something of the question is behind them now.
  const [covers, setCovers] = useState(false);
  const read = () => {
    readView();
    if (!asks) {
      setCovers(false);
      return;
    }
    const steer = body.current?.querySelector(".place-stone-asks > .place-stone-steer");
    const before = steer?.previousElementSibling?.getBoundingClientRect().bottom ?? 0;
    setCovers(steer != null && before > steer.getBoundingClientRect().top + 1);
  };
  // What the column holds changes without its box changing.
  useLayoutEffect(read);

  return (
    <li
      ref={stone}
      className="journey-stone journey-stone-expanded place-stone"
      data-place="river"
      data-place-stone={place.id}
      data-placed=""
      style={bounds}
      onKeyDown={(event) => {
        if (!isEscape(event)) return;
        if (
          !(event.target instanceof Node) ||
          stone.current?.contains(event.target) !== true ||
          underDialog()
        ) {
          return;
        }
        if (event.repeat) {
          event.preventDefault();
          event.stopPropagation();
          return;
        }
        if (
          event.target instanceof HTMLElement &&
          event.target.closest(".place-stone-surface") !== null &&
          isTypingField(event.target)
        ) {
          event.preventDefault();
          event.stopPropagation();
          event.target.blur();
          stone.current
            ?.querySelector<HTMLElement>("[data-focus-home]")
            ?.focus({ preventScroll: true });
          return;
        }
        if (takeBack !== null) takeBack();
        else if (picked !== null) choose(null);
        else return;
        event.preventDefault();
        event.stopPropagation();
      }}
      onClick={(event) => {
        if (picked !== null && isBare(event)) choose(null);
      }}
    >
      <CutOut name={cutout} className="journey-expanded-boulder" sizes="44vw" />
      <PlaceClothArt icon={place.icon} cloth={place.cloth} className="place-stone-cloth" />
      {/* biome-ignore lint/a11y/useSemanticElements: the place's name over all it says, not a form's fieldset. */}
      <div className="journey-face" role="group" aria-labelledby={name}>
        {drilled && (
          <div className="place-stone-subhead">
            <div className="place-stone-head">
              <p className="journey-face-kicker place-stone-kicker">
                <PlaceGlyph icon={place.icon} className="place-stone-kicker-icon" />
                <span>
                  {title} › {face.crumb}
                </span>
              </p>
              <div className="place-stone-pin">{pin}</div>
            </div>
            {takeBack !== null && (
              <div className="place-stone-back-bar">
                <button
                  type="button"
                  data-place-back=""
                  className="place-stone-act place-stone-act-quiet place-stone-back"
                  onClick={(event) => {
                    event.stopPropagation();
                    takeBack();
                  }}
                >
                  <ChevronLeft className="place-stone-act-icon" aria-hidden />
                  <span className="place-stone-act-label">
                    {face.cancelLabel ?? (face.done ? "Done" : "Cancel")}
                  </span>
                </button>
              </div>
            )}
            <h3
              id={name}
              className="place-stone-title"
              title={face.crumb}
              tabIndex={-1}
              data-focus-home=""
            >
              {face.crumb}
            </h3>
          </div>
        )}
        <div
          ref={body}
          className={cn(
            "place-stone-body",
            drilled && "place-stone-body-drilled",
            asks && "place-stone-asks",
            fades(view),
          )}
          onScroll={read}
          {...focus}
        >
          {!drilled && (
            <>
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
            </>
          )}
          {!drilled && face.lead && (
            <p className="place-stone-lead" title={face.lead}>
              {face.lead}
            </p>
          )}
          {!drilled && speaks(place.reading) && (
            <State reading={place.reading} level={face.level} />
          )}
          <Asked face={face} driveOf={driveOf} onOff={acts.refuse} />
          {(fresh.length > 0 || steers) && (
            <div className="place-stone-steer" data-covers={covers ? "" : undefined}>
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
                      { id: "all", label: allLabel(face) },
                    ],
                    choose: (id) => onOnlyFresh(id === "new"),
                  }}
                />
              )}
              <ActsOf
                place={place}
                acts={acts}
                onCancel={drilled ? null : takeBack}
                onTarget={onTarget}
              />
            </div>
          )}
          <Refusal acts={acts} />
          <RefusedElsewhere refused={face.refused} />
          {face.body !== undefined && (
            <StoneBody
              load={face.body}
              bodyKey={face.bodyKey}
              title={face.crumb ?? title}
              stone={stone}
              onTarget={(target, row) => {
                onRow(row);
                onTarget(target);
              }}
            />
          )}
          {rows.length > 0 ? (
            <PlaceRows
              // Another list, from its top.
              key={`${face.crumb ?? ""}:${only ? "new" : "all"}`}
              label={`${face.crumb ?? title} entries`}
              rows={rows}
              width={bounds.width}
              touch={touch}
              returnedTo={touched ? null : (pendingReturn?.row ?? restoredRow ?? returnedTo)}
              selected={picked}
              openAt={
                drilled
                  ? 0
                  : pendingReturn !== null
                    ? pendingReturn.top
                    : at.current.onlyFresh === onlyFresh
                      ? at.current.top
                      : 0
              }
              onTop={(top) => {
                if (!drilled) keep(at.current.row, top);
              }}
              acts={acts}
              driveOf={driveOf}
              onTarget={onTarget}
              onSelect={choose}
            />
          ) : (
            face.empty && (
              <p className="place-stone-empty" role="status">
                {face.empty}
              </p>
            )
          )}
          {/* Always there: a region is heard only when it stood before its words came. A stone with
              nothing to press answers nobody: its note is an age that ticks, and is not read out. */}
          <p
            className="place-stone-note"
            role={face.acts.length > 0 ? "status" : undefined}
            title={face.note || undefined}
          >
            {face.note}
          </p>
          {(drilled || announcement !== "") && (
            <p role="status" className="sr-only">
              {announcement}
            </p>
          )}
          <Heard face={face} />
        </div>
      </div>
    </li>
  );
}

const NO_ROWS: readonly PlaceRow[] = [];

/**
 * The same feature on its own folder's stone: a strip above the folder's list, never over it. What is
 * true and what can be done, a line each; what an act asks stands between them while it asks, and
 * takes the room it needs from the list. The feature's own rows are not here: `onAll` opens the stone
 * that has them. The features that are part of it are, a line each with what it says now.
 */
export function PlaceStrip({
  place,
  pin,
  driveOf,
  onTarget,
  onAll,
}: FromPlace & { place: PlaceVm; pin: ReactNode; onAll?: () => void }) {
  const acts = useActs();
  const { reading } = place;
  const face = useMemo(() => {
    const choices = place.face.choices?.filter(({ narrows }) => narrows !== true);
    return { ...place.face, choices };
  }, [place.face]);
  const strip = useRef<HTMLDivElement>(null);
  const takeBack = useQuestion(strip, face.crumb === undefined ? face.cancel : undefined, acts);
  const focus = useKeptFocus(strip, NO_ROWS);
  const parts = face.rows.filter(({ part }) => part !== undefined);
  return (
    // biome-ignore lint/a11y/useSemanticElements: what the feature says on this stone, not a form's fieldset.
    <div
      ref={strip}
      role="group"
      aria-label={place.title}
      className="place-strip"
      data-place-strip={place.id}
      data-asks={takeBack !== null ? "question" : asksFor(face) ? "" : undefined}
      onKeyDown={(event) => {
        if (takeBack === null || !isEscape(event)) return;
        event.preventDefault();
        event.stopPropagation();
        takeBack();
      }}
      {...focus}
    >
      <div className="place-strip-line place-strip-head">
        <div className="place-strip-says" tabIndex={-1} data-focus-home="">
          {/* A reading that is these drives' own is why it stands here. */}
          {(speaks(reading) || !face.lead || place.within !== undefined) && (
            <State reading={reading} level={face.level} />
          )}
          {face.lead && (
            <p className="place-strip-lead" title={face.lead}>
              {face.lead}
            </p>
          )}
        </div>
        <div className="place-stone-pin">{pin}</div>
      </div>
      <Heard face={face} />
      {/* Elsewhere the note is the whole stone's; of settings it says what could not be read. */}
      {face.settings !== undefined && face.note && (
        <p className="place-setting-note" role="status">
          {face.note}
        </p>
      )}
      {asksFor(face) && (
        <div className="place-strip-choices">
          <Asked face={face} driveOf={driveOf} onOff={acts.refuse} />
          {/* The bank here is the folder's own: what the settings lead to stands with them. */}
          {face.settings !== undefined &&
            face.links.map((link) => {
              const drive = link.drive == null ? undefined : driveOf(link.drive);
              return (
                <button
                  key={link.id}
                  type="button"
                  className="place-stone-act place-stone-act-quiet place-setting-link"
                  onClick={(event) => {
                    event.stopPropagation();
                    onTarget(link.target);
                  }}
                >
                  <PlaceGlyph icon={link.icon} className="place-stone-act-icon" />
                  <span className="sr-only">{link.verb}:</span>{" "}
                  <span className="place-stone-act-label">{link.title}</span>
                  {drive !== undefined && <DriveMark drive={drive} />}
                  <PlaceGlyph icon="arrow" className="place-stone-act-icon" />
                </button>
              );
            })}
        </div>
      )}
      {parts.length > 0 && (
        <ul className="place-strip-parts" aria-label={`What ${place.title} is made of`}>
          {parts.map(({ id, title, detail, icon, tone = "quiet", target }) => (
            <li key={id}>
              <button
                type="button"
                className="place-strip-part"
                data-tone={tone}
                onClick={(event) => {
                  event.stopPropagation();
                  if (target !== undefined) onTarget(target);
                }}
              >
                {icon !== undefined && <PlaceGlyph icon={icon} className="place-stone-act-icon" />}
                <span className="place-strip-part-name">{title}</span>
                <span className="place-strip-part-says">{detail}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {(face.acts.length > 0 || takeBack !== null || onAll !== undefined) && (
        <div className="place-strip-line place-strip-does">
          <ActsOf place={place} acts={acts} onCancel={takeBack} onTarget={onTarget} />
          {onAll !== undefined && (
            <button
              type="button"
              className="place-stone-act place-stone-act-quiet place-strip-all"
              title={`All of ${place.title}`}
              onClick={(event) => {
                event.stopPropagation();
                onAll();
              }}
            >
              <span className="place-stone-act-label">All of {place.title}</span>
              <PlaceGlyph icon="arrow" className="place-stone-act-icon" />
            </button>
          )}
        </div>
      )}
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

/** One neighbour on a feature's right bank. */
function BankLink({
  link,
  box,
  rock,
  onTarget,
  driveOf,
  onKeyDown,
}: FromPlace & {
  link: PlaceLink;
  box: Rect;
  rock: (typeof ROCKS)[number];
  onKeyDown(event: KeyboardEvent<HTMLElement>): void;
}) {
  const li = useRef<HTMLLIElement>(null);
  useCame(li, box.left, box.top);
  const drive = link.drive == null ? undefined : driveOf(link.drive);
  const go = (event: MouseEvent) => {
    event.stopPropagation();
    onTarget(link.target);
  };
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the keys are the button's; the whole rock takes the pointer, as every stone's does.
    <li
      ref={li}
      className="journey-stone place-link"
      data-place="right"
      data-placed=""
      style={box}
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
            onKeyDown={onKeyDown}
          >
            <span className="sr-only">{link.verb}: </span>
            <PlaceGlyph icon={link.icon} className="journey-kind" />
            <span className="journey-title-text" dir="auto" title={link.title}>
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
            {link.detail && (
              <span className="place-link-said" dir="auto" title={link.detail}>
                {link.detail}
              </span>
            )}
          </p>
        )}
      </div>
    </li>
  );
}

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
  return links
    .slice(0, boxes.length)
    .map((link, index) => (
      <BankLink
        key={link.id}
        link={link}
        box={boxes[index]}
        rock={ROCKS[index % ROCKS.length]}
        onTarget={onTarget}
        driveOf={driveOf}
        onKeyDown={move}
      />
    ));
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
  placeStone?: string,
): DrawnEdge[] {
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
    const endId = placeStone === undefined ? undefined : `${placeStone}:link:${link.id}`;
    return {
      id: `place:${link.id}`,
      links: true,
      name: link.verb,
      path: (beside ? edgePath : uprightPath)(start, end),
      middle: edgeMiddle(start, end),
      ...(endId === undefined
        ? {}
        : link.inward
          ? { from: endId, to: placeStone }
          : { from: placeStone, to: endId }),
    };
  });
}

/** Placement of a feature's stone and its neighbours in the river. */
export function placePlacement(
  waiting: readonly PlacedStone[],
  neighbours: number,
  slotCount: number,
  landscape: Pick<Landscape, "river" | "right">,
  placeStoneVm: GraphRiverStoneVm,
  placeStoneId: string,
  neighbourId: (at: number) => string,
) {
  return {
    placed: [
      { stone: placeStoneVm, place: "river" as const, slot: landscape.river },
      ...waiting,
      ...Array.from({ length: Math.min(neighbours, slotCount) }, (_, i) => ({
        stone: {
          ...placeStoneVm,
          node: { ...placeStoneVm.node, id: neighbourId(i) },
          role: "child" as const,
          bank: placeStoneId,
        },
        place: "right" as const,
        slot: landscape.right[i],
      })),
    ],
    effectiveBank: undefined,
    effectiveEdges: [] as GraphRiverEdgeVm[],
    maxScrollOffset: 0,
    currentScrollOffset: 0,
  };
}

/** Whether a captured `place:` edge still matches a live bank link (id, verb, direction, and endpoints). */
export function hasPlaceEdge(
  edge: Pick<DrawnEdge, "id" | "name" | "from" | "to">,
  place: PlaceVm | null,
  placeStone: string,
): boolean {
  const live = place?.face.links.find((link) => `place:${link.id}` === edge.id);
  if (live === undefined || live.verb !== edge.name) return false;
  const endId = `${placeStone}:link:${live.id}`;
  return live.inward
    ? edge.from === endId && edge.to === placeStone
    : edge.from === placeStone && edge.to === endId;
}

export interface PlaceStoneKeyHost {
  map: HTMLElement | null;
  inspectorOpen: boolean;
  hasSaved: boolean;
  filed: boolean;
  setInspector(open: boolean): void;
  fileBack(): void;
  toUnder(): void;
}

/** A key on the map while a feature's stone is in the river; whether it was that stone's. */
export function onPlaceStoneKey(
  event: KeyboardEvent<HTMLElement>,
  key: KeyAction["type"],
  target: HTMLElement,
  host: PlaceStoneKeyHost,
): boolean {
  switch (key) {
    case "open":
      // On the stone the person came from; everything else here presses itself.
      return target.dataset.stoneButton === undefined;
    case "parent":
    case "deselect":
      event.preventDefault();
      // An open inspector closes first, as on the map.
      if (key === "deselect" && host.inspectorOpen && host.hasSaved) host.setInspector(false);
      else if (host.filed) host.fileBack();
      else host.toUnder();
      return true;
    case "first-child":
      event.preventDefault();
      host.map?.querySelector<HTMLElement>("[data-place-link]")?.focus();
      return true;
    case "move":
      event.preventDefault();
      host.map?.querySelector<HTMLElement>("[data-place-row]")?.focus();
      return true;
    case "inspector":
      // A saved feature stone uses the map's own I (through `onceSure`); an unsaved one swallows it.
      return !host.hasSaved;
    case "new-window":
      return true;
    default:
      return false;
  }
}
