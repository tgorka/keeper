import { PEER_PATHS, type PeerSign } from "../canvas/peer-mark";
import { pageColor } from "./look";

/** The shape a person is known by, 8 pixels wide, in their colour. */
export function PersonSign({ sign }: { readonly sign: PeerSign }) {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 8 8"
      className="size-2 shrink-0"
      style={{ color: pageColor(sign.ink) }}
    >
      <path d={PEER_PATHS[sign.shape]} fillRule="evenodd" fill="currentColor" />
    </svg>
  );
}
