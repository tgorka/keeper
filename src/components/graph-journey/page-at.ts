/** For what comes after the map alone, the preview and the Inspector: the map's own chunk has no part of it. */
import { pageRowTitle } from "@/lib/keeperbook/river/page-row";
import type { FinderHit, Place } from "./atlas";
import { type KeeperbookPort, partOf } from "./page-parts";

export const previewPart = partOf("loadPagePreview", "this page");
export const factsPart = partOf("loadPageFacts", "this page");

/** Where the page `hit` is lies, for what Keeperbook says of it; `null` for any other file, or where nothing says it. */
export function pageAt(
  port: KeeperbookPort | undefined,
  hit: FinderHit | null | undefined,
  at: Place | null,
): { server: string; domain: string; node: string } | null {
  if (hit == null || at === null || port === undefined) return null;
  if (pageRowTitle(hit.node.title, hit.fileExtension) === null) return null;
  return { server: at.drive.server, domain: at.drive.domain, node: at.id };
}
