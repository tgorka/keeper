/**
 * How a `keeper:graph/v1` reference component learns what a node link is (RJ/AD-6, INV-12).
 *
 * An agent names a node only by its link; what the person sees of it, its title, kind and path, is
 * keeper's own, read from the replica by the host that draws the surface (the journey's agent slot,
 * `src/components/graph-journey/agent-slot.tsx`). The host provides a {@link NodeRefResolver}; the
 * catalog chunk only renders what it answers, as React text. Every failure (a link keeper cannot
 * resolve, a domain outside the surface owner's reach, an unknown node, no resolver) is the same
 * {@link NodeResolution} `unavailable`, so the rendered bytes never tell which it was (E03-REQ-04).
 *
 * This module imports React alone, no `@a2ui/*`: a host outside the renderer's lazy chunk provides
 * the context without pulling the renderer in.
 */
import { createContext, useContext, useEffect, useState } from "react";

/** What keeper shows of a node: read from its replica, never from an agent. */
export interface NodeFacts {
  /** The node's own title. */
  title: string;
  /** Its kind (`Collection`, `Note`, …). */
  kind: string;
  /** The titles from the domain's root to the node's collection; the node itself not included. */
  path: readonly string[];
  /** Whether the person's click may move the journey to it (a node of the journey's own domain). */
  focusable: boolean;
}

/** What the surface's host answers for a link, and does when the person clicks one. */
export interface NodeRefResolver {
  /** The node's facts, or `null` for every failure alike. Never rejects on purpose; a rejection reads as `null`. */
  resolve(link: string): Promise<NodeFacts | null>;
  /** Move the journey to the node: present only where the host can (the native window's slots). */
  focus?(link: string): void;
}

/** The resolver of the enclosing host; `null` outside one, where every reference is unavailable. */
export const NodeRefContext = createContext<NodeRefResolver | null>(null);

/** What a reference shows for a node keeper cannot show: one sentence for every failure. */
export const NODE_NOT_AVAILABLE = "Not available";

/** What a reference knows of its link so far. */
export type NodeResolution =
  | { status: "resolving" }
  | { status: "available"; facts: NodeFacts }
  | { status: "unavailable" };

const RESOLVING: NodeResolution = { status: "resolving" };
const UNAVAILABLE: NodeResolution = { status: "unavailable" };

/** `facts` as plain strings: a host's answer is trusted, but nothing here renders a non-string. */
function plain(facts: NodeFacts): NodeFacts {
  return {
    title: String(facts.title),
    kind: String(facts.kind),
    path: Array.isArray(facts.path) ? facts.path.map((segment) => String(segment)) : [],
    focusable: facts.focusable === true,
  };
}

/**
 * The resolution of `link` under the enclosing {@link NodeRefContext}: `unavailable` at once for no
 * link or no resolver, else `resolving` until the resolver answers.
 */
export function useNodeResolution(link: string | null): NodeResolution {
  const resolver = useContext(NodeRefContext);
  const [held, setHeld] = useState<{ link: string | null; resolution: NodeResolution }>(() => ({
    link,
    resolution: RESOLVING,
  }));

  useEffect(() => {
    if (link === null || resolver === null) {
      return;
    }
    let live = true;
    setHeld({ link, resolution: RESOLVING });
    resolver.resolve(link).then(
      (facts) => {
        if (live) {
          setHeld({
            link,
            resolution: facts === null ? UNAVAILABLE : { status: "available", facts: plain(facts) },
          });
        }
      },
      () => {
        if (live) {
          setHeld({ link, resolution: UNAVAILABLE });
        }
      },
    );
    return () => {
      live = false;
    };
  }, [link, resolver]);

  if (link === null || resolver === null) {
    return UNAVAILABLE;
  }
  return held.link === link ? held.resolution : RESOLVING;
}
