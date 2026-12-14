/**
 * A Files row's way into the graph: its node mark as a button ("Node", or
 * "Create node" for an entry that has none), opening the entry's node panel
 * in a dialog. One line mounts it in a listing row:
 * `<EntryNodeButton domain={domain} entryId={entry.id} node={entry.node} />`.
 */
import { useCallback, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { graphNodeOfEntry } from "@/lib/ipc/client";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";
import { NodePanel } from "./node-panel";

export interface EntryNodeButtonProps {
  domain: string;
  entryId: string;
  /** The listing's mark of the entry's node, `null` when it has none. */
  node: NodeMark | null;
}

export function EntryNodeButton({ domain, entryId, node }: EntryNodeButtonProps) {
  const [open, setOpen] = useState(false);
  const load = useCallback(() => graphNodeOfEntry(domain, entryId), [domain, entryId]);
  return (
    <>
      <Button
        type="button"
        size="xs"
        variant="ghost"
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
          {open ? <NodePanel load={load} loadKey={`${domain}/${entryId}`} className="p-0" /> : null}
        </DialogContent>
      </Dialog>
    </>
  );
}
