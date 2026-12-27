/**
 * "Pen only": fingers and palms do nothing on the paper of Keeperbook, nor on a map that is written on. One setting per account on
 * this device, which the page and the map both ask here, without loading Keeperbook. It lies in the cookie of the page's
 * preferences (`keeperbook/ui/preferences.ts`), where each writes its own part alone: a page that was opened earlier never
 * brings an old setting back.
 */
import { useSyncExternalStore } from "react";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { keepNow } from "@/lib/keep-now";

/** Whose the setting is while nobody has an account here. */
export const NO_ACCOUNT = "device";

const YEAR = 60 * 60 * 24 * 365;
const cookieName = (account: string) =>
  `keeper_keeperbook_${account.replace(/[^A-Za-z0-9]/g, (sign) => `.${sign.charCodeAt(0).toString(16)}`)}`;

/** What this device remembers of how `account` writes; empty where nothing is kept, or nothing that can be read. */
export function keptChoices(account: string): Record<string, unknown> {
  const begin = `${cookieName(account)}=`;
  const pair = readCookies()
    .split(";")
    .find((one) => one.trim().startsWith(begin));
  try {
    const kept: unknown = JSON.parse(decodeURIComponent(pair?.trim().slice(begin.length) ?? "{}"));
    return typeof kept === "object" && kept !== null ? { ...kept } : {};
  } catch {
    return {};
  }
}

/** Remembers `choices` beside what is kept already, also when keeper is ended right after. */
export function keepChoices(account: string, choices: Record<string, unknown>): void {
  const value = encodeURIComponent(JSON.stringify({ ...keptChoices(account), ...choices }));
  writeCookie(`${cookieName(account)}=${value}; path=/; max-age=${YEAR}; samesite=lax`);
  keepNow();
}

const known = new Map<string, boolean>();
const listeners = new Set<() => void>();

/**
 * Looks again at what is kept: another window of keeper may have changed it. Where nothing can be kept, what was chosen here holds.
 */
export function readPenOnlyAnew(): void {
  let changed = false;
  for (const [account, was] of known) {
    const { penOnly } = keptChoices(account);
    if (typeof penOnly !== "boolean" || penOnly === was) continue;
    known.set(account, penOnly);
    changed = true;
  }
  if (changed) for (const listener of [...listeners]) listener();
}

export function isPenOnly(account: string = NO_ACCOUNT): boolean {
  let on = known.get(account);
  if (on === undefined) {
    on = keptChoices(account).penOnly === true;
    known.set(account, on);
  }
  return on;
}

export function setPenOnly(on: boolean, account: string = NO_ACCOUNT): void {
  readPenOnlyAnew();
  if (isPenOnly(account) === on) return;
  known.set(account, on);
  keepChoices(account, { penOnly: on });
  for (const listener of [...listeners]) listener();
}

/** Hears every change; one of another window once this one has the focus again. */
export function onPenOnly(listener: () => void): () => void {
  if (listeners.size === 0) {
    window.addEventListener("focus", readPenOnlyAnew);
    // While nobody followed it, nobody heard of the focus either.
    readPenOnlyAnew();
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0) window.removeEventListener("focus", readPenOnlyAnew);
  };
}

export const usePenOnly = (account: string = NO_ACCOUNT): boolean =>
  useSyncExternalStore(onPenOnly, () => isPenOnly(account));

/** Reads everything anew, as another start of keeper does. */
export function forgetPenOnlyForTest(): void {
  known.clear();
}
