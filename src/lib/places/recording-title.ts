/**
 * Small pure naming helpers shared between `signals.ts` (which runs with the
 * map's first lazy chunk) and `recordings.tsx` (which loads lazily after the
 * map via `laterFeed`). Keeping them out of `recordings.tsx` prevents the whole
 * Recordings place from being pulled into the map's initial chunk.
 */

/** `Dec 18, 2:03 PM`, with its year once that is not this one. */
export function whenLabel(ms: number): string {
  const at = new Date(ms);
  return at.toLocaleString(undefined, {
    year: at.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

/** Its title, else when it was made: an untitled recording is never a blank line. */
export function titleOf(title: string | null, startedMs: number | null, folder: string): string {
  const said = title?.trim() ?? "";
  if (said !== "") return said;
  if (startedMs !== null) return `Recording of ${whenLabel(startedMs)}`;
  return folder.split("/").filter(Boolean).pop() ?? "Recording";
}
