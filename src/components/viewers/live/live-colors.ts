/**
 * Accessible peer cursor & selection palette for live collaborative editing (story 6.6, C6-REQ-14).
 *
 * Every badge pair (`bgLight`/`fgLight` and `bgDark`/`fgDark`) maintains >= 4.5:1 WCAG AA contrast
 * ratio in both light and dark themes, verified by `live-colors.test.ts`.
 */

export interface PeerColor {
  readonly id: string;
  readonly bgLight: string;
  readonly fgLight: string;
  readonly caretLight: string;
  readonly selectionLight: string;
  readonly bgDark: string;
  readonly fgDark: string;
  readonly caretDark: string;
  readonly selectionDark: string;
}

export const PEER_PALETTE: readonly PeerColor[] = [
  {
    id: "cobalt",
    bgLight: "#1d4ed8",
    fgLight: "#ffffff",
    caretLight: "#1d4ed8",
    selectionLight: "rgba(29, 78, 216, 0.20)",
    bgDark: "#60a5fa",
    fgDark: "#0b1220",
    caretDark: "#60a5fa",
    selectionDark: "rgba(96, 165, 250, 0.28)",
  },
  {
    id: "emerald",
    bgLight: "#047857",
    fgLight: "#ffffff",
    caretLight: "#047857",
    selectionLight: "rgba(4, 120, 87, 0.20)",
    bgDark: "#34d399",
    fgDark: "#052e16",
    caretDark: "#34d399",
    selectionDark: "rgba(52, 211, 153, 0.28)",
  },
  {
    id: "crimson",
    bgLight: "#be123c",
    fgLight: "#ffffff",
    caretLight: "#be123c",
    selectionLight: "rgba(190, 18, 60, 0.20)",
    bgDark: "#fb7185",
    fgDark: "#24060d",
    caretDark: "#fb7185",
    selectionDark: "rgba(251, 113, 133, 0.28)",
  },
  {
    id: "amber",
    bgLight: "#b45309",
    fgLight: "#ffffff",
    caretLight: "#b45309",
    selectionLight: "rgba(180, 83, 9, 0.20)",
    bgDark: "#fbbf24",
    fgDark: "#1c1204",
    caretDark: "#fbbf24",
    selectionDark: "rgba(251, 191, 36, 0.28)",
  },
  {
    id: "violet",
    bgLight: "#6d28d9",
    fgLight: "#ffffff",
    caretLight: "#6d28d9",
    selectionLight: "rgba(109, 40, 217, 0.20)",
    bgDark: "#c084fc",
    fgDark: "#1a082b",
    caretDark: "#c084fc",
    selectionDark: "rgba(192, 132, 252, 0.28)",
  },
  {
    id: "teal",
    bgLight: "#0f766e",
    fgLight: "#ffffff",
    caretLight: "#0f766e",
    selectionLight: "rgba(15, 118, 110, 0.20)",
    bgDark: "#2dd4bf",
    fgDark: "#042220",
    caretDark: "#2dd4bf",
    selectionDark: "rgba(45, 212, 191, 0.28)",
  },
  {
    id: "magenta",
    bgLight: "#a21caf",
    fgLight: "#ffffff",
    caretLight: "#a21caf",
    selectionLight: "rgba(162, 28, 175, 0.20)",
    bgDark: "#e879f9",
    fgDark: "#25062b",
    caretDark: "#e879f9",
    selectionDark: "rgba(232, 121, 249, 0.28)",
  },
  {
    id: "indigo",
    bgLight: "#4338ca",
    fgLight: "#ffffff",
    caretLight: "#4338ca",
    selectionLight: "rgba(67, 56, 202, 0.20)",
    bgDark: "#818cf8",
    fgDark: "#0d1033",
    caretDark: "#818cf8",
    selectionDark: "rgba(129, 140, 248, 0.28)",
  },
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

/** Inline CSS custom properties for one peer's light & dark theme tokens. */
export function peerStyleVars(color: PeerColor): Record<string, string> {
  return {
    "--live-peer-bg-light": color.bgLight,
    "--live-peer-fg-light": color.fgLight,
    "--live-peer-caret-light": color.caretLight,
    "--live-peer-sel-light": color.selectionLight,
    "--live-peer-bg-dark": color.bgDark,
    "--live-peer-fg-dark": color.fgDark,
    "--live-peer-caret-dark": color.caretDark,
    "--live-peer-sel-dark": color.selectionDark,
  };
}
