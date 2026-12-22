/**
 * `graph.search` over the fixture drives (epic-journey-search): the hits `graph.find` would give,
 * as ranked hits with a title cut at the words.
 */
import type {
  GraphSearchInput,
  GraphSearchOutput,
  GraphSearchPartVm,
} from "@/lib/core/gen/operations";
import { findNodes } from "./river-fixture";

/** `text` cut where `needle` is in it. */
export function parts(text: string, needle: string): GraphSearchPartVm[] {
  const at = needle === "" ? -1 : text.toLowerCase().indexOf(needle.toLowerCase());
  if (at < 0) return [{ text, hit: false }];
  return [
    { text: text.slice(0, at), hit: false },
    { text: text.slice(at, at + needle.length), hit: true },
    { text: text.slice(at + needle.length), hit: false },
  ].filter((part) => part.text !== "");
}

export function searchNodes(input: GraphSearchInput): GraphSearchOutput {
  const { mode: _mode, text, limit, ...rest } = input;
  const page = findNodes({ ...rest, text, direct: false, limit: limit ?? 30 });
  return {
    ok: true,
    domain: page.domain,
    revision: page.revision,
    count: page.count,
    next: page.next ?? null,
    hits: page.groups.flatMap((group) =>
      group.hits.map((hit, index) => ({
        placed: {
          node: hit.node,
          incoming: hit.incoming,
          file_extension: hit.file_extension ?? null,
          collection: group.collection ?? null,
          path: group.path,
        },
        file: null,
        score: Math.max(1, 900 - index),
        reasons: ["name" as const],
        title: parts(hit.node.title, text.trim()),
        passage: [],
      })),
    ),
    index: { words: "ready", meaning: "ready", indexed: 1, total: 1 },
  };
}
