import type { PagePeer } from "@/lib/keeperbook/types";
import { type PeerSign, peerSigns } from "../canvas/peer-mark";

/** One person on the page, however many windows they have open on it. */
export interface Person {
  readonly actorId: string;
  /** The whole name, for lists and assistive technology. */
  readonly name: string;
  /** The shortest name that tells them from the others here. */
  readonly short: string;
  /** The same sign the page shows where they work. */
  readonly sign: PeerSign;
  /** The element they touched last, when known. */
  readonly elementId: string | null;
}

function shortName(name: string, others: readonly string[]): string {
  const words = name.trim().split(/\s+/);
  const alike = others.filter((other) => other.trim().split(/\s+/)[0] === words[0]);
  if (alike.length === 0 || words.length === 1) return words[0] || name;
  const surname = words[words.length - 1];
  for (let length = 1; length < surname.length; length += 1) {
    const short = `${words[0]} ${surname.slice(0, length)}`;
    if (
      !alike.some(
        (other) => other.startsWith(short) || other.includes(` ${surname.slice(0, length)}`),
      )
    )
      return short;
  }
  return name;
}

/** Letters of a name the header has room for. */
const HEADER_LETTERS = 14;
export const headerName = ({ short }: Person): string =>
  short.length > HEADER_LETTERS ? `${short.slice(0, HEADER_LETTERS - 1)}…` : short;

/** The people of the page by name; whoever had a sign in `before` keeps it. */
export function peopleOf(
  peers: readonly PagePeer[],
  before: ReadonlyMap<string, PeerSign>,
): { readonly people: readonly Person[]; readonly signs: ReadonlyMap<string, PeerSign> } {
  const byActor = new Map<string, PagePeer>();
  for (const peer of peers) {
    const known = byActor.get(peer.actorId);
    if (known === undefined || (known.elementId === null && peer.elementId !== null)) {
      byActor.set(peer.actorId, peer);
    }
  }
  const signs = peerSigns(peers, before);
  const all = [...byActor.values()];
  const people: Person[] = [];
  for (const peer of all) {
    const sign = signs.get(peer.actorId);
    if (sign === undefined) continue;
    const others = all.filter((other) => other !== peer).map((other) => other.name);
    people.push({
      actorId: peer.actorId,
      name: peer.name,
      short: shortName(peer.name, others),
      sign,
      elementId: peer.elementId,
    });
  }
  people.sort((a, b) => a.name.localeCompare(b.name) || (a.actorId < b.actorId ? -1 : 1));
  return { people, signs };
}
