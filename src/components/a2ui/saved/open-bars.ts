/**
 * The bars that are on the screen, known here while they stand there: which panel a command means (the one
 * whose bar was used last, else the last that was shown), and where the focus goes as a panel comes back.
 */
export interface OpenBar {
  readonly surfaceId: string;
  /** Asks what `Save state` asks. */
  readonly save: () => void;
  readonly focus: () => void;
  /** The focus to the bar itself and to none of its buttons: the next key does nothing there. */
  readonly stand: () => void;
}

/** How long a bar that is asked for may take to come up. */
const COMES_UP_MS = 3000;

/** The last used last. */
const bars: OpenBar[] = [];
let wanted: { readonly surfaceId: string; readonly until: number } | null = null;

export function barOpened(bar: OpenBar): () => void {
  bars.push(bar);
  if (wanted?.surfaceId === bar.surfaceId) {
    if (Date.now() < wanted.until) bar.focus();
    wanted = null;
  }
  return () => {
    const at = bars.indexOf(bar);
    if (at >= 0) bars.splice(at, 1);
  };
}

export function barUsed(bar: OpenBar): void {
  const at = bars.indexOf(bar);
  if (at < 0) return;
  bars.splice(at, 1);
  bars.push(bar);
}

export const barInUse = (): OpenBar | null => bars[bars.length - 1] ?? null;

/** Gives the focus to the bar of `surfaceId`, now or as soon as it stands there. */
export function focusBar(surfaceId: string): void {
  const bar = bars.find((one) => one.surfaceId === surfaceId);
  wanted = bar === undefined ? { surfaceId, until: Date.now() + COMES_UP_MS } : null;
  bar?.focus();
}

/** The focus to the bar of `surfaceId`, as what had it in the drawing is gone; `false` where none stands there. */
export function standAtBar(surfaceId: string): boolean {
  const bar = bars.find((one) => one.surfaceId === surfaceId);
  bar?.stand();
  return bar !== undefined;
}

/** What the person had saved of a panel on this device, by its surface, as its bar read it last. */
const saved = new Map<string, readonly string[]>();

export function rememberSaved(surfaceId: string, ids: readonly string[]): void {
  saved.set(surfaceId, ids);
}

/** The person deleted the kept state `id`: nobody has to tell them that it is gone. */
export function forgetSaved(id: string): void {
  for (const [surfaceId, ids] of saved) {
    saved.set(
      surfaceId,
      ids.filter((one) => one !== id),
    );
  }
}

/** {@link rememberSaved}'s, taken: the panel is dismissed. */
export function savedBefore(surfaceId: string): readonly string[] {
  const ids = saved.get(surfaceId) ?? [];
  saved.delete(surfaceId);
  return ids;
}
