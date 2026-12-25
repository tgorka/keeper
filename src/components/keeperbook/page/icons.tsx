import { cn } from "@/lib/utils";

/** Keeperbook's own drawings: 24 units square, one line of 1.65 with round ends. */
const PATHS = {
  shelf: "M3 4h5v16H3zM8 5h5v15H8zM14 5l4-1 4 15-4 1zM4 8h3m2 8h3",
  back: "M19 12H4m6-6-6 6 6 6",
  undo: "M8 5 3 10l5 5M3 10h12a5 5 0 0 1 0 10h-3",
  redo: "M16 5l5 5-5 5m5-5H9a5 5 0 0 0 0 10h3",
  pen: "m14 4 6 6m-7-5 3-3 6 6-3 3-5 8-12 3 3-12zM2 22l7-7m3-2a1.6 1.6 0 1 1-3.2 0 1.6 1.6 0 1 1 3.2 0",
  marker: "m13 3-9 10 7 7 10-10m-15 5-4 5h6l1-2M8 9l7 7M14 21h8",
  eraser: "m3 12 10-10 9 9-10 10H9l-6-6zM8 7l9 9M9 21h13",
  lasso: "M6 16c-7-4-4-12 6-12s13 10 5 13c-4 1-8 1-10-2-2-4 5-5 4 0 0 4-3 6-5 6",
  text: "M4 7V4h16v3M12 4v16m-4 0h8",
  picture: "M3 4h18v16H3zM3 16l5-5 4 4 4-5 5 6M11 8a1.3 1.3 0 1 1-2.6 0 1.3 1.3 0 1 1 2.6 0",
  room: "M3 3h18M3 21h18M12 6v12m-4-8 4-4 4 4m-8 4 4 4 4-4",
  hand: "M4 12h16M12 4v16M4 12l3-3m-3 3 3 3m13-3-3-3m3 3-3 3M12 4 9 7m3-3 3 3m-3 13-3-3m3 3 3-3",
  penOnly:
    "M8 14V6.4a1.5 1.5 0 0 1 3 0V11V4.4a1.5 1.5 0 0 1 3 0V11V5.9a1.5 1.5 0 0 1 3 0V12V8.9a1.5 1.5 0 0 1 3 0V14.5a6.5 6.5 0 0 1-6.5 6.5h-1a6 6 0 0 1-5-2.7L4 14.2a1.5 1.5 0 0 1 2.4-1.8L8 14M3 3l18 18",
  pointer: "m5 3 15 10-7 1-4 7z",
  paper: "M5 3h14v18H5zM8 8h8m-8 4h8m-8 4h5",
  moon: "M20.5 14A9 9 0 0 1 10 3.5 9 9 0 1 0 20.5 14Z",
  sun: "M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5",
  more: "M5 12h.8m6 0h.8m6 0h.8",
  minus: "M5 12h14",
  plus: "M5 12h14m-7-7v14",
  close: "M6 6l12 12M18 6 6 18",
  check: "m4 12 5 5L20 6",
  down: "m7 10 5 5 5-5",
  people:
    "M3 20v-2a5 5 0 0 1 5-5h2a5 5 0 0 1 5 5v2M13 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M16 4q6 4 0 7m1 3q4 1 4 6",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({
  name,
  className,
}: {
  readonly name: IconName;
  readonly className?: string;
}) {
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={name === "more" ? 3 : 1.65}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={cn("size-5 shrink-0", className)}
    >
      <path d={PATHS[name]} />
    </svg>
  );
}
