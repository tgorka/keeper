/**
 * What opening a node does, by the kind of its `$locator` (graph-modules E07, D-83). This is the one list:
 * every kind of the contract (`KINDS` in `keeper-graph-protocol`'s `locator.rs`) stands in it once, and
 * `resolvers.test.ts` fails while one is missing. A resolver only says what opening does. It asks nobody,
 * reads nothing and connects to nothing, and no component is in here.
 *
 * keeper points and hands over: what is behind an address is never fetched, before a press or after it.
 */

export type Opening =
  /** A drive's file: the viewer keeper has for it (`openViewer` in `river-view.tsx`). */
  | { how: "viewer" }
  /** A web page: the person's browser, at once, as for every web link in keeper. */
  | { how: "browser"; address: string }
  /** Nothing here opens it: its address is shown, to be copied. */
  | { how: "copy" };

export type Resolver = (address: string) => Opening;

const COPY: Opening = { how: "copy" };
const copied: Resolver = () => COPY;

export const RESOLVERS: Readonly<Record<string, Resolver>> = {
  internal: () => ({ how: "viewer" }),
  // The contract holds an address to its grammar and not to its kind: a browser gets a web page alone. Its
  // scheme may be written in capitals, which keeper's grant to open one does not take.
  https: (address) =>
    /^https:\/\//i.test(address)
      ? { how: "browser", address: `https${address.slice("https".length)}` }
      : COPY,
  git: copied,
  local_fs: copied,
  program: copied,
  relational: copied,
  s3: copied,
  ssh_fs: copied,
};

/** The list by its own keys alone: a kind is a text of somebody's graph, and may be any word. */
const BY_KIND: ReadonlyMap<string, Resolver> = new Map(Object.entries(RESOLVERS));

/** What opening a node with a locator of `kind` and `address` does. A kind nobody knows is copied. */
export const openingOf = (kind: string | null | undefined, address: string): Opening =>
  BY_KIND.get(kind ?? "")?.(address) ?? COPY;
