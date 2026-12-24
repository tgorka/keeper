/**
 * What opening a node does, by the kind of its `$locator` (graph-modules E07, D-83, D-89, D-93). This is the one list:
 * every kind of the contract (`KINDS` in `keeper-graph-protocol`'s `locator.rs`) stands in it once, and
 * `resolvers.test.ts` fails while one is missing. A resolver only says what opening does. It asks nobody,
 * reads nothing and connects to nothing, and no component is in here.
 *
 * keeper points and hands over: what is behind an address is never fetched, before a press or after it.
 *
 * What is no web page leaves through Rust, which asks the person first and has the last word on every
 * address (`keeper_core::platform::open_source`). Here is only whether to offer the press; both are held to
 * `open-source-vectors.json` there.
 */

import { programScheme } from "./program";

export type Opening =
  /** A drive's file: the viewer keeper has for it (`openViewer` in `river-view.tsx`). */
  | { how: "viewer" }
  /** A web page: the person's browser, at once, as for every web link in keeper. */
  | { how: "browser"; address: string }
  /** A path: Rust shows it in this computer's file manager, and never opens it. */
  | { how: "folder" }
  /** Rust hands it to the program this computer has for its scheme. */
  | { how: "program" }
  /** Nothing here opens it: its address is shown, to be copied. */
  | { how: "copy" };

/** Whether it is Rust that opens it, once the person was asked. */
export const throughRust = ({ how }: Opening): boolean => how === "folder" || how === "program";

export type Resolver = (address: string) => Opening;

const COPY: Opening = { how: "copy" };

// The contract holds an address to its grammar and not to its kind: a browser gets a web page alone. Its
// scheme may be written in capitals, which keeper's grant to open one does not take.
const page: Resolver = (address) =>
  /^https:\/\//i.test(address)
    ? { how: "browser", address: `https${address.slice("https".length)}` }
    : COPY;

/** A repository's page is its address without the `.git` that ends its path. */
const repository: Resolver = (address) =>
  page(address.replace(/^(https:\/\/[^/?#]+\/[^?#]*[^/?#])\.git$/i, "$1"));

/** A path, by the signs the contract gives one: `/srv/a`, `host:/srv/a`; or as an address: `file:///srv/a`. */
const path: Resolver = (address) =>
  /^(file:\/\/|([\w.~+,:-]+:)?\/(?!.*\/\/)(?!\/)[\w.~+,:/-]*$)/i.test(address)
    ? { how: "folder" }
    : COPY;

const program =
  (...schemes: string[]): Resolver =>
  (address) => {
    const [, scheme = ""] = /^([a-z]\w*):\/\//i.exec(address) ?? [];
    return schemes.includes(scheme.toLowerCase()) ? { how: "program" } : COPY;
  };

/**
 * A place in a program, by the signs the contract takes in one: whatever scheme it does not refuse. What its
 * names say, a sign-in among them, is Rust's to judge: it opens nothing then, and the card says so.
 */
const place: Resolver = (address) =>
  /^[a-z][a-z\d+.-]*:[!-~]{1,2048}$/.test(address) &&
  !/["'\\@]/.test(address) &&
  programScheme(address) !== null
    ? { how: "program" }
    : COPY;

export const RESOLVERS: Readonly<Record<string, Resolver>> = {
  internal: () => ({ how: "viewer" }),
  https: page,
  git: repository,
  local_fs: path,
  program: place,
  relational: program("postgres", "postgresql"),
  s3: program("s3"),
  ssh_fs: program("sftp"),
};

/** The list by its own keys alone: a kind is a text of somebody's graph, and may be any word. */
const BY_KIND: ReadonlyMap<string, Resolver> = new Map(Object.entries(RESOLVERS));

/** What opening a node with a locator of `kind` and `address` does. A kind nobody knows is copied. */
export const openingOf = (kind: string | null | undefined, address: string): Opening =>
  BY_KIND.get(kind ?? "")?.(address) ?? COPY;
