/**
 * The saved states whose nodes do not stand whole yet (D-125): what this device still owes the graph for the person at
 * work, by ids alone. It outlives the window, so the nodes are made after a restart too (`panel-nodes.ts`).
 *
 * Fails closed when nobody is signed in or identity mirrors have not settled (`principalNow() === null`): nothing is
 * owed, read, or paid then, and another person's cookie entries are never touched.
 */
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { principalNow } from "@/lib/keeperbook/session/principal";

/** The title the drive's daily import gives a node of outside content that was there before the person's. */
export const OUTSIDE_TITLE = "outside content";

/** Whether the graph has no node for a file, or only an active import placeholder, which says nothing of it. */
export const isUntold = ({
  node,
}: {
  readonly node: { readonly title: string; readonly lifecycle?: string } | null;
}): boolean =>
  node === null ||
  (node.lifecycle !== "archived" && node.lifecycle !== "merged" && node.title === OUTSIDE_TITLE);

/** A state that was saved or undone here and whose node does not stand whole yet, with the nodes shown then. */
export interface Owed {
  readonly by: string;
  readonly entry: string;
  readonly about: readonly string[];
  /** Only `Undo` revives an archived state node; a plain save-owed entry leaves a person-archived node archived. */
  readonly revive: boolean;
}

/** Ids alone, no title and no name; it holds the last few, for a cookie has little room. */
const COOKIE = "keeper_a2ui_nodes_owed";
const COOKIE_MAX = 3000;
const YEAR = 60 * 60 * 24 * 365;

/** A mark of who is at work, from which nobody is read back; `null` while nobody is known. */
function markOf(who: string | null): string | null {
  if (who === null) return null;
  let sum = 0x811c9dc5;
  for (const char of who) sum = Math.imul(sum ^ (char.codePointAt(0) ?? 0), 0x01000193) >>> 0;
  return sum.toString(16);
}

function owedNow(): readonly Owed[] {
  const pair = readCookies()
    .split("; ")
    .find((one) => one.startsWith(`${COOKIE}=`));
  const value = pair?.slice(COOKIE.length + 1) ?? "";
  return value.split("_").flatMap((one) => {
    const [by, rawEntry, ...about] = one.split(".");
    const revive = rawEntry?.startsWith("~") ?? false;
    const entry = revive ? rawEntry.slice(1) : (rawEntry ?? "");
    return by && entry ? [{ by, entry, about, revive }] : [];
  });
}

function keepOwed(owed: readonly Owed[]): void {
  const kept = [...owed];
  const text = () =>
    kept
      .map(({ by, entry, about, revive }) =>
        [by, `${revive ? "~" : ""}${entry}`, ...about].join("."),
      )
      .join("_");
  while (text().length > COOKIE_MAX) kept.shift();
  writeCookie(`${COOKIE}=${text()}; path=/; max-age=${kept.length === 0 ? 0 : YEAR}; samesite=lax`);
}

const IN_A_COOKIE = /^[A-Za-z0-9-]+$/;

/** The node of the state `entry` is owed, with edges to `about`. No-op while nobody is known. */
export function oweNode(
  entry: string,
  about: readonly string[],
  options?: { readonly principal?: string | null; readonly revive?: boolean },
): void {
  const principal =
    options !== undefined && "principal" in options ? (options.principal ?? null) : principalNow();
  const by = markOf(principal);
  if (by === null || !IN_A_COOKIE.test(entry)) return;
  const current = owedNow();
  const existing = current.find((one) => one.entry === entry && one.by === by);
  const others = current.filter((one) => !(one.entry === entry && one.by === by));
  const shown = about.filter((id) => IN_A_COOKIE.test(id));
  const revive = options?.revive === true;
  const edges = revive && shown.length === 0 ? (existing?.about ?? []) : shown;
  keepOwed([...others, { by, entry, about: edges, revive }]);
}

/** What is owed of `entry` to `principal` (default: whoever is at work now); `undefined` while nobody is known. */
export const owedOf = (
  entry: string,
  principal: string | null = principalNow(),
): Owed | undefined => {
  const by = markOf(principal);
  return by === null ? undefined : owedNow().find((one) => one.entry === entry && one.by === by);
};

/** Its node stands whole for `principal` (default: whoever is at work now); leaves other people's entries untouched. */
export const paid = (entry: string, principal: string | null = principalNow()): void => {
  const by = markOf(principal);
  if (by === null) return;
  const before = owedNow();
  const after = before.filter((one) => !(one.entry === entry && one.by === by));
  if (after.length !== before.length) keepOwed(after);
};
