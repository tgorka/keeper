import { type PageLayout, Place } from "./layout";
import type { Stage } from "./stage";
import { clampView } from "./view";

/** The line one writes on stays this far above the keys (design §4). */
const CLEAR = 48;
/** What the bars above the page need. */
const TOP = 12;
/** A window lower than it was by more than this has a keyboard under it, and not only a bar that slid in. */
const KEYBOARD = 100;

export interface ScreenPlace {
  readonly left: number;
  readonly right: number;
  readonly top: number;
  readonly bottom: number;
}

const seenHeight = () => window.visualViewport?.height ?? window.innerHeight;
const seenWidth = () => window.visualViewport?.width ?? window.innerWidth;

/**
 * The only one that moves the page for the caret. It keeps the line one writes on above an on-screen keyboard, remembers what
 * stood there before its first correction, and gives that back when the keyboard closes, unless the person moved the page.
 */
export class KeyboardRoom {
  private tallest = 0;
  private width = 0;
  /** Its height at the last word of its size. */
  private height = seenHeight();
  private before: { readonly place: Place; readonly x: number } | null = null;

  constructor(private readonly stage: Stage) {
    this.covered();
  }

  /** Whether a keyboard covers part of the window. A turned device has another height of its own. */
  private covered(): boolean {
    if (seenWidth() !== this.width) {
      this.width = seenWidth();
      this.tallest = 0;
    }
    this.tallest = Math.max(this.tallest, seenHeight());
    return this.tallest - seenHeight() > KEYBOARD;
  }

  /** The person moved the page, or works on it: from here on the view is theirs. */
  forget(): void {
    this.before = null;
  }

  /** Rows came or went; what is remembered keeps to its band. */
  follow(before: PageLayout, now: PageLayout): void {
    this.before?.place.follow(before, now);
  }

  /** The window has another size, and the stage knows it. Answers whether the caret is still to be shown. */
  resized(): boolean {
    const lower = seenHeight() < this.height;
    this.height = seenHeight();
    if (this.covered()) {
      return true;
    }
    const stage = this.stage;
    const before = this.before;
    this.before = null;
    if (!before || stage.gesture) {
      // A window that only grew hides nothing.
      return lower;
    }
    const { scale } = stage.view;
    const y = before.place.y(stage.layout);
    stage.setView(clampView({ scale, x: before.x, y }, stage.extent()));
    return false;
  }

  /** Moves the page just as far as the caret at this place of the window needs. */
  show(caret: ScreenPlace): void {
    const stage = this.stage;
    if (stage.gesture) {
      return;
    }
    const area = stage.dom.root.getBoundingClientRect();
    const covered = this.covered();
    const seen = window.visualViewport;
    const end = seen ? seen.offsetTop + seen.height : window.innerHeight;
    const floor = Math.min(area.bottom, end) - (covered ? CLEAR : 0);
    const past = (from: number, to: number, low: number, high: number) =>
      to > high ? Math.min(to - high, Math.max(0, from - low)) : from < low ? from - low : 0;
    const dx = past(caret.left, caret.right, area.left + TOP, area.right - TOP);
    const dy = past(caret.top, caret.bottom, area.top + TOP, floor);
    if (Math.abs(dx) < 1 && Math.abs(dy) < 1) {
      return;
    }
    const { scale, x, y } = stage.view;
    if (covered) {
      this.before ??= { place: new Place(stage.layout, y), x };
    }
    stage.stopMotion();
    stage.setView(clampView({ scale, x: x + dx / scale, y: y + dy / scale }, stage.extent()));
  }
}
