/** A session as the neighbour of a place whose conversations are worked on in it (D-53). */
import type { PlaceLink } from "@/components/graph-journey/places/contract";
import type { SessionHere } from "@/lib/people/sessions";

/** What a place's stone says of a session, and the edge that joins them. */
export const WORKS_IN = "Works in";

export const sessionLink = ({
  domain,
  node,
  title,
  folder,
  active,
  stone,
}: SessionHere): PlaceLink => ({
  id: `session:${domain}:${node}`,
  verb: WORKS_IN,
  title,
  detail:
    [active ? null : "Archived", folder === title ? null : folder].filter(Boolean).join(" · ") ||
    null,
  icon: "folder",
  drive: { domain },
  target: { to: "node", link: stone },
});
