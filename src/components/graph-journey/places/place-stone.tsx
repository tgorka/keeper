/**
 * A feature's stone (epic-journey-places, E06-REQ-10…14): on the river's large stone what it says,
 * what it does and what it holds; on the right bank what it is connected to, each edge named. Drawn
 * from a {@link PlaceVm} alone. Story 2 fills this in.
 */
import type { ReactNode } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import type { Rect } from "../layout";
import type { PlaceLink, PlaceTarget, PlaceVm } from "./contract";

interface FromPlace {
  onTarget(target: PlaceTarget): void;
  /** The listed drive a row names, for its mark. */
  driveOf(at: { domain: string; server?: string | null }): DomainVm | undefined;
}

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

export function PlaceStone(_props: PlaceStoneProps) {
  return null;
}

/** The same feature on its own folder's stone: a strip above the folder's list, never over it. */
export function PlaceStrip(_props: FromPlace & { place: PlaceVm; pin: ReactNode }) {
  return null;
}

/** Its neighbours on the right bank, in `boxes`' order. */
export function PlaceBank(
  _props: FromPlace & { links: readonly PlaceLink[]; boxes: readonly Rect[] },
) {
  return null;
}
