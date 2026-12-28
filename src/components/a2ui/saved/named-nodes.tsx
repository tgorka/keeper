/**
 * The nodes a panel names, as the question before a save shows them (D-125): keeper ties the panel to these and to no
 * other. Their titles are keeper's own reading of this device's graph, for whoever saves; nothing of them is written.
 */
import { useEffect, useState } from "react";
import { nodeRefResolver } from "@/components/a2ui/node-ref-resolver";
import { coreClient } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { nodesNamed } from "@/lib/stores/a2ui/panel-page";
import { plainLine } from "@/lib/stores/a2ui/saved-names";
import { type DrivePlace, placeKey } from "@/lib/stores/a2ui/saved-places";
import { a2uiApp } from "@/lib/stores/a2ui-app";
import { readWireReach } from "@/lib/stores/wire-reach";

export interface NamedNode {
  readonly id: string;
  readonly title: string;
}

const NONE: readonly NamedNode[] = [];

/**
 * The nodes of the drive's own domain that the panel named when the form opened and this device can show; none while
 * they are looked for. Captured once on open so an agent redrawing while the form stands never adds nodes under the
 * person.
 */
export function useNamedNodes(surfaceId: string, place: DrivePlace | null): readonly NamedNode[] {
  const [components] = useState(
    () => a2uiApp().store.getState().surfaces[surfaceId]?.components ?? null,
  );
  const ids = place === null || !place.hasGraph ? [] : nodesNamed(components, place.domain);
  const asked = place === null || !place.hasGraph ? "" : `${placeKey(place)} ${ids.join(" ")}`;
  const [found, setFound] = useState<{ asked: string; nodes: readonly NamedNode[] }>({
    asked: "",
    nodes: NONE,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: `asked` is all of it, and the same while a panel is redrawn
  useEffect(() => {
    if (place === null || ids.length === 0) return;
    let live = true;
    const { domain, server } = place;
    const resolver = nodeRefResolver({
      client: coreClient(),
      reach: readWireReach,
      domains: [{ server, domain }],
    });
    const read = ids.map(async (id) => {
      const facts = await resolver.resolve(nodeLink(domain, id));
      return facts === null ? null : { id, title: plainLine(facts.title) || "Untitled" };
    });
    void Promise.all(read).then((nodes) => {
      if (live) setFound({ asked, nodes: nodes.filter((one) => one !== null) });
    });
    return () => {
      live = false;
    };
  }, [asked]);
  return found.asked === asked ? found.nodes : NONE;
}

/** What a save leaves beside the file and, where the drive has one, in its graph, and who sees that. */
export function graphSentence({
  label,
  own,
  hasGraph,
}: Pick<DrivePlace, "label" | "own" | "hasGraph">): string {
  const page = "Beside it keeper writes a page of this panel";
  if (!hasGraph) return `${page}.`;
  return own
    ? `${page}, and adds both to the graph of ${label}.`
    : `${page}. Everybody with access to ${label} sees both in its graph too.`;
}

export function NamedNodes({ id, nodes }: { id?: string; nodes: readonly NamedNode[] }) {
  if (nodes.length === 0) return null;
  return (
    <div id={id} className="flex min-w-0 flex-col gap-1 text-sm text-muted-foreground">
      <p>In the graph they are tied to what the panel names:</p>
      <ul className="flex min-w-0 flex-col gap-0.5 pl-4">
        {nodes.map(({ id, title }) => (
          <li key={id} className="min-w-0 list-disc break-words">
            <bdi>{title}</bdi>
          </li>
        ))}
      </ul>
    </div>
  );
}
