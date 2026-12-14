/**
 * The neighbourhood of a focused node, drawn: the focus in the middle, its
 * direct neighbours on a ring, the ones two hops out on an outer ring beside
 * the neighbour that reaches them. A fixed radial placement, no simulation:
 * it costs one pass over the nodes, so ~200 of them redraw at once and nothing
 * moves after it settles (a person reading a graph should not chase it).
 *
 * Rust chooses what is near (`graph_neighbourhood`, active edges only, at most
 * the limit); when more is near than the limit, Rust says so and the view
 * lists the nodes instead of drawing a cut picture. Edges an edit of this
 * device still waits to sync are dashed. Click a node to focus it.
 */
import { useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import type { GraphNeighbourhoodVm } from "@/lib/ipc/gen/GraphNeighbourhoodVm";
import type { GraphStructureNodeVm } from "@/lib/ipc/gen/GraphStructureNodeVm";
import { cn } from "@/lib/utils";

/** The fills a kind is drawn in, by its order in the legend. */
export const KIND_FILLS = [
  "fill-bot-ink-lapis",
  "fill-bot-ink-ochre",
  "fill-bot-ink-verdigris",
  "fill-bot-ink-madder",
  "fill-bot-ink-olive",
  "fill-bot-ink-clay",
  "fill-bot-ink-steel",
];
const KIND_BG = [
  "bg-bot-ink-lapis",
  "bg-bot-ink-ochre",
  "bg-bot-ink-verdigris",
  "bg-bot-ink-madder",
  "bg-bot-ink-olive",
  "bg-bot-ink-clay",
  "bg-bot-ink-steel",
];

const SIZE = 600;
const CENTER = SIZE / 2;

interface Placed {
  vm: GraphStructureNodeVm;
  x: number;
  y: number;
}

/** Where each node sits: depth 0 in the middle, 1 on a ring, 2 outside its parent. */
export function place(vm: GraphNeighbourhoodVm): Map<string, Placed> {
  const out = new Map<string, Placed>();
  const first = vm.nodes.filter((n) => n.depth === 1);
  const second = vm.nodes.filter((n) => n.depth === 2);
  const r1 = second.length > 0 ? SIZE * 0.24 : SIZE * 0.34;
  const r2 = SIZE * 0.44;
  for (const node of vm.nodes.filter((n) => n.depth === 0)) {
    out.set(node.node.id, { vm: node, x: CENTER, y: CENTER });
  }
  first.forEach((node, i) => {
    const angle = (2 * Math.PI * i) / Math.max(first.length, 1) - Math.PI / 2;
    out.set(node.node.id, {
      vm: node,
      x: CENTER + r1 * Math.cos(angle),
      y: CENTER + r1 * Math.sin(angle),
    });
  });
  // Each outer node takes the angle of a placed neighbour, spread around it.
  const angleOf = (id: string) => {
    const p = out.get(id);
    return p ? Math.atan2(p.y - CENTER, p.x - CENTER) : 0;
  };
  const byParent = new Map<string, GraphStructureNodeVm[]>();
  for (const node of second) {
    const edge = vm.edges.find(
      (e) =>
        (e.from === node.node.id && out.has(e.to)) || (e.to === node.node.id && out.has(e.from)),
    );
    const parent = edge ? (edge.from === node.node.id ? edge.to : edge.from) : "";
    byParent.set(parent, [...(byParent.get(parent) ?? []), node]);
  }
  const slot = (2 * Math.PI) / Math.max(first.length, 1);
  for (const [parent, children] of byParent) {
    const base = angleOf(parent);
    const spread = Math.min(slot * 0.9, (Math.PI / 18) * children.length);
    children.forEach((node, i) => {
      const angle =
        children.length === 1 ? base : base - spread / 2 + (spread * i) / (children.length - 1);
      out.set(node.node.id, {
        vm: node,
        x: CENTER + r2 * Math.cos(angle),
        y: CENTER + r2 * Math.sin(angle),
      });
    });
  }
  return out;
}

function short(title: string, max: number): string {
  return title.length > max ? `${title.slice(0, max - 1)}…` : title;
}

export interface StructureViewProps {
  vm: GraphNeighbourhoodVm;
  onFocus: (nodeId: string) => void;
  /** Depth the view asks for, changed by its own control. */
  onDepth?: (depth: number) => void;
  className?: string;
}

export function StructureView({ vm, onFocus, onDepth, className }: StructureViewProps) {
  const placed = useMemo(() => place(vm), [vm]);
  const [asList, setAsList] = useState(false);
  const kindIndex = (kind: string) => Math.max(vm.kinds.indexOf(kind), 0) % KIND_FILLS.length;
  const list = asList || vm.truncated;
  const labelEdges = vm.edges.length <= 60;

  return (
    <section
      aria-label="Structure"
      className={cn("flex min-h-0 min-w-0 flex-col gap-2", className)}
    >
      <div className="flex flex-wrap items-center gap-2 text-meta">
        {onDepth ? (
          <fieldset aria-label="Depth" className="m-0 flex gap-1 border-0 p-0">
            {[1, 2].map((depth) => (
              <Button
                key={depth}
                type="button"
                size="xs"
                variant={vm.depth === depth ? "secondary" : "ghost"}
                aria-pressed={vm.depth === depth}
                onClick={() => onDepth(depth)}
              >
                {depth === 1 ? "1 hop" : "2 hops"}
              </Button>
            ))}
          </fieldset>
        ) : null}
        {!vm.truncated ? (
          <Button type="button" size="xs" variant="ghost" onClick={() => setAsList(!asList)}>
            {asList ? "Show as graph" : "Show as list"}
          </Button>
        ) : null}
        <ul aria-label="Legend" className="flex flex-wrap gap-2">
          {vm.kinds.map((kind) => (
            <li key={kind} className="inline-flex items-center gap-1 text-muted-foreground">
              <span className={cn("inline-block size-2 rounded-full", KIND_BG[kindIndex(kind)])} />
              {kind}
            </li>
          ))}
        </ul>
      </div>
      {vm.sentence ? <p className="text-meta text-muted-foreground">{vm.sentence}</p> : null}
      {list ? (
        <ol aria-label="Nodes near" className="flex min-h-0 flex-col gap-0.5 overflow-y-auto">
          {vm.nodes.map(({ node, depth }) => (
            <li
              key={node.id}
              className="flex items-center gap-2"
              style={{ paddingLeft: depth * 12 }}
            >
              <span
                className={cn("inline-block size-2 rounded-full", KIND_BG[kindIndex(node.kind)])}
              />
              <button
                type="button"
                className={cn(
                  "min-w-0 truncate text-left text-sm hover:underline",
                  node.id === vm.focus && "font-semibold",
                )}
                onClick={() => onFocus(node.id)}
              >
                {node.title}
              </button>
              {node.pending ? (
                <span className="text-meta text-muted-foreground">waiting to sync</span>
              ) : null}
            </li>
          ))}
        </ol>
      ) : vm.nodes.length > 0 ? (
        <svg
          viewBox={`0 0 ${SIZE} ${SIZE}`}
          className="aspect-square max-h-full w-full min-w-0"
          aria-label={`The nodes within ${vm.depth} ${vm.depth === 1 ? "hop" : "hops"} of the focus`}
        >
          {/* No `img` role: it would hide every node button from assistive tech. */}
          <title>{`The nodes within ${vm.depth} ${vm.depth === 1 ? "hop" : "hops"} of the focus`}</title>
          {/* `faint`, not `border`: an edge is the picture's content, and `--border`
              is 1.4:1 on the ground in both themes — under WCAG's 3:1 for a graphic
              a reader needs. `--faint` clears 3:1 in both and stays quieter than
              the nodes. */}
          <g className="stroke-faint">
            {vm.edges.map((edge) => {
              const a = placed.get(edge.from);
              const b = placed.get(edge.to);
              if (!a || !b) return null;
              return (
                <g key={edge.id}>
                  <line
                    x1={a.x}
                    y1={a.y}
                    x2={b.x}
                    y2={b.y}
                    strokeWidth={1.2}
                    strokeDasharray={edge.pending ? "4 3" : undefined}
                  >
                    <title>{edge.relation}</title>
                  </line>
                  {labelEdges ? (
                    <text
                      x={(a.x + b.x) / 2}
                      y={(a.y + b.y) / 2}
                      className="fill-muted-foreground stroke-none"
                      fontSize={9}
                      textAnchor="middle"
                    >
                      {edge.relation}
                    </text>
                  ) : null}
                </g>
              );
            })}
          </g>
          {[...placed.values()].map(({ vm: { node }, x, y }) => {
            const focus = node.id === vm.focus;
            return (
              // biome-ignore lint/a11y/useSemanticElements: an SVG group cannot be a <button>.
              <g
                key={node.id}
                role="button"
                tabIndex={0}
                aria-label={`${node.title} (${node.kind})`}
                className="cursor-pointer"
                onClick={() => onFocus(node.id)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    onFocus(node.id);
                  }
                }}
              >
                <circle
                  cx={x}
                  cy={y}
                  r={focus ? 11 : 7}
                  className={cn(
                    KIND_FILLS[kindIndex(node.kind)],
                    // The ring is the node's halo against crossing edges, so it is
                    // drawn in the ground — except when it has something to say:
                    // the focus, and a node still waiting to sync, whose dashes
                    // were drawn in the ground too and so never showed.
                    focus
                      ? "stroke-foreground"
                      : node.pending
                        ? "stroke-muted-foreground"
                        : "stroke-background",
                  )}
                  strokeWidth={focus ? 2 : 1}
                  strokeDasharray={node.pending ? "3 2" : undefined}
                />
                <text
                  x={x}
                  y={y + (focus ? 24 : 18)}
                  textAnchor="middle"
                  fontSize={focus ? 12 : 10}
                  className={cn("fill-foreground", !focus && vm.nodes.length > 80 && "hidden")}
                >
                  {short(node.title, focus ? 40 : 22)}
                </text>
                <title>{`${node.title} · ${node.kind}`}</title>
              </g>
            );
          })}
        </svg>
      ) : null}
    </section>
  );
}
