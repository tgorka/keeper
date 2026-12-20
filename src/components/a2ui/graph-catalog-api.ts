/**
 * The `keeper:graph/v1` catalog's APIs (RJ/AD-6): every `keeper:a2ui/v1` primitive unchanged, plus
 * three reference components that carry only node links, `NodeRef`, `NodeList` and `PathTrail`.
 *
 * keeper renders a reference's title, kind and path from its own replica (INV-12): an agent names a
 * node, never what it is called. So a reference has no `label`, no `title` and no `action`; the
 * schemas are strict, and `keeper-a2ui` refuses a `label` or `title` on one with `a2ui_definition`
 * before the schema runs. A person's click on a `NodeRef` is keeper's navigation, logged to the agent
 * as an ordinary action (`node_focused`); no component here opens a window, saves or reveals.
 *
 * `scripts/gen-a2ui-catalog.ts` builds `syncular/a2ui-catalog-graph-v1.json` from these, beside the
 * v1 file. The 50-node bound of a `NodeList` is written here once: Rust reads it from the generated
 * schema's `maxItems`.
 *
 * This module imports only `@a2ui/web_core` (through `catalog-api.ts`) and `zod`: no React.
 */
import { z } from "zod";
import {
  KEEPER_A2UI_COMPONENT_APIS,
  KEEPER_A2UI_FUNCTIONS,
  KEEPER_A2UI_INPUT_BINDINGS,
  KEEPER_A2UI_PROTOCOL_VERSION,
} from "./catalog-api";

/** The catalog id a graph surface's `createSurface` names. */
export const KEEPER_GRAPH_CATALOG_ID = "keeper:graph/v1";

/** The protocol version, v1's. */
export const KEEPER_GRAPH_PROTOCOL_VERSION = KEEPER_A2UI_PROTOCOL_VERSION;

/** The most nodes one `NodeList` names. */
export const NODE_LIST_MAX = 50;

/**
 * A node link's shape, `keeper://d/<domain>/node/<id>`: the domain keeper's domain-name grammar,
 * the id one RFC 3986 `pchar` segment. The shape only: keeper resolves the link itself
 * (`link.resolve`), and a link it cannot resolve renders "Not available".
 */
export const NODE_LINK_PATTERN =
  /^keeper:\/\/d\/[a-z][a-z0-9]{2,55}\/node\/[A-Za-z0-9\-._~!$&'()*+,;=:@%]+$/;

const NodeLink = z
  .string()
  .regex(NODE_LINK_PATTERN)
  .describe("A node link, keeper://d/<domain>/node/<id>. keeper renders its title.");

export const NodeRefApi = {
  name: "NodeRef",
  schema: z
    .object({
      node: NodeLink,
    })
    .strict(),
};

export const NodeListApi = {
  name: "NodeList",
  schema: z
    .object({
      nodes: z.array(NodeLink).min(1).max(NODE_LIST_MAX),
    })
    .strict(),
};

export const PathTrailApi = {
  name: "PathTrail",
  schema: z
    .object({
      node: NodeLink,
    })
    .strict(),
};

/** The three reference components: the graph catalog's components v1 lacks. */
export const KEEPER_GRAPH_REFERENCE_APIS = [NodeRefApi, NodeListApi, PathTrailApi] as const;

/** The fifteen components of `keeper:graph/v1`: v1's twelve, then the references. */
export const KEEPER_GRAPH_COMPONENT_APIS = [
  ...KEEPER_A2UI_COMPONENT_APIS,
  ...KEEPER_GRAPH_REFERENCE_APIS,
] as const;

/** v1's functions: the graph catalog adds none. */
export const KEEPER_GRAPH_FUNCTIONS = KEEPER_A2UI_FUNCTIONS;

/** v1's input bindings: the references bind nothing. */
export const KEEPER_GRAPH_INPUT_BINDINGS = KEEPER_A2UI_INPUT_BINDINGS;
