import type { InkName, PagePeer } from "@/lib/keeperbook/types";

export type PeerShape = "circle" | "square" | "triangle" | "diamond" | "ring" | "cross" | "bars";

export interface PeerSign {
  readonly shape: PeerShape;
  readonly ink: InkName;
}

/** Colour and shape together, so that colour is never the only carrier (design §5). */
export const PEER_SIGNS: readonly PeerSign[] = [
  { shape: "circle", ink: "blue" },
  { shape: "square", ink: "red" },
  { shape: "triangle", ink: "green" },
  { shape: "diamond", ink: "orange" },
  { shape: "ring", ink: "teal" },
  { shape: "cross", ink: "ochre" },
  { shape: "bars", ink: "grey" },
];

function hash(text: string): number {
  let value = 2166136261;
  for (let i = 0; i < text.length; i += 1) {
    value = Math.imul(value ^ text.charCodeAt(i), 16777619);
  }
  return value >>> 0;
}

/**
 * The sign of each person on the page, by actor. Whoever has one keeps it (`before`); a new one takes the sign its id points
 * at, or the next free one.
 */
export function peerSigns(
  peers: readonly PagePeer[],
  before: ReadonlyMap<string, PeerSign> = new Map(),
): Map<string, PeerSign> {
  const actors = [...new Set(peers.map((p) => p.actorId))].sort();
  const signs = new Map<string, PeerSign>();
  for (const actor of actors) {
    const kept = before.get(actor);
    if (kept) {
      signs.set(actor, kept);
    }
  }
  for (const actor of actors) {
    if (signs.has(actor)) {
      continue;
    }
    const used = new Set(signs.values());
    const start = hash(actor) % PEER_SIGNS.length;
    let sign = PEER_SIGNS[start];
    for (let i = 0; i < PEER_SIGNS.length && used.has(sign); i += 1) {
      sign = PEER_SIGNS[(start + i) % PEER_SIGNS.length];
    }
    signs.set(actor, used.has(sign) ? PEER_SIGNS[start] : sign);
  }
  return signs;
}

/** Outlines in a square of 8. */
export const PEER_PATHS: Record<PeerShape, string> = {
  circle: "M8 4A4 4 0 1 1 0 4 4 4 0 1 1 8 4Z",
  square: "M.5.5h7v7h-7Z",
  triangle: "M4 .3 8 7.7H0Z",
  diamond: "M4 0 8 4 4 8 0 4Z",
  ring: "M8 4A4 4 0 1 1 0 4 4 4 0 1 1 8 4ZM5.8 4A1.8 1.8 0 1 0 2.2 4 1.8 1.8 0 1 0 5.8 4Z",
  cross: "M2.8 0h2.4v2.8H8v2.4H5.2V8H2.8V5.2H0V2.8h2.8Z",
  bars: "M.5 0H3v8H.5ZM5 0h2.5v8H5Z",
};

/** The sign beside a name, also for the page's header. */
export function PeerMark({ sign, size = 8 }: { sign: PeerSign; size?: number }) {
  return (
    <svg aria-hidden="true" width={size} height={size} viewBox="0 0 8 8">
      <path
        d={PEER_PATHS[sign.shape]}
        fillRule="evenodd"
        fill={`var(--kb-ink-${sign.ink}, currentColor)`}
      />
    </svg>
  );
}
