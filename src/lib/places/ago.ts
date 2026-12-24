/** How old a reading is, in words: `just now`, `4 seconds ago`, `2 hours ago`. */
import { countLabel } from "@/lib/count-label";

export function ago(ms: number): string {
  const seconds = Math.floor(ms / 1_000);
  if (seconds < 1) return "just now";
  const of = (count: number, one: string) => `${countLabel(count, { one, many: `${one}s` })} ago`;
  if (seconds < 60) return of(seconds, "second");
  if (seconds < 3_600) return of(Math.floor(seconds / 60), "minute");
  if (seconds < 86_400) return of(Math.floor(seconds / 3_600), "hour");
  return of(Math.floor(seconds / 86_400), "day");
}
