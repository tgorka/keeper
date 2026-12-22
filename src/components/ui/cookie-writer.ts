// SPDX-License-Identifier: Apache-2.0
/**
 * The one place `document.cookie` is assigned.
 *
 * **Why a module for one statement.** This codebase remembers small pieces of
 * UI state in cookies rather than `localStorage` — see `src/lib/column-widths.ts`
 * for the argument. Biome's `suspicious/noDocumentCookie` disagrees, and it is
 * switched off for `src/components/ui/**` and nowhere else. Before this file,
 * the convention that kept the two facts compatible was implicit: the pure
 * *builder* lives in `src/lib` where it can be unit-tested against a string,
 * and the impure *assignment* lives here. Story 45.1 and 45.4 each added a
 * store that assigned directly from `src/lib`, and each would have needed its
 * own suppression comment — which is how a rule ends up disabled in six files
 * and enforced in none.
 *
 * So: builders stay pure and testable, this is the only statement that writes,
 * and the suppression is written down once with its reason.
 *
 * **A page that has no jar.** WebKitGTK keeps no cookie for an address of an
 * app's own (`tauri://localhost`, keeper's on Linux): the assignment does
 * nothing and the jar reads empty, so every fold, width and choice was gone at
 * the next start. What such a page is given to remember stands in
 * `localStorage` instead, and {@link readCookies} reads both as one. Where
 * there is a jar, nothing is ever put beside it.
 */

/** Stands in for the jar where there is none: `name=value` by name. */
const BESIDE = "keeper.cookies";

/** The name of a `name=value` pair. */
const nameOf = (pair: string): string => pair.slice(0, Math.max(0, pair.indexOf("="))).trim();

const inJar = (name: string): boolean =>
  document.cookie.split(";").some((pair) => nameOf(pair) === name);

function beside(): Record<string, string> {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(BESIDE) ?? "{}");
    if (typeof kept !== "object" || kept === null) return {};
    return Object.fromEntries(
      Object.entries(kept).filter(
        ([name, pair]) => typeof pair === "string" && nameOf(pair) === name,
      ),
    );
  } catch {
    return {};
  }
}

/** Everything remembered, in the shape of `document.cookie`: what a reader is to be given. */
export function readCookies(): string {
  if (typeof document === "undefined") return "";
  const jar = document.cookie;
  const kept = Object.entries(beside()).flatMap(([name, pair]) => (inJar(name) ? [] : [pair]));
  return [...(jar === "" ? [] : [jar]), ...kept].join("; ");
}

/**
 * Write a fully-formed cookie assignment string.
 *
 * The caller composes the whole `name=value; path=/; max-age=...` string,
 * because the escaping and the expiry policy are the caller's decision and are
 * covered by the caller's own tests. This function exists to perform the
 * assignment, not to have an opinion about it.
 */
export function writeCookie(assignment: string): void {
  // biome-ignore lint/suspicious/noDocumentCookie: cookies are this codebase's
  // deliberate choice for small UI state (see the module doc and
  // src/lib/column-widths.ts); this is the single assignment site that choice
  // is allowed, so the rule stays on everywhere else.
  document.cookie = assignment;
  const [pair = ""] = assignment.split(";");
  const name = nameOf(pair);
  const forgotten = /;\s*max-age=(?:0|-\d+)\s*(?:;|$)/i.test(assignment);
  try {
    const kept = beside();
    if (forgotten || inJar(name)) {
      if (!(name in kept)) return;
      delete kept[name];
    } else kept[name] = pair.trim();
    localStorage.setItem(BESIDE, JSON.stringify(kept));
  } catch {
    // A full or refused store costs the person the memory, never the choice.
  }
}
