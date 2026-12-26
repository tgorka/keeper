import { type CSSProperties, useEffect, useRef } from "react";
import type { ToolId } from "@/lib/keeperbook/tools";
import type { PagePreferences } from "@/lib/keeperbook/ui/preferences";
import { cn } from "@/lib/utils";
import { ChromeButton } from "./chrome-button";
import { Icon, type IconName } from "./icons";
import { lookOf, pageColor } from "./look";
import { useRoving } from "./roving";
import { inkTitle } from "./tool-panels";

export const TOOL_NAMES: Readonly<Record<ToolId, string>> = {
  pen: "Pen",
  marker: "Highlighter",
  eraser: "Eraser",
  lasso: "Lasso",
  text: "Text",
  picture: "Picture",
  room: "Make room",
  hand: "Move page",
  pointer: "Pointer",
};

const TOOLS: readonly (ToolId & IconName)[] = [
  "pen",
  "marker",
  "eraser",
  "lasso",
  "text",
  "picture",
  "room",
];

export const PEN_ONLY = "Pen only";
export const PEN_ONLY_WORDS = "Fingers do nothing on the page. Use the pen, or Move page.";
/** The mark of what is in hand, or switched on. */
const TICK =
  "before:absolute before:left-px before:h-[18px] before:w-[3px] before:rounded-[3px] before:bg-primary before:content-['']";

/**
 * `page`: over the edge of the page. `along`: at the page's foot, lying, where it is too low to stand, and on a phone. `rock`:
 * beside the page, in a place the frame leaves for it.
 */
export type RailPlace = "page" | "along" | "rock";

const BUTTON = 44;
const LINE = 13;
const FRAME = 8;
/** The height the bar needs to stand whole. */
export const railHeight = ({
  penOnly,
  hands,
}: {
  readonly penOnly: boolean;
  readonly hands: boolean;
}): number =>
  (TOOLS.length + 3 + (penOnly ? 1 : 0) + (hands ? 1 : 0)) * BUTTON +
  (hands ? 2 : 1) * LINE +
  FRAME;

/** The dark ground of the River, whatever keeper's day is, and on it the night samples of the inks. */
const NIGHT = {
  ...lookOf(true).style,
  "--card": "color-mix(in srgb, var(--river-jade-deep) 25%, var(--place-dark))",
  "--secondary": "color-mix(in srgb, var(--foreground) 14%, var(--card))",
  "--accent": "var(--secondary)",
  "--border": "color-mix(in srgb, var(--foreground) 18%, transparent)",
} as CSSProperties;

export interface RailProps {
  readonly tool: ToolId;
  readonly preferences: PagePreferences;
  readonly side: "left" | "right";
  readonly place: RailPlace;
  /** Lying at the foot it keeps to its side, for zoom stands at the other one. */
  readonly aside?: boolean;
  /** The page's own header is above it. */
  readonly header: boolean;
  /** It stands on the River's stone. */
  readonly night: boolean;
  readonly hidden: boolean;
  readonly writable: boolean;
  /** `null` off the board; on it the rail is whole or folded to one square. */
  readonly board: "open" | "folded" | null;
  /** The switch is there: a pen or a finger was seen on this device. */
  readonly hands: boolean;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  onTool(tool: ToolId, button: HTMLElement): void;
  onPen(slot: number): void;
  onPenOnly(on: boolean): void;
  onUndo(): void;
  onRedo(): void;
  onLeaveBoard(): void;
  onUnfold(): void;
}

