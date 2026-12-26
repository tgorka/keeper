/** The viewer of a page of Keeperbook whose name does not say it is one, for a host that has the HTML it reads. */

import { saysPage } from "@/lib/keeperbook/page-name";
import { resolveViewerComponent } from "@/lib/viewers";
import { KEEPERBOOK_ENTRY } from "./registry";
import type { ViewerComponent, ViewerEntry } from "./types";

/** `null` where the text is no page's. */
export function pageByItsText(
  text: string,
): { readonly entry: ViewerEntry; readonly Component: ViewerComponent } | null {
  if (!saysPage(text)) return null;
  return { entry: KEEPERBOOK_ENTRY, Component: resolveViewerComponent(KEEPERBOOK_ENTRY) };
}
