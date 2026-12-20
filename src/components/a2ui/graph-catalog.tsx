/**
 * keeper's renderer of the `keeper:graph/v1` catalog (RJ/AD-6): v1's twelve implementations
 * unchanged, plus the three reference components, `NodeRef`, `NodeList` and `PathTrail`.
 *
 * A reference carries only a node link. What it shows (the node's title, kind and path) comes from
 * the host's {@link NodeRefContext} resolver, read from keeper's replica, and is rendered as React
 * text only: no agent string is ever a label, an `href` or HTML (INV-12). A link keeper cannot show,
 * for whatever reason, renders {@link NODE_NOT_AVAILABLE} with the same bytes (E03-REQ-04).
 *
 * Where the host can move the journey (its resolver has `focus`), a `NodeRef` is a button: the
 * person's click focuses the node and appends an ordinary action, `node_focused` with the link as
 * its bound context, through the processor's outbound path (`mirror.emitAction`, then
 * `a2ui.action_emit` as the person), so the store's action rules apply unchanged (E03-REQ-06,
 * INV-3). Elsewhere it is text. No reference opens a window, edits a node or reveals anything.
 */
import { createComponentImplementation, type ReactCatalogComponent } from "@a2ui/react";
import { Catalog } from "@a2ui/web_core";
import { useContext } from "react";
import { A2uiActionPendingContext, KEEPER_A2UI_COMPONENTS } from "@/components/a2ui/catalog";
import {
  KEEPER_GRAPH_CATALOG_ID,
  KEEPER_GRAPH_FUNCTIONS,
  KEEPER_GRAPH_PROTOCOL_VERSION,
  NODE_LINK_PATTERN,
  NODE_LIST_MAX,
  NodeListApi,
  NodeRefApi,
  PathTrailApi,
} from "@/components/a2ui/graph-catalog-api";
import {
  NODE_NOT_AVAILABLE,
  type NodeFacts,
  NodeRefContext,
  useNodeResolution,
} from "@/components/a2ui/node-ref-context";

/** The event a person's click on a `NodeRef` appends to the surface's log. */
export const NODE_FOCUSED_EVENT = "node_focused";

/** `value` when it has a node link's shape, else `null`: nothing else is ever resolved. */
function linkOf(value: unknown): string | null {
  return typeof value === "string" && NODE_LINK_PATTERN.test(value) ? value : null;
}

/** The one rendering of a node keeper cannot show: identical for every cause. */
function Unavailable() {
  return (
    <span data-node-ref="unavailable" className="text-sm text-muted-foreground">
      {NODE_NOT_AVAILABLE}
    </span>
  );
}

function Resolving() {
  return (
    <span data-node-ref="resolving" aria-busy="true" className="text-sm text-muted-foreground">
      …
    </span>
  );
}

/** A node's kind, title and path, keeper's own, as text. */
function NodeFactsText({ facts }: { facts: NodeFacts }) {
  return (
    <span className="flex min-w-0 flex-col items-start text-left">
      <span className="flex min-w-0 items-baseline gap-2">
        <span data-node-kind className="shrink-0 text-meta text-muted-foreground">
          {facts.kind}
        </span>
        <span data-node-title className="min-w-0 truncate text-sm font-medium text-foreground">
          {facts.title}
        </span>
      </span>
      {facts.path.length > 0 ? (
        <span data-node-path className="min-w-0 truncate text-meta text-muted-foreground">
          {facts.path.join(" › ")}
        </span>
      ) : null}
    </span>
  );
}

/**
 * One reference: the resolved node, a button where the host can focus it, else text.
 * `onFocused` appends the person's action once the host has moved the journey.
 */
function NodeRefView({ value, onFocused }: { value: unknown; onFocused?: (link: string) => void }) {
  const resolver = useContext(NodeRefContext);
  const pending = useContext(A2uiActionPendingContext);
  const link = linkOf(value);
  const resolution = useNodeResolution(link);
  if (resolution.status === "resolving") {
    return <Resolving />;
  }
  if (resolution.status === "unavailable" || link === null) {
    return <Unavailable />;
  }
  const { facts } = resolution;
  const focus = resolver?.focus;
  if (focus === undefined || onFocused === undefined || !facts.focusable) {
    return (
      <span data-node-ref="text" className="inline-flex min-w-0">
        <NodeFactsText facts={facts} />
      </span>
    );
  }
  return (
    <button
      type="button"
      data-node-ref="button"
      disabled={pending}
      aria-busy={pending || undefined}
      className="inline-flex min-w-0 rounded-md px-1.5 py-1 text-left hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-60"
      onClick={() => {
        if (pending) {
          return;
        }
        focus.call(resolver, link);
        onFocused(link);
      }}
    >
      <NodeFactsText facts={facts} />
    </button>
  );
}

const KeeperNodeRef = createComponentImplementation(NodeRefApi, ({ props, context }) => (
  <NodeRefView
    value={props.node}
    onFocused={(link) => {
      void context.dispatchAction({
        event: { name: NODE_FOCUSED_EVENT, context: { node: link } },
      });
    }}
  />
));

const KeeperNodeList = createComponentImplementation(NodeListApi, ({ props, context }) => {
  const nodes = (Array.isArray(props.nodes) ? props.nodes : []).slice(0, NODE_LIST_MAX);
  return (
    <ul className="flex flex-col gap-1">
      {nodes.map((value, index) => (
        // The same link may be listed twice; its place is its identity here.
        // biome-ignore lint/suspicious/noArrayIndexKey: a list of links, not of records
        <li key={index}>
          <NodeRefView
            value={value}
            onFocused={(link) => {
              void context.dispatchAction({
                event: { name: NODE_FOCUSED_EVENT, context: { node: link } },
              });
            }}
          />
        </li>
      ))}
    </ul>
  );
});

const KeeperPathTrail = createComponentImplementation(PathTrailApi, ({ props }) => {
  const resolution = useNodeResolution(linkOf(props.node));
  if (resolution.status === "resolving") {
    return <Resolving />;
  }
  if (resolution.status === "unavailable") {
    return <Unavailable />;
  }
  const { facts } = resolution;
  return (
    <nav aria-label="Path" data-node-trail>
      <ol className="flex min-w-0 flex-wrap items-baseline gap-1 text-meta text-muted-foreground">
        {facts.path.map((segment, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: two segments may share a title
          <li key={index} className="flex items-baseline gap-1">
            <span>{segment}</span>
            <span aria-hidden>›</span>
          </li>
        ))}
        <li aria-current="location" className="font-medium text-foreground">
          {facts.title}
        </li>
      </ol>
    </nav>
  );
});

/** The fifteen implementations of `keeper:graph/v1`: v1's, then the references. */
export const KEEPER_GRAPH_COMPONENTS: ReactCatalogComponent[] = [
  ...KEEPER_A2UI_COMPONENTS,
  KeeperNodeRef,
  KeeperNodeList,
  KeeperPathTrail,
];

/** The closed graph catalog keeper's renderer draws. */
export const keeperGraphCatalog = new Catalog<ReactCatalogComponent>(
  KEEPER_GRAPH_CATALOG_ID,
  KEEPER_GRAPH_PROTOCOL_VERSION,
  KEEPER_GRAPH_COMPONENTS,
  [...KEEPER_GRAPH_FUNCTIONS],
);
