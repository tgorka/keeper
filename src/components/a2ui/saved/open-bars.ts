/**
 * Which panel a command means: the one whose bar was used last, else the last that was shown. Every bar on the
 * screen is known here while it stands there.
 */
export interface OpenBar {
  readonly surfaceId: string;
  /** Asks what `Save state` asks. */
  readonly save: () => void;
}

/** The last used last. */
const bars: OpenBar[] = [];

export function barOpened(bar: OpenBar): () => void {
  bars.push(bar);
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
