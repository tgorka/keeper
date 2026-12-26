import { Link2 } from "lucide-react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { type Atlas, driveKey, type FinderHit } from "./atlas";
import { connectionFilter, readLinks } from "./connection-read";
import { FIND_PAGE, type Finder } from "./use-finder";

const failed = logFailure("journey.countLinks");
type Counts = Map<string, number | null>;
type Batch = { drive: DomainVm; ids: Map<string, string> };

async function count(atlas: Atlas, { drive, ids }: Batch): Promise<Counts> {
  const counts: Counts = new Map();
  try {
    const result = await readLinks(
      atlas,
      drive,
      `MATCH (n)-[r]-() WHERE n.id IN $ids AND ${connectionFilter}
       RETURN n.id AS file, count(DISTINCT r) AS links`,
      { ids: [...ids.keys()] },
    );
    if (result.truncated) throw new Error("Incomplete link counts");
    for (const [file, n] of result.rows) {
      const id = ids.get(String(file.value));
      if (!id || typeof n.value !== "number") throw new Error("Invalid link count");
      counts.set(id, n.value);
    }
  } catch (error) {
    failed(error);
    for (const id of ids.values()) counts.set(id, null);
  }
  return counts;
}

// A first page belongs to exactly one question, atlas and refresh. Keep
// its pending reads too, so appending a page never rereads earlier files.
const pages = new WeakMap<object, Map<string, Promise<Counts>>>();

export async function rowCounts(
  atlas: Atlas,
  first: NonNullable<Finder["results"]["first"]>,
  hits: readonly FinderHit[],
) {
  // They are counted by a query, and without one a file has no way to them.
  if (!atlas.queries) return { first, unavailable: false, button: () => null };
  let reads = pages.get(first);
  if (!reads) {
    reads = new Map();
    pages.set(first, reads);
  }
  const needed = new Set<Promise<Counts>>();
  for (let start = 0; start < hits.length; start += FIND_PAGE) {
    const batches = new Map<string, Batch>();
    for (const { node } of hits.slice(start, start + FIND_PAGE)) {
      if (node.kind === "Collection") continue;
      const known = reads.get(node.id);
      if (known) {
        needed.add(known);
        continue;
      }
      // An atlas merges equal folders, never two files.
      const place = atlas.placesOf(node.id)[0];
      if (!place) {
        needed.add(Promise.resolve(new Map([[node.id, null]])));
        continue;
      }
      const key = driveKey(place.drive);
      const batch = batches.get(key) ?? { drive: place.drive, ids: new Map<string, string>() };
      batch.ids.set(place.id, node.id);
      batches.set(key, batch);
    }
    for (const batch of batches.values()) {
      const read = count(atlas, batch);
      for (const id of batch.ids.values()) reads.set(id, read);
      needed.add(read);
    }
  }
  const counts = new Map((await Promise.all(needed)).flatMap((part) => [...part]));
  return {
    first,
    unavailable: [...counts.values()].includes(null),
    button(hit: FinderHit, open: (hit: FinderHit) => void, preview = false) {
      const n = counts.get(hit.node.id);
      if (!n && n !== null) return null;
      const label = n === null ? "Link count unavailable" : `${n} ${n === 1 ? "link" : "links"}`;
      return (
        <button
          type="button"
          className="writing-links"
          aria-label={`${label} for ${hit.node.title}. Show connections`}
          title={label}
          onClick={(e) => {
            e.stopPropagation();
            open(hit);
          }}
        >
          <Link2 size={15} aria-hidden />
          {preview ? "Links" : (n ?? "?")}
        </button>
      );
    },
  };
}
