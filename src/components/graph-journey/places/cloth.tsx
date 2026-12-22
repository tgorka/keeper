/** A place's cloth: a swallow-tailed banner on its pole, in the place's colour, with its icon. */
import type { PlaceCloth, PlaceIcon } from "./contract";
import { PLACE_ICON } from "./icons";

export interface PlaceClothArtProps {
  icon: PlaceIcon;
  cloth: PlaceCloth;
  className?: string;
}

export function PlaceClothArt({ icon, cloth, className }: PlaceClothArtProps) {
  const Icon = PLACE_ICON[icon];
  return (
    <svg className={className} viewBox="0 0 60 100" aria-hidden="true">
      <path d="M8 6V100M4 12H56" stroke="#d8b377" strokeWidth="3" strokeLinecap="round" />
      <circle cx="8" cy="5" r="4" fill="var(--river-lantern)" />
      <path
        d="M12 13H53V72L32.5 60L12 72Z"
        fill={`var(--place-${cloth})`}
        stroke="var(--river-lantern)"
        strokeWidth="1.2"
        strokeLinejoin="round"
      />
      <Icon x="20" y="24" width="25" height="25" color="var(--journey-ink)" />
    </svg>
  );
}
