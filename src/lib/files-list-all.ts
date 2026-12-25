import { filesReadonlyList } from "@/lib/ipc/client";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { ReadOnlyListingVm } from "@/lib/ipc/gen/ReadOnlyListingVm";

/** Safety cap so a malformed repeating cursor can never loop forever. */
const MAX_PAGES = 200;

/**
 * Fetches every page of a folder listing by following `next` cursors while keeping page 1 as a
 * plain 3-argument `filesReadonlyList(domain, drive, path)` call.
 */
export async function filesReadonlyListAll(
  domain: string,
  drive: string,
  path: string,
): Promise<ReadOnlyListingVm> {
  const first = await filesReadonlyList(domain, drive, path);
  if (first.next == null) return first;
  const entries: ReadOnlyEntryVm[] = [...first.entries];
  const seen = new Set(entries.map((entry) => entry.id));
  let cursor: string | null | undefined = first.next;
  let lastTotal = first.total;
  for (let pageIndex = 1; pageIndex < MAX_PAGES && cursor != null; pageIndex += 1) {
    const page = await filesReadonlyList(domain, drive, path, { after: cursor });
    for (const entry of page.entries) {
      if (!seen.has(entry.id)) {
        seen.add(entry.id);
        entries.push(entry);
      }
    }
    lastTotal = page.total ?? lastTotal;
    if (page.next == null || page.next === cursor) {
      cursor = undefined;
      break;
    }
    cursor = page.next;
  }
  return {
    ...first,
    entries,
    next: cursor ?? undefined,
    total: lastTotal,
  };
}
