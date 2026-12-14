/**
 * A Files row's way into the graph: its node mark as a button ("Node", or "Create node" for an
 * entry of a writable drive that has none), opening the entry's node panel in a dialog. The
 * Files browser mounts it in each listing row, and asks {@link useGraphHeld} once per drive
 * whether this device holds the domain's graph: where it does not (its rows have not arrived,
 * or the graph is not part of this build), no button shows.
 */
import { useCallback, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { logFailure } from "@/lib/failure";
import { graphDomains, graphNodeOfEntry } from "@/lib/ipc/client";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";
import { isIpcError } from "@/lib/panel-kinds";
import { NodePanel } from "./node-panel";

export interface EntryNodeButtonProps {
  domain: string;
  entryId: string;
  /** The listing's mark of the entry's node, `null` when it has none. */
  node: NodeMark | null;
  /** This device holds the domain's graph ({@link useGraphHeld}). */
  held: boolean;
  /** The drive is writable: an entry without a node may be given one. */
  writable: boolean;
}

/** Whether this device holds `domain`'s graph rows (Rust's `GraphDomainVm.ready`). */
export function useGraphHeld(domain: string): boolean {
  const [held, setHeld] = useState(false);
  useEffect(() => {
    let live = true;
    graphDomains().then(
      (vm) => {
        if (live) setHeld(vm.domains.some((d) => d.domain === domain && d.ready));
      },
      // `unsupported`: the graph is not part of this build, so no node controls.
      (raw: unknown) => {
        if (!isIpcError(raw) || raw.code !== "unsupported") logFailure("graph.domains")(raw);
        if (live) setHeld(false);
      },
    );
    return () => {
      live = false;
    };
  }, [domain]);
  return held;
}

export function EntryNodeButton({ domain, entryId, node, held, writable }: EntryNodeButtonProps) {
  const [open, setOpen] = useState(false);
  const load = useCallback(() => graphNodeOfEntry(domain, entryId), [domain, entryId]);
  if (!held || (node === null && !writable)) return null;
  return (
    <>
      <Button
        type="button"
        size="xs"
        variant="ghost"
        className="shrink-0"
        aria-label={node ? `Node ${node.title}` : "Create node"}
        title={node ? `${node.kind} · ${node.title}` : undefined}
        onClick={() => setOpen(true)}
      >
        {node ? "Node" : "Create node"}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="max-h-[80vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{node ? node.title : "Node"}</DialogTitle>
            <DialogDescription>Its place in the graph, from this device.</DialogDescription>
          </DialogHeader>
          {open ? (
            <NodePanel
              load={load}
              loadKey={`${domain}/${entryId}`}
              onLeave={() => setOpen(false)}
              className="p-0"
            />
          ) : null}
        </DialogContent>
      </Dialog>
    </>
  );
}
