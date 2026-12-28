import { askGraph } from "@/lib/ask-graph";
import type { DomainVm } from "@/lib/core/gen/operations";
import type { Atlas } from "./atlas";

// The replica spells tags HAS_TAG. Everything except membership and tags is
// a connection, including relation kinds this version of keeper has never seen.
export const connectionFilter = "NOT type(r) IN ['contains', 'HAS_TAG']";

export async function readLinks(
  atlas: Atlas,
  { domain, server }: DomainVm,
  query: string,
  params: Record<string, string | string[]>,
) {
  const result = await askGraph(atlas.client, {
    target: { domain, server },
    query,
    params: JSON.stringify(params),
    limit: 1000,
  });
  if (!result.ok || result.problem) throw new Error(result.problem?.message ?? "Links unavailable");
  return result;
}
