/**
 * A place's own banner (epic-journey-places DESIGN.md › The cloth): a swallow-tailed cloth tied to a
 * wooden staff and its crossbar, the place's icon dyed on it. Drawn as the landscapes are: an ink
 * line around flat colour, light from the left, the dye deeper toward the tail. Never the red
 * pennant, which says where the person is.
 *
 * Two drawings on one canvas, so only the cloth sways: it moves as a layer of its own and the staff
 * is not painted again. The colours are `places.css`'s.
 */
import { type CSSProperties, memo, useId } from "react";
import { cn } from "@/lib/utils";
import type { PlaceCloth, PlaceIcon } from "./contract";
import { PLACE_ICON } from "./icons";

const CANVAS = "0 0 60 96";
/** The cloth's own outline: hung from the bar, its near edge along the staff. */
const BANNER =
  "M13.6 15.4C24 13.6 41 14 54.4 16.2C52.8 27 55 36 54.2 47C53.7 55.5 52 62 53.2 74.6L34.6 64.4L14.4 72C16.4 60 13.4 51 14.2 39.5C14.8 30 12.6 23.5 13.6 15.4Z";
/** The seam sewn inside its edge. */
const SEAM =
  "M16.6 18C25.8 16.6 40.4 16.9 51.2 18.7C50.2 28.6 52 37 51.3 47C50.8 54.6 49.4 60.6 50 69.4L34.7 61L17.9 67.4C19.2 57.4 16.6 50 17.3 39.8C17.8 31.4 16 25 16.6 18Z";
/** Tied to the bar along its head, to the staff along its near edge. */
const TIES =
  "M17 10.6V17M29.2 9.9V16M41.4 10.2V16.4M52.2 11V17.6M5.6 24.4L15 25.6M5.4 44L15.6 45M5.4 65.6L15.8 66.6";

/** Forty shapes that never change with the map: each step would draw them again for every flag. */
export const PlaceClothArt = memo(function PlaceClothArt({
  icon,
  cloth,
  className,
}: {
  icon: PlaceIcon;
  cloth: PlaceCloth;
  className?: string;
}) {
  // Each banner names its own light and weave: ids are the page's, not the drawing's.
  const id = useId();
  const Icon = PLACE_ICON[icon];
  return (
    <span
      className={cn("place-cloth", className)}
      style={{ "--cloth": `var(--place-${cloth})` } as CSSProperties}
      aria-hidden
    >
      <svg viewBox={CANVAS} preserveAspectRatio="xMidYMax meet" aria-hidden="true">
        {/* What it throws on the rock behind it. */}
        <path className="place-cloth-shadow" d="M12 19L56 21L55.6 79L36 70L12 77Z" />
        <path className="place-cloth-staff" d="M6.7 6H10.5L10.2 92.6H6.2Z" />
        <path className="place-cloth-lit" d="M7.8 8L7.4 90" />
        <path
          className="place-cloth-ink"
          d="M6.5 33.4Q8.4 34.6 10.5 33.4M6.4 61Q8.3 62.2 10.4 61"
        />
        <path className="place-cloth-staff" d="M3 11.1Q29 8.8 57.6 11.8L57.5 14.6Q29 11.7 3 14Z" />
        <path className="place-cloth-lit" d="M4.4 12Q29 9.9 56.4 12.7" />
        <circle className="place-cloth-ball" cx="8.6" cy="4.5" r="3.3" />
        <path className="place-cloth-gleam" d="M6.9 4.6Q7 3 8.4 2.7" />
        <path className="place-cloth-cord" d="M6 10.4L11.4 15.4M11.4 10.4L6 15.4" />
        {/* Its foot goes into the ground: dark where it enters, and grass around it. */}
        <path className="place-cloth-foot" d="M2.6 93.2Q8.4 89.6 15 93Q8.6 96 2.6 93.2Z" />
        <path
          className="place-cloth-grass"
          d="M4.6 93.8Q3.8 90 1.6 88M6.2 94Q6 90.6 4.8 87.4M10.6 94Q11 90.4 12.8 87.8M12.4 93.8Q13.6 91.2 16 90M8.6 94.2Q8.8 92 8 90"
        />
      </svg>
      <svg
        className="place-cloth-sway"
        viewBox={CANVAS}
        preserveAspectRatio="xMidYMax meet"
        aria-hidden="true"
      >
        <defs>
          <linearGradient id={`${id}-light`} x1="0" x2="1" y1="0" y2=".06">
            <stop offset="0" stopColor="var(--place-fold)" stopOpacity=".34" />
            <stop offset=".07" stopColor="var(--place-fold-lit)" stopOpacity=".2" />
            <stop offset=".25" stopColor="var(--place-fold-lit)" stopOpacity=".07" />
            <stop offset=".36" stopColor="var(--place-fold)" stopOpacity=".2" />
            <stop offset=".47" stopColor="var(--place-fold-lit)" stopOpacity=".06" />
            <stop offset=".72" stopColor="var(--place-fold)" stopOpacity=".1" />
            <stop offset=".84" stopColor="var(--place-fold)" stopOpacity=".34" />
            <stop offset=".93" stopColor="var(--place-fold-lit)" stopOpacity=".1" />
            <stop offset="1" stopColor="var(--place-fold)" stopOpacity=".26" />
          </linearGradient>
          <linearGradient id={`${id}-dye`} x1="0" x2="0" y1="0" y2="1">
            <stop offset="0" stopColor="var(--place-dye)" stopOpacity=".26" />
            <stop offset=".16" stopColor="var(--place-dye)" stopOpacity="0" />
            <stop offset=".6" stopColor="var(--place-dye)" stopOpacity=".04" />
            <stop offset="1" stopColor="var(--place-dye)" stopOpacity=".42" />
          </linearGradient>
          <pattern
            id={`${id}-weave`}
            patternUnits="userSpaceOnUse"
            width="2.2"
            height="2"
            patternTransform="rotate(2)"
          >
            <path className="place-cloth-thread" d="M0 .6H2.2M.7 0V2" />
          </pattern>
        </defs>
        <path className="place-cloth-tie" d={TIES} />
        <path className="place-cloth-tie place-cloth-tie-dyed" d={TIES} />
        <path className="place-cloth-field" d={BANNER} />
        <path d={BANNER} fill={`url(#${id}-weave)`} />
        <path d={BANNER} fill={`url(#${id}-dye)`} />
        <path d={BANNER} fill={`url(#${id}-light)`} />
        {/* Two folds, and the tail turned under where the wind lifts it. */}
        <path
          className="place-cloth-fold"
          d="M25.4 15C23.8 27 26.6 37 24.8 48C23.8 55 24.6 61 23.6 67.6M46 15.4C44.6 27 47.6 38 46 49.6C45.2 57 45.8 63.4 45.2 69.4"
        />
        {/* The hour's light falls on the banner as on what stands around it. */}
        <path className="place-cloth-hour" d={BANNER} />
        <path className="place-cloth-seam" d={SEAM} />
        <path className="place-cloth-tail" d="M20.4 56.8Q26 54.2 34.2 56.6T48 56.4" />
        <path className="place-cloth-brass" d="M34 19.8L36.3 22.3L34 24.8L31.7 22.3Z" />
        <g className="place-cloth-icon">
          <Icon className="place-cloth-print" x={22.4} y={28.3} width={24} height={24} />
          <Icon x={21.8} y={27.6} width={24} height={24} />
        </g>
      </svg>
    </span>
  );
});
