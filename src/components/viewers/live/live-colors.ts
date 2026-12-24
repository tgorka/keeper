/**
 * Accessible peer cursor & selection palette for live collaborative editing (story 6.6, C6-REQ-14).
 *
 * Uses the Keeper Room's verified `--bot-ink-*` tokens in `src/index.css` paired with
 * `--background`, so every badge and caret maintains >= 4.5:1 WCAG AA contrast in both light and
 * dark themes without raw colour literals outside `src/index.css` (verified by both
 * `scripts/check-design.mjs` and `live-colors.test.ts`).
 */

export interface PeerColor {
  readonly id: string;
  /** CSS custom property name in `src/index.css` (e.g. `--bot-ink-lapis`). */
  readonly token: string;
  readonly bg: string;
  readonly fg: string;
  readonly caret: string;
  readonly selection: string;
}

function tokenEntry(id: string, token: string): PeerColor {
  return {
    id,
    token,
    bg: `var(${token})`,
    fg: "var(--background)",
    caret: `var(${token})`,
    selection: `color-mix(in srgb, var(${token}) 22%, transparent)`,
  };
}

export const PEER_PALETTE: readonly PeerColor[] = [
  tokenEntry("lapis", "--bot-ink-lapis"),
  tokenEntry("verdigris", "--bot-ink-verdigris"),
  tokenEntry("clay", "--bot-ink-clay"),
  tokenEntry("ochre", "--bot-ink-ochre"),
  tokenEntry("steel", "--bot-ink-steel"),
  tokenEntry("madder", "--bot-ink-madder"),
  tokenEntry("olive", "--bot-ink-olive"),
];

/** Deterministic FNV-1a hash mapping `actorId` to a stable palette entry. */
export function peerColorFor(actorId: string): PeerColor {
  let hash = 2166136261;
  for (let i = 0; i < actorId.length; i += 1) {
    hash ^= actorId.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return PEER_PALETTE[(hash >>> 0) % PEER_PALETTE.length];
}

function linearChannel(hexByte: number): number {
  const s = hexByte / 255;
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

/** WCAG 2.1 relative luminance of a `#rrggbb` hex color. */
export function relativeLuminance(hex: string): number {
  const clean = hex.replace(/^#/, "");
  const r = Number.parseInt(clean.slice(0, 2), 16);
  const g = Number.parseInt(clean.slice(2, 4), 16);
  const b = Number.parseInt(clean.slice(4, 6), 16);
  return 0.2126 * linearChannel(r) + 0.7152 * linearChannel(g) + 0.0722 * linearChannel(b);
}

/** WCAG 2.1 contrast ratio between two `#rrggbb` hex colors (1 to 21). */
export function contrastRatio(hexA: string, hexB: string): number {
  const l1 = relativeLuminance(hexA);
  const l2 = relativeLuminance(hexB);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}
