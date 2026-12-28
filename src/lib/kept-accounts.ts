/**
 * Whose Matrix account a kept text is of (`kept-texts.ts`), beside who works here: the words of a message, a room or a group
 * belong to the account they were typed for, and somebody else may sign in on this computer after it.
 *
 * - The account stands in the text itself, in its `nodeId`, which no older keeper asks for. It is the Matrix ID: keeper gives an
 *   account another id with every sign-in. What was typed for several accounts is each one's.
 * - A text is shown only while an account of it is signed in ({@link isOffered}): a plain sign-out keeps it, for when that account
 *   comes back.
 * - Where the account's archive is deleted, its texts are over ({@link endsAccount}). That is noted on this device before the sign-out
 *   begins and stays noted until the account signs in again: so it holds after a crash in between, in every window, and for a text
 *   that another window lets go of only later.
 */
import { logFailure } from "@/lib/failure";
import type { AccountVm } from "@/lib/ipc/client";
import { accountsStore } from "@/lib/stores/accounts";

const OF = "matrix:";
/** What the accounts are called, by keeper's own id of each: also those that signed out since. */
const names = new Map<string, string>();

/** A window that holds no list of accounts says what it knows of one. */
export const nameAccount = (accountId: string, userId: string) => names.set(accountId, userId);

/** What a text of these accounts says of them. */
export const ofAccounts = (accountIds: readonly string[]): string =>
  OF + [...new Set(accountIds.map((id) => names.get(id) ?? id))].sort().join(" ");

const ownersOf = (nodeId: string) =>
  nodeId.startsWith(OF) ? nodeId.slice(OF.length).split(" ") : [];

/** Whether the text says of an account at all whose it is. */
export const hasAccount = (nodeId: string): boolean => nodeId.startsWith(OF);

/** Whether the text may be shown while these accounts are signed in. */
export function isOffered(nodeId: string, accounts: readonly AccountVm[]): boolean {
  const owners = ownersOf(nodeId);
  if (owners.length === 0) return true;
  return accounts.some(({ accountId, userId }) =>
    owners.some((owner) => owner === userId || owner === accountId),
  );
}

// ── The accounts whose texts are over ────────────────────────────────────────────────────────

const NOTED = "keeper:kept-texts:ended-accounts";
/** A name as it is noted (cyrb53): it stays here after its account is gone, and need not be read there. */
function fingerprint(name: string): string {
  let [one, two] = [0xdeadbeef, 0x41c6ce57];
  for (let at = 0; at < name.length; at += 1) {
    const unit = name.charCodeAt(at);
    one = Math.imul(one ^ unit, 2654435761);
    two = Math.imul(two ^ unit, 1597334677);
  }
  one = Math.imul(one ^ (one >>> 16), 2246822507) ^ Math.imul(two ^ (two >>> 13), 3266489909);
  two = Math.imul(two ^ (two >>> 16), 2246822507) ^ Math.imul(one ^ (one >>> 13), 3266489909);
  return (4294967296 * (2097151 & two) + (one >>> 0)).toString(36);
}
/** `asked` until the sign-out went through: then they are `over`. */
type End = "asked" | "over";

/** Where it is noted; there is none outside a page. */
const notes = () => (typeof window === "undefined" ? undefined : window.localStorage);

function noted(): Map<string, End> {
  try {
    return new Map(JSON.parse(notes()?.getItem(NOTED) ?? "[]") as [string, End][]);
  } catch (raw) {
    logFailure("keptAccounts.read")(raw);
    return new Map();
  }
}

let ends = noted();
const followers = new Set<() => void>();

function note(change: (ends: Map<string, End>) => void) {
  const next = new Map(ends);
  change(next);
  ends = next;
  try {
    if (next.size === 0) notes()?.removeItem(NOTED);
    else notes()?.setItem(NOTED, JSON.stringify([...next]));
  } catch (raw) {
    // It holds in this page all the same.
    logFailure("keptAccounts.note")(raw);
  }
  for (const follower of followers) follower();
}

/** `follower` hears that there may be texts that are over now ({@link isEnded}). */
export const followEnds = (follower: () => void) => void followers.add(follower);

/** Whether every account of the text was signed out with all that was theirs. */
export function isEnded(nodeId: string): boolean {
  if (ends.size === 0) return false;
  const owners = ownersOf(nodeId);
  return owners.length > 0 && owners.every((owner) => ends.get(fingerprint(owner)) === "over");
}

/** Another window may have noted something: read it again. */
export function readEndsAgain(): void {
  ends = noted();
  for (const follower of followers) follower();
}

/** This account is about to sign out, and its archive goes with it. Say then whether it did. */
export function endsAccount(accountId: string): (isOver: boolean) => void {
  const { accounts } = accountsStore.getState();
  const userId = names.get(accountId);
  // Signed in here twice, the other one still is.
  const isTwice = accounts.some((one) => one.userId === userId && one.accountId !== accountId);
  const owners = (userId === undefined || isTwice ? [accountId] : [accountId, userId]).map(
    fingerprint,
  );
  note((all) => {
    for (const owner of owners) all.set(owner, "asked");
  });
  return (isOver) =>
    note((all) => {
      for (const owner of owners) {
        if (isOver) all.set(owner, "over");
        else all.delete(owner);
      }
    });
}

/**
 * These are the accounts of this start, as far as they could be read. Of one that is not among them the sign-out went through, though
 * keeper was ended before it could say so; one that is here did not sign out, and its texts stay.
 */
export function accountsRestored(accounts: readonly AccountVm[]): void {
  if (![...ends.values()].includes("asked")) return;
  note((all) => {
    for (const [owner, end] of all) {
      if (end !== "asked") continue;
      if (
        accounts.some(
          (one) => fingerprint(one.userId) === owner || fingerprint(one.accountId) === owner,
        )
      )
        all.delete(owner);
      else all.set(owner, "over");
    }
  });
}

accountsStore.subscribe(({ accounts }, before) => {
  if (accounts === before.accounts) return;
  const come = accounts.filter(
    ({ accountId }) => !before.accounts.some((one) => one.accountId === accountId),
  );
  for (const { accountId, userId } of come) names.set(accountId, userId);
  // They are here again: what they type from now on is theirs to keep.
  const back = come
    .map(({ userId }) => fingerprint(userId))
    .filter((one) => ends.get(one) === "over");
  if (back.length > 0) {
    note((all) => {
      for (const one of back) all.delete(one);
    });
  }
});

if (typeof window !== "undefined") {
  window.addEventListener("storage", ({ key }) => {
    if (key === NOTED) readEndsAgain();
  });
}

/** Test-only. */
export function resetKeptAccountsForTest(): void {
  names.clear();
  notes()?.removeItem(NOTED);
  ends = new Map();
}
