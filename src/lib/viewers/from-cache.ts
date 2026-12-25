/**
 * What keeper draws of a file that has only a body in this device's cache: one of a read-only root, on
 * the map, or an older version of a file.
 */
import type { ViewerEntry } from "./types";

/** The viewers that draw such a file: text, media, PDF, a page, and unknown (probed as UTF-8 text). */
const FROM_CACHE: ReadonlySet<string> = new Set([
  "text",
  "image",
  "video",
  "audio",
  "keeperbook-page",
  "unknown",
]);

/**
 * Whether the viewer for `entry` can draw a file of a read-only root at all: text (read whole),
 * an image, a video or a sound, a PDF, or an unregistered extension/extensionless file that may
 * hold UTF-8 text (C1-REQ-05). Any other — a document keeper draws only from a synced folder,
 * a transcript — shows a sentence from the name alone, so nothing is brought to this device for it.
 */
export function readsBody(entry: ViewerEntry): boolean {
  if (entry.viewer === "document") return entry.format === "pdf";
  return FROM_CACHE.has(entry.viewer);
}