export function Rail(props: RailProps) {
  const { tool, preferences, side, place, aside = false, header, night, hidden } = props;
  const { writable, board, hands, canUndo, canRedo } = props;
  const along = place === "along";
  const ref = useRef<HTMLDivElement>(null);
  const onKeyDown = useRoving(ref);

  // In a short window the rail scrolls; the tool in hand stays in sight.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new tool or an opened rail is why it looks again
  useEffect(() => {
    const rail = ref.current;
    const active = rail?.querySelector<HTMLElement>("[data-active]");
    if (!rail || !active) return;
    const before = along ? active.offsetLeft - rail.scrollLeft : active.offsetTop - rail.scrollTop;
    // "Pen only" is pinned over the end of a lying bar.
    const pinned = along && hands ? BUTTON : 0;
    const after = along
      ? before + active.offsetWidth + pinned - rail.clientWidth
      : before + active.offsetHeight - rail.clientHeight;
    const by = before < 0 ? before : Math.max(0, after);
    if (along) rail.scrollLeft += by;
    else rail.scrollTop += by;
  }, [tool, board, along]);

  const frame = cn(
    "z-10 flex rounded-xl border border-border bg-card p-[3px] text-foreground transition-opacity duration-[120ms] ease-out [scrollbar-width:none] motion-reduce:transition-none",
    night && "dark",
    along
      ? [
          "absolute h-[52px] w-fit overflow-x-auto",
          aside ? (side === "left" ? "mr-auto" : "ml-auto") : "mx-auto",
          night
            ? "inset-x-1 bottom-1 max-w-[calc(100%-8px)]"
            : // At the foot of a phone. The buttons give up a little width there, so that all are seen.
              "[&>button]:min-w-8 [&>button]:shrink right-[calc(4px+var(--safe-right))] bottom-[calc(4px+var(--safe-bottom))] left-[calc(4px+var(--safe-left))] max-w-[calc(100%-8px-var(--safe-left)-var(--safe-right))]",
        ]
      : "w-[52px] flex-col overflow-y-auto",
    place === "rock" && "relative max-h-full",
    place === "page" && [
      "absolute",
      side === "left"
        ? "left-[calc(12px+var(--safe-left))]"
        : "right-[calc(12px+var(--safe-right))]",
      header
        ? "top-[calc(64px+var(--safe-top))] max-h-[calc(100%-76px-var(--safe-top)-var(--safe-bottom))]"
        : "top-[calc(12px+var(--safe-top))] max-h-[calc(100%-24px-var(--safe-top)-var(--safe-bottom))]",
    ],
    hidden && "pointer-events-none opacity-0",
  );

  if (board === "folded") {
    return (
      <div
        ref={ref}
        role="toolbar"
        aria-label="Writing tools"
        data-keeperbook-chrome=""
        className={frame}
        style={night ? NIGHT : undefined}
      >
        <ChromeButton label="Show tools" className="size-11 p-0" onClick={props.onUnfold}>
          <Icon name={tool} className="size-[22px]" />
        </ChromeButton>
      </div>
    );
  }
  const { penOnly } = preferences;
  const tools: readonly (ToolId & IconName)[] = [
    ...TOOLS,
    // No finger moves the page then, so the pen needs a way.
    ...(penOnly ? (["hand"] as const) : []),
    ...(board === null ? [] : (["pointer"] as const)),
  ];
  const line = (
    <div
      aria-hidden="true"
      className={cn(
        "shrink-0 bg-border",
        along ? "mx-1.5 my-[7px] h-[30px] w-px" : "mx-[7px] my-1.5 h-px w-[30px]",
      )}
    />
  );
  return (
    <div
      ref={ref}
      role="toolbar"
      aria-label="Writing tools"
      aria-orientation={along ? "horizontal" : "vertical"}
      data-keeperbook-chrome=""
      onKeyDown={onKeyDown}
      className={frame}
      style={night ? NIGHT : undefined}
    >
      {board !== null && (
        <ChromeButton label="Leave board" className="size-11 p-0" onClick={props.onLeaveBoard}>
          <Icon name="back" className="size-[22px]" />
        </ChromeButton>
      )}
      {tools.map((id) => (
        <ChromeButton
          key={id}
          label={TOOL_NAMES[id]}
          pressed={id === tool}
          data-tool={id}
          data-active={id === tool || undefined}
          disabled={!writable && id !== "pointer" && id !== "hand"}
          className={cn("relative size-11 p-0", id === tool && TICK)}
          onClick={(event) => props.onTool(id, event.currentTarget)}
        >
          <Icon name={id} className="size-[22px]" />
        </ChromeButton>
      ))}
      {line}
      {preferences.pens.map((pen, slot) => {
        const current = slot === preferences.pen;
        return (
          <ChromeButton
            // biome-ignore lint/suspicious/noArrayIndexKey: the slot is the pen's identity
            key={slot}
            label={`Pen ${slot + 1}, ${inkTitle(pen.ink)}, ${pen.width}`}
            pressed={tool === "pen" && current}
            disabled={!writable}
            className={cn(
              "relative size-11 flex-col gap-px p-0 hover:text-(--pen)",
              current &&
                "after:absolute after:right-[3px] after:bottom-1.5 after:size-[5px] after:rounded-full after:bg-current after:content-['']",
            )}
            style={{ color: pageColor(pen.ink), ["--pen" as string]: pageColor(pen.ink) }}
            onClick={() => props.onPen(slot)}
          >
            <svg aria-hidden="true" viewBox="0 0 26 16" className="size-auto h-4 w-[26px]">
              <path
                d="M3 12Q9 0 13 8T23 4"
                fill="none"
                stroke="currentColor"
                strokeWidth={pen.width}
                strokeLinecap="round"
              />
            </svg>
            <span className={cn("font-mono text-xs tabular-nums", current && "font-semibold")}>
              {pen.width}
            </span>
          </ChromeButton>
        );
      })}
      {hands && (
        <>
          {line}
          <ChromeButton
            label={PEN_ONLY}
            title={`${PEN_ONLY}. ${PEN_ONLY_WORDS}`}
            pressed={penOnly}
            // Where a lying bar scrolls this stays at its end: one press away for a hand that is in the way.
            className={cn(
              "size-11 p-0",
              along ? "sticky right-0 z-[1] bg-card" : "relative",
              penOnly && TICK,
            )}
            onClick={() => props.onPenOnly(!penOnly)}
          >
            <Icon name="penOnly" className="size-[22px]" />
          </ChromeButton>
        </>
      )}
      {board !== null && (
        <>
          <ChromeButton
            label="Undo"
            className="size-11 p-0"
            disabled={!canUndo}
            onClick={props.onUndo}
          >
            <Icon name="undo" className="size-[22px]" />
          </ChromeButton>
          <ChromeButton
            label="Redo"
            className="size-11 p-0"
            disabled={!canRedo}
            onClick={props.onRedo}
          >
            <Icon name="redo" className="size-[22px]" />
          </ChromeButton>
        </>
      )}
    </div>
  );
}
