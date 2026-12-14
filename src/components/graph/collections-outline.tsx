/**
 * The `contains` hierarchy as a tree: the top-level collections, each opened
 * on demand to its members (Rust reads one level at a time from the replica,
 * collections first). Picking a row focuses that node.
 */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { graphCollections } from "@/lib/ipc/client";
import type { GraphCollectionsVm } from "@/lib/ipc/gen/GraphCollectionsVm";
import { cn } from "@/lib/utils";

/** The most members one level lists. */
export const OUTLINE_LIMIT = 100;

function Level({
  domain,
  parent,
  focus,
  onFocus,
  depth,
  refreshKey,
}: {
  domain: string;
  parent: string | null;
  focus: string | null;
  onFocus: (id: string) => void;
  depth: number;
  refreshKey: number;
}) {
  const [vm, setVm] = useState<GraphCollectionsVm | null>(null);
  const [open, setOpen] = useState<Set<string>>(new Set());
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refreshKey` asks again after an edit.
  useEffect(() => {
    let live = true;
    graphCollections(domain, parent, OUTLINE_LIMIT)
      .then((next) => {
        if (live) setVm(next);
      })
      .catch(logFailure("graph.collections"));
    return () => {
      live = false;
    };
  }, [domain, parent, refreshKey]);

  if (vm === null) return null;
  if (vm.items.length === 0) {
    return depth === 0 && vm.sentence ? (
      <p className="px-2 text-meta text-muted-foreground">{vm.sentence}</p>
    ) : null;
  }
  return (
    <ul aria-label={depth === 0 ? "Collections" : undefined}>
      {vm.items.map(({ node, members }) => {
        const expanded = open.has(node.id);
        return (
          <li key={node.id}>
            <div className="flex items-center gap-1" style={{ paddingLeft: depth * 12 }}>
              {members > 0 ? (
                <button
                  type="button"
                  className="w-4 shrink-0 text-muted-foreground"
                  aria-expanded={expanded}
                  aria-label={expanded ? `Fold ${node.title}` : `Open ${node.title}`}
                  onClick={() => {
                    const next = new Set(open);
                    if (expanded) next.delete(node.id);
                    else next.add(node.id);
                    setOpen(next);
                  }}
                >
                  {expanded ? "▾" : "▸"}
                </button>
              ) : (
                <span className="w-4 shrink-0" />
              )}
              <button
                type="button"
                className={cn(
                  "min-w-0 flex-1 truncate rounded px-1 text-left text-sm hover:bg-secondary",
                  node.id === focus && "bg-secondary font-medium",
                )}
                aria-current={node.id === focus ? "true" : undefined}
                onClick={() => onFocus(node.id)}
              >
                {node.title}
              </button>
              {members > 0 ? (
                <span className="shrink-0 text-meta text-muted-foreground">{members}</span>
              ) : null}
            </div>
            {expanded ? (
              <Level
                domain={domain}
                parent={node.id}
                focus={focus}
                onFocus={onFocus}
                depth={depth + 1}
                refreshKey={refreshKey}
              />
            ) : null}
          </li>
        );
      })}
      {vm.truncated && vm.sentence === null ? (
        <li className="px-2 text-meta text-muted-foreground">More are not listed.</li>
      ) : null}
    </ul>
  );
}

export interface CollectionsOutlineProps {
  domain: string;
  focus: string | null;
  onFocus: (id: string) => void;
  refreshKey?: number;
}

export function CollectionsOutline({
  domain,
  focus,
  onFocus,
  refreshKey = 0,
}: CollectionsOutlineProps) {
  return (
    <nav aria-label="Collections outline" className="min-h-0 overflow-y-auto">
      <Level
        domain={domain}
        parent={null}
        focus={focus}
        onFocus={onFocus}
        depth={0}
        refreshKey={refreshKey}
      />
    </nav>
  );
}
