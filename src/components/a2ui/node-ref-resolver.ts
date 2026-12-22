/**
 * keeper's resolver of `keeper:graph/v1` node links (RJ/AD-6, INV-12): what a host of graph surfaces
 * puts in {@link NodeRefContext}.
 *
 * `link.resolve`, then the link's domain must be one the wire reaches (`wire.domains`, the person's
 * listed pairs: the reach an agent owner has) — on the journey's server when a journey hosts the
 * surface — then one `graph.river` frame focused on the node reads its title, kind and path from the
 * replica. Every failure answers `null`, which every reference renders "Not available" alike
 * (E03-REQ-04). With a `focus`, a node of a drive on the journey's map is focusable (its slots);
 * without one (the Panel Strip), references are text with keeper's facts.
 *
 * This module imports no `@a2ui/*`: the Panel Strip's chrome, in keeper's first chunk, builds one.
 */
import type { NodeFacts, NodeRefResolver } from "@/components/a2ui/node-ref-context";
import type { CoreClient } from "@/lib/core";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import type { WireReachVm } from "@/lib/ipc/gen/WireReachVm";

/** A node a reference resolved to, and where it sits: what a focus travels by. */
export interface ResolvedNode {
  facts: NodeFacts;
  /** The drive the node is in. */
  domain: { server: string; domain: string };
  /** The node, as the replica's frame answered it. */
  node: GraphRiverNodeVm;
  /** From the domain's root to the node's collection, the node itself not included. */
  path: GraphRiverNodeVm[];
}

/** Where a resolver reads, and what it may do with a node. */
export interface NodeRefResolverOptions {
  client: Pick<CoreClient, "call">;
  /**
   * The drives on the journey's map: a reference then resolves on their servers only, and a node of
   * one of them is focusable. Absent: any server `link.resolve` answers, still under the wire's
   * reach.
   */
  domains?: readonly { server: string; domain: string }[] | null;
  /**
   * The wire's reach on this device, the person's listed pairs, read fresh for every resolution
   * (`readWireReach`); a rejection is a failure, never an empty reach kept.
   */
  reach: () => Promise<readonly WireReachVm[]>;
  /** Move the journey to a resolved node, as a search result's pick does. Absent: text only. */
  focus?: (resolved: ResolvedNode) => void;
}

/**
 * keeper's resolver of node links: `link.resolve`, the reach (and server) check, then one
 * `graph.river` frame focused on the node. A link's answer is kept for the resolver's life, which a
 * host keys on the wire's settings generation (`wireReachStore`), so a change of reach drops it; a
 * read that failed (a rejection) is not kept. Every failure answers `null`.
 */
export function nodeRefResolver(options: NodeRefResolverOptions): NodeRefResolver {
  const { client, reach, focus } = options;
  const domains = options.domains ?? null;
  const read = new Map<string, Promise<ResolvedNode | null>>();
  const known = new Map<string, ResolvedNode>();

  const resolveNode = async (link: string): Promise<ResolvedNode | null> => {
    const target = await client.call("link.resolve", { link });
    if (
      target.kind !== "node" ||
      typeof target.server !== "string" ||
      typeof target.domain !== "string" ||
      typeof target.node !== "string"
    ) {
      return null;
    }
    const { server, domain: linkDomain, node } = target;
    if (domains !== null && !domains.some((one) => one.server === server)) return null;
    const reached = (await reach()).some(
      (pair) => pair.listed && pair.server === server && pair.domain === linkDomain,
    );
    if (!reached) return null;
    const frame = await client.call("graph.river", {
      target: { server, domain: linkDomain },
      focus: node,
      selected: node,
      layout: "journey",
      budget: 1,
    });
    if (!frame.ok) return null;
    const own =
      frame.selected?.id === node
        ? frame.selected
        : (frame.path.find((candidate) => candidate.id === node) ?? null);
    if (own === null || own === undefined) return null;
    const path = frame.path.filter((candidate) => candidate.id !== node);
    return {
      domain: { server, domain: linkDomain },
      node: own,
      path,
      facts: {
        title: own.title,
        kind: own.kind,
        path: path.map((step) => step.title),
        focusable:
          focus !== undefined &&
          (domains ?? []).some((one) => one.server === server && one.domain === linkDomain),
      },
    };
  };

  const resolver: NodeRefResolver = {
    resolve(link) {
      let pending = read.get(link);
      if (pending === undefined) {
        pending = resolveNode(link).then(
          (resolved) => {
            if (resolved !== null) known.set(link, resolved);
            return resolved;
          },
          () => {
            // A failed read is not kept: the next resolve of the link reads again.
            read.delete(link);
            return null;
          },
        );
        read.set(link, pending);
      }
      return pending.then((resolved) => resolved?.facts ?? null);
    },
  };
  if (focus !== undefined) {
    resolver.focus = (link) => {
      const resolved = known.get(link);
      if (resolved?.facts.focusable) focus(resolved);
    };
  }
  return resolver;
}
