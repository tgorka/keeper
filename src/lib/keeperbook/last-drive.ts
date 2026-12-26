/** The drive Keeperbook's shelf shows, kept on this device from one start to the next. */
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import type { ShelfPlace } from "./shelf";

const DRIVE_COOKIE = "keeper_keeperbook_drive";
const YEAR = 60 * 60 * 24 * 365;

export const placeKey = (place: ShelfPlace) =>
  JSON.stringify([place.server, place.domain, place.drive]);

/** Its {@link placeKey}; `null` while none was chosen. */
export function driveUsedLast(): string | null {
  const pair = readCookies()
    .split("; ")
    .find((one) => one.startsWith(`${DRIVE_COOKIE}=`));
  try {
    return pair === undefined ? null : decodeURIComponent(pair.slice(DRIVE_COOKIE.length + 1));
  } catch {
    return null;
  }
}

export function rememberDrive(place: ShelfPlace): void {
  writeCookie(
    `${DRIVE_COOKIE}=${encodeURIComponent(placeKey(place))}; path=/; max-age=${YEAR}; samesite=lax`,
  );
}
