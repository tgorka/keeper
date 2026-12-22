/** `graph.cypher` and `graph.vocabulary` over the fixture drives (epic-journey-search). */
import type {
  Cypher,
  GraphCypherOutput,
  GraphVocabularyOutput,
  Vocabulary,
} from "@/lib/core/gen/operations";
import { riverRevision } from "./river-fixture";

export function runCypher(input: Cypher): GraphCypherOutput {
  return {
    ok: true,
    domain: input.target.domain,
    revision: riverRevision(),
    columns: [],
    rows: [],
    truncated: false,
    elapsed_ms: 1,
    problem: null,
  };
}

export function readVocabulary(input: Vocabulary): GraphVocabularyOutput {
  return {
    ok: true,
    domain: input.target.domain,
    revision: riverRevision(),
    kinds: [
      { name: "Collection", label: "folder", count: 24 },
      { name: "Resource", label: "file", count: 96 },
    ],
    relations: [
      { name: "contains", label: "contains", count: 119 },
      { name: "links_to", label: "links to", count: 12 },
    ],
    joins: [
      { relation: "contains", from: "Collection", to: "Collection", count: 23 },
      { relation: "contains", from: "Collection", to: "Resource", count: 96 },
      { relation: "links_to", from: "Resource", to: "Resource", count: 12 },
    ],
    properties: [],
    tags: [],
    functions: [],
  };
}
