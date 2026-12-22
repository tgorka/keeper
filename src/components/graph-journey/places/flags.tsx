/**
 * The pinned places: a cloth flag each, on the bank wherever the person walks (epic-journey-places,
 * E06-REQ-01…04). The cloth and the name go there; the reading says what is true now and may do one
 * safe thing without leaving. Story 1 fills this in.
 */
import type { MouseEvent } from "react";
import type { PlaceCloth, PlaceIcon, PlaceReading } from "./contract";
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

export function PlaceFlags(_props: PlaceFlagsProps) {
  return null;
}

export interface PinButtonProps {
  title: string;
  pinned: boolean;
  onToggle(): void;
}

/** On the current stone: put its flag up, or take it down. */
export function PinButton(_props: PinButtonProps) {
  return null;
}

export interface ReplaceFlagProps {
  /** What is being pinned. */
  title: string;
  flags: readonly (Flag | null)[];
  onReplace(slot: number): void;
  onCancel(): void;
}

/** Every slot is taken: which flag gives its place. Stands on the current stone. */
export function ReplaceFlag(_props: ReplaceFlagProps) {
  return null;
}
