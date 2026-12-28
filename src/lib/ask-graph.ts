/**
 * What keeper asks the graph by itself, with a query nobody pressed for: the counts beside the files, the
 * people, where a thing of the inbox belongs. The graph runs a few queries at once and turns one away that
 * waits longer than its turn, as happens while keeper starts and everything asks at the same time. Such an
 * answer is no failure and holds no rows: it is asked again a moment later. A query a person wrote is not
 * asked again here, since they read the sentence themselves.
 */
import type { CoreClient } from "@/lib/core";
import type { Cypher, GraphCypherOutput } from "@/lib/core/gen/operations";

/** What the graph says then (`keeper-graph` `cypher/asked.rs` `busy`). */
export const BUSY = "Other queries are still running. Try again in a moment.";
/** How long it is left alone before each further try. */
const WAITS_MS = [1_000, 3_000];

export async function askGraph(
  client: Pick<CoreClient, "call">,
  input: Cypher,
): Promise<GraphCypherOutput> {
  let answer = await client.call("graph.cypher", input);
  for (const wait of WAITS_MS) {
    if (answer.problem?.message !== BUSY) break;
    await new Promise((resolve) => setTimeout(resolve, wait));
    answer = await client.call("graph.cypher", input);
  }
  return answer;
}
