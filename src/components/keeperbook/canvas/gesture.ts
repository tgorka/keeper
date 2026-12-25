import type { SurfaceGesture } from "@/lib/keeperbook/tools";
import type { PageChange } from "@/lib/keeperbook/types";
import { type PageLayout, Place } from "./layout";
import type { Ctx } from "./paint";
import type { Stage } from "./stage";
import type { View } from "./view";

/** A reading of a pointer in pixels of the surface; `p` is `null` where there is no pressure. */
export interface Reading {
  readonly x: number;
  readonly y: number;
  readonly p: number | null;
}

/**
 * How a gesture ends:
 * - `commit`: the hand let go, and what was done counts;
 * - `cancel`: as if it had never begun, the view included;
 * - `overtaken`: something else came first. Ink that is on the paper counts, everything else is as if not begun, and the view
 *   stays, for somebody may already be working in it.
 */
export type Ending = "commit" | "cancel" | "overtaken";

/** Who has hold of a gesture. */
export type Holder =
  | {
      readonly by: "pointer";
      readonly id: number;
      readonly type: string;
      readonly since: number;
      /** The pen's button or its other end is in use. */
      readonly erasing: boolean;
    }
  | { readonly by: "touches"; readonly since: number }
  | { readonly by: "keys" };

/**
 * What a gesture is measured in, frozen when it begins: the view, the width of the paper and the band it began in. The page may
 * change underneath (rows, paper, a turned device); the way of the hand stays what it was, and the band stays under it.
 */
export class Frame {
  /** How far the band it began in has moved on the page since. */
  private moved = 0;
  private readonly place: Place;

  constructor(
    readonly view: View,
    readonly width: number,
    layout: PageLayout,
    /** Page height at which it began. */
    y: number,
  ) {
    this.place = new Place(layout, y);
  }

  follow(before: PageLayout, now: PageLayout): number {
    const by = this.place.follow(before, now);
    this.moved += by;
    return by;
  }

  /** A reading on the paper as it was; only differences of these are worth anything later. */
  still(reading: { readonly x: number; readonly y: number }): { x: number; y: number } {
    const { view } = this;
    return { x: view.x + reading.x / view.scale, y: view.y + reading.y / view.scale };
  }

  /** Where a height of {@link still} is on the page as it is now. */
  now(y: number): number {
    return y + this.moved;
  }

  /** A reading on the page as it is now. */
  page(reading: { readonly x: number; readonly y: number }): { x: number; y: number } {
    const at = this.still(reading);
    return { x: at.x, y: this.now(at.y) };
  }

  /** The view it began with, on the page as it is now. */
  get before(): View {
    return { ...this.view, y: this.now(this.view.y) };
  }
}

/**
 * Something held on the page, from its first to its last moment. The stage alone owns it (`Stage.hold`, `Stage.endGesture`):
 * nobody else keeps a reference, so nobody can call one that is over, and it ends in one way only. A gesture touches nothing
 * before `open` and leaves nothing behind after `close`.
 */
export abstract class Gesture {
  /** What it did stays when something overtakes it: ink, and what was rubbed out (INV-1). */
  readonly lasting: boolean = false;
  /** It lays ink on the paper: the bars go out of its way. */
  readonly writes: boolean = false;
  /** It moves the view by its own hand; every other gesture leaves the view alone. */
  readonly movesView: boolean = false;
  private over = false;

  constructor(
    protected readonly stage: Stage,
    readonly holder: Holder,
    readonly frame: Frame,
  ) {}

  abstract get kind(): SurfaceGesture;

  /** It is the stage's now and may show itself. Like everything here but its result it tells nobody outside. */
  open(): void {}

  /** The native layer, which may have drawn for it, draws no more. */
  nativeGone(): void {}

  /** All readings since the last call, none left out, and where the browser expects the pointer next. */
  move(readings: readonly Reading[], predicted: readonly Reading[] = []): void {
    if (!this.over && readings.length > 0) {
      this.moveTo(readings, predicted);
    }
  }

  protected moveTo(_readings: readonly Reading[], _predicted: readonly Reading[]): void {}

  /** The page changed under it, `by` units where it began. Answers whether it can go on; if not it is overtaken. */
  changed(_change: PageChange, _by: number): boolean {
    return true;
  }

  /** Draws on the overlay, in page units, `px` being one screen pixel. Answers whether the selection's frame is to be left out. */
  paint(_ctx: Ctx, _px: number): boolean {
    return false;
  }

  /** The act that brings what was done onto the page, worked out while everything still stands; `null` for none. */
  protected result(): (() => void) | null {
    return null;
  }

  /** Takes away everything the gesture showed or started: timers, labels, previews. */
  protected clear(): void {}

  /** The very last: its result is on the page and drawn, so whatever stood in for it on the screen may go. */
  done(): void {}

  /** The stage's: closes it for good and hands over what remains to be done. */
  close(counts: boolean): (() => void) | null {
    if (this.over) {
      return null;
    }
    this.over = true;
    try {
      return counts ? this.result() : null;
    } finally {
      this.clear();
    }
  }
}
