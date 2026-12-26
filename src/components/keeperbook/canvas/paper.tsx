import { type CSSProperties, memo, type ReactNode, useId } from "react";
import { PAGE_WIDTH, type PageTemplate } from "@/lib/keeperbook/types";

const GUIDE = "var(--kb-guide, var(--border))";
const DOT = "var(--kb-dot, var(--faint))";
const DIM = "var(--kb-dim, var(--muted-foreground))";
/** A guide is one unit wide, and at least one pixel when the page is small on the screen. */
const HAIR = "max(1px, calc(1px / var(--kb-scale, 1)))";

const LEFT = 60;
const RIGHT = 1140;

function Box({ style }: { style: CSSProperties }) {
  return <div style={{ position: "absolute", ...style }} />;
}

/** Horizontal rules from `top` on, every `step` units. */
function Rules({ top, step = 40 }: { top: number; step?: number }) {
  return (
    <Box
      style={{
        left: LEFT,
        width: RIGHT - LEFT,
        top,
        bottom: 0,
        backgroundImage: `linear-gradient(${GUIDE} ${HAIR}, transparent ${HAIR})`,
        backgroundSize: `100% ${step}px`,
      }}
    />
  );
}

function Rule({ y, main = true }: { y: number; main?: boolean }) {
  return (
    <Box
      style={{
        left: LEFT,
        width: RIGHT - LEFT,
        top: y,
        height: HAIR,
        background: main ? DOT : GUIDE,
      }}
    />
  );
}

function Divider({ x, y }: { x: number; y: number }) {
  return <Box style={{ left: x, top: y, bottom: 0, width: HAIR, background: DOT }} />;
}

/** A printed word, its baseline at `y`. */
function Label({ x, y, children }: { x: number; y: number; children: string }) {
  return (
    <span
      style={{
        position: "absolute",
        left: x,
        top: y - 16,
        font: "500 16px/20px var(--font-sans)",
        color: DIM,
        whiteSpace: "nowrap",
      }}
    >
      {children}
    </span>
  );
}

/** A dot is never less than this from its middle on the screen: a smaller one covers no pixel, and its colour is gone. */
const SPECK = "calc(0.72px / var(--kb-scale, 1))";

function Dots({ step, r }: { step: number; r: number }) {
  const edge = `max(${r}px, ${SPECK})`;
  const dot = `radial-gradient(circle at center, ${DOT} ${edge}, transparent calc(${edge} + 0.4px))`;
  return <Box style={{ inset: 0, backgroundImage: dot, backgroundSize: `${step}px ${step}px` }} />;
}

function Grid() {
  const line = (to: string) => `linear-gradient(${to}, ${GUIDE} ${HAIR}, transparent ${HAIR})`;
  return (
    <Box
      style={{
        inset: 0,
        backgroundImage: `${line("to right")}, ${line("to bottom")}`,
        backgroundSize: "20px 20px",
      }}
    />
  );
}

/** One square to tick, standing on every baseline. */
function Squares() {
  const id = useId();
  return (
    <svg
      aria-hidden="true"
      style={{ position: "absolute", left: 67, top: 89, width: 22, height: "calc(100% - 89px)" }}
    >
      <defs>
        <pattern id={id} width="22" height="40" patternUnits="userSpaceOnUse">
          <rect
            x="1"
            y="1"
            width="20"
            height="20"
            rx="3"
            fill="none"
            stroke={DIM}
            strokeWidth="1.5"
          />
        </pattern>
      </defs>
      <rect width="22" height="100%" fill={`url(#${id})`} />
    </svg>
  );
}

/** Whole staves only: five lines, 10 apart, every 120 from 80 on. */
function Staves({ height }: { height: number }) {
  const count = Math.max(0, Math.ceil((height - 120) / 120));
  const lines = [0, 10, 20, 30, 40]
    .map((y) => `linear-gradient(${DIM}, ${DIM}) 0 ${y}px / 100% 1.25px no-repeat`)
    .join(", ");
  return (
    <>
      {Array.from({ length: count }, (_, i) => (
        <Box
          // biome-ignore lint/suspicious/noArrayIndexKey: a stave is its number.
          key={i}
          style={{
            left: LEFT,
            width: RIGHT - LEFT,
            top: 80 + 120 * i,
            height: 42,
            background: lines,
          }}
        />
      ))}
    </>
  );
}

function column(template: PageTemplate, height: number): ReactNode {
  switch (template) {
    case "ruled":
      return <Rules top={120} />;
    case "narrow":
      return <Rules top={120} step={20} />;
    case "cornell":
      return (
        <>
          <Rules top={200} />
          <Label x={60} y={66}>
            Summary
          </Label>
          <Rule y={120} />
          <Divider x={320} y={120} />
          <Label x={60} y={148}>
            Cues
          </Label>
          <Label x={340} y={148}>
            Notes
          </Label>
        </>
      );
    case "meeting":
      return (
        <>
          <Rules top={240} />
          <Label x={60} y={48}>
            Meeting
          </Label>
          <Label x={880} y={48}>
            Date
          </Label>
          <Rule y={80} main={false} />
          <Label x={60} y={108}>
            People
          </Label>
          <Rule y={160} main={false} />
          <Label x={60} y={188}>
            Notes
          </Label>
          <Label x={800} y={188}>
            Next steps
          </Label>
          <Divider x={780} y={160} />
        </>
      );
    case "day":
      return (
        <>
          <Rules top={160} />
          <Label x={60} y={66}>
            Date
          </Label>
          <Label x={60} y={110}>
            Time
          </Label>
          <Label x={220} y={110}>
            Plan
          </Label>
          <Rule y={120} />
          <Divider x={200} y={80} />
        </>
      );
    case "todo":
      return (
        <>
          <Rules top={120} />
          <Squares />
        </>
      );
    case "music":
      return <Staves height={height} />;
    default:
      return null;
  }
}

export interface PaperProps {
  readonly template: PageTemplate;
  readonly width: number;
  /** Height drawn, in page units: at least down to the end of the window. */
  readonly height: number;
}

/**
 * The stationery of a page (design §3). It belongs to the paper, not to the note: it stays where it is when rows are put in,
 * takes no pointer and is nothing to select. A wide page repeats the columns in each half.
 */
export const Paper = memo(function Paper({ template, width, height }: PaperProps) {
  if (template === "blank") {
    return null;
  }
  if (template === "dots") {
    return <Dots step={20} r={1.05} />;
  }
  if (template === "board") {
    return <Dots step={40} r={1.8} />;
  }
  if (template === "grid") {
    return <Grid />;
  }
  return (
    <>
      {Array.from({ length: Math.max(1, Math.round(width / PAGE_WIDTH)) }, (_, half) => (
        <div
          // biome-ignore lint/suspicious/noArrayIndexKey: a half is its number.
          key={half}
          style={{
            position: "absolute",
            left: half * PAGE_WIDTH,
            top: 0,
            bottom: 0,
            width: PAGE_WIDTH,
          }}
        >
          {column(template, height)}
        </div>
      ))}
    </>
  );
});
