import { PEER_PATHS, type PeerSign } from "../canvas/peer-mark";
import { pageColor } from "./look";

/** The shape a person is known by, 8 pixels wide, in their colour. */
export function PersonSign({
  sign,
  colour = pageColor(sign.ink),
}: {
  readonly sign: PeerSign;
  /** Outside the page, where nobody knows its colours. */
  readonly colour?: string;
}) {
  return (
    <svg aria-hidden="true" viewBox="0 0 8 8" className="size-2 shrink-0" style={{ color: colour }}>
      <path d={PEER_PATHS[sign.shape]} fillRule="evenodd" fill="currentColor" />
    </svg>
  );
}
