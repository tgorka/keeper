/**
 * The saved states whose nodes do not stand whole yet (D-125): what this device still owes the graph for the person at
 * work, by ids alone. It outlives the window, so the nodes are made after a restart too (`panel-nodes.ts`).
 */
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { principalNow } from "@/lib/keeperbook/session/principal";

/** The title the drive's daily import gives a node of outside content that was there before the person's. */
export const OUTSIDE_TITLE = "outside content";

/** Whether the graph has no node for a file, or only the import's, which says nothing of it. */
export const isUntold = ({ node }: { readonly node: { readonly title: string } | null }): boolean =>
  node === null || node.title === OUTSIDE_TITLE;

/** A state that was saved here and whose node does not stand whole yet, with the nodes the person was shown then. */
interface Owed {
  readonly by: string;
  readonly entry: string;
  readonly about: readonly string[];
}

/** Ids alone, no title and no name; it holds the last few, for a cookie has little room. */
const COOKIE = "keeper_a2ui_nodes_owed";
const COOKIE_MAX = 3000;
const YEAR = 60 * 60 * 24 * 365;

/** A mark of who is at work, from which nobody is read back. */
function me(): string {
  let sum = 0x811c9dc5;
  for (const char of principalNow() ?? "")
    sum = Math.imul(sum ^ (char.codePointAt(0) ?? 0), 0x01000193) >>> 0;
  return sum.toString(16);
}

function owedNow(): readonly Owed[] {
  const pair = readCookies()
    .split("; ")
    .find((one) => one.startsWith(`${COOKIE}=`));
  const value = pair?.slice(COOKIE.length + 1) ?? "";
  return value.split("_").flatMap((one) => {
    const [by, entry, ...about] = one.split(".");
    return by && entry ? [{ by, entry, about }] : [];
  });
}

function keepOwed(owed: readonly Owed[]): void {
  const kept = [...owed];
  const text = () => kept.map(({ by, entry, about }) => [by, entry, ...about].join(".")).join("_");
  while (text().length > COOKIE_MAX) kept.shift();
  writeCookie(`${COOKIE}=${text()}; path=/; max-age=${kept.length === 0 ? 0 : YEAR}; samesite=lax`);
}

const IN_A_COOKIE = /^[A-Za-z0-9-]+$/;

/** The node of the state `entry`, just saved, is owed, with edges to `about`. */
export function oweNode(entry: string, about: readonly string[]): void {
  if (!IN_A_COOKIE.test(entry)) return;
  const others = owedNow().filter((one) => one.entry !== entry);
  const shown = about.filter((id) => IN_A_COOKIE.test(id));
  keepOwed([...others, { by: me(), entry, about: shown }]);
}

/** What is owed of `entry` to whoever is at work now. */
export const owedOf = (entry: string): Owed | undefined => {
  const by = me();
  return owedNow().find((one) => one.entry === entry && one.by === by);
};
/** Its node stands whole. */
export const paid = (entry: string): void =>
  keepOwed(owedNow().filter((one) => one.entry !== entry));
