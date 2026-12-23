/**
 * What a stone's or a row's menu says of topics (D-71): `New topic in …` in the wiki and in a topic,
 * `Move to another topic…` for a page of one, and nothing anywhere else. Where it cannot be done it is
 * there, off, with the reason. It comes a moment after the menu, which it is asked for by.
 */
import { Tag, Tags } from "lucide-react";
import type { CoreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import type { Place } from "./atlas";
import type { RiverMenuEntry } from "./context-menu";
import { offersOf, type TopicAsk } from "./topics";

export async function topicEntries(
  client: CoreClient,
  places: readonly Place[],
  node: GraphRiverNodeVm,
  ask: (ask: TopicAsk) => void,
): Promise<RiverMenuEntry[]> {
  const acts = await offersOf(client, places, node);
  if (acts.length === 0) return [];
  const items = acts.map(({ act, offers }): RiverMenuEntry => {
    const reasons = [...new Set(offers.map(({ why }) => why))];
    return {
      kind: "item",
      id: `topic-${act}`,
      label: act === "new" ? `New topic in ${node.title}…` : "Move to another topic…",
      icon: act === "new" ? <Tags className="size-3.5" /> : <Tag className="size-3.5" />,
      ...(reasons.includes(null) ? {} : { why: reasons.join(" ") }),
      onSelect: () => ask({ act, node, offers }),
    };
  });
  return [{ kind: "separator", id: "sep-topics" }, ...items];
}
