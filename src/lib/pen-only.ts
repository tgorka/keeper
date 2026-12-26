/**
 * "Pen only": fingers and palms do nothing on the paper of Keeperbook, nor on a map that is written on. One setting per account on
 * this device, which the page and the map both ask here, without loading Keeperbook. It lies in the cookie of the page's
 * preferences (`keeperbook/ui/preferences.ts`), where each writes its own part alone: a page that was opened earlier never
 * brings an old setting back.
 */
import { useSyncExternalStore } from "react";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";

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

/** Remembers `choices` beside what is kept already. */
export function keepChoices(account: string, choices: Record<string, unknown>): void {
  const value = encodeURIComponent(JSON.stringify({ ...keptChoices(account), ...choices }));
  writeCookie(`${cookieName(account)}=${value}; path=/; max-age=${YEAR}; samesite=lax`);
}

const known = new Map<string, boolean>();
const listeners = new Set<() => void>();

export function isPenOnly(account: string = NO_ACCOUNT): boolean {
  let on = known.get(account);
  if (on === undefined) {
    on = keptChoices(account).penOnly === true;
    known.set(account, on);
  }
  return on;
}

export function setPenOnly(on: boolean, account: string = NO_ACCOUNT): void {
  if (isPenOnly(account) === on) return;
  known.set(account, on);
  keepChoices(account, { penOnly: on });
  for (const listener of [...listeners]) listener();
}

/** Hears every change, whoever made it in this window. */
export function onPenOnly(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

export const usePenOnly = (account: string = NO_ACCOUNT): boolean =>
  useSyncExternalStore(onPenOnly, () => isPenOnly(account));

/** Reads everything anew, as another start of keeper does. */
export function forgetPenOnlyForTest(): void {
  known.clear();
}
