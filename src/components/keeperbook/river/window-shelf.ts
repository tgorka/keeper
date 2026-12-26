/**
 * The window's one shelf for the parts on the river. It brings the whole session of a page with it, so no part imports it:
 * their loaders fetch it beside them (`river-parts.ts`), once for all.
 */
import type { Shelf } from "@/lib/keeperbook/shelf";

let shelfNow: (() => Shelf) | null = null;

export async function bringShelf(): Promise<void> {
  shelfNow = (await import("../shelf-host")).keeperbookShelf;
}

export function windowShelf(): Shelf {
  if (shelfNow === null) throw new Error("a part of Keeperbook was drawn before its shelf came");
  return shelfNow();
}
