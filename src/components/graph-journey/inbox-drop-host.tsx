/**
 * Mounted after the River map's first frame by `LaterInboxDrop`: attaches DOM drag/drop listeners
 * on `viewRef`, Tauri OS file/folder drops, window paste, and renders `InboxDropDialog` when a
 * drop or paste lands (Story 4.1: C4-REQ-01..05).
 */
import { useEffect } from "react";
import type { CoreClient } from "@/lib/core";
import { InboxDropDialog } from "./inbox-drop-dialog";
import type { JourneyConnectionsShell } from "./shell-port";
import { type UseInboxDropArgs, useInboxDrop } from "./use-inbox-drop";

export interface InboxDropHostProps extends UseInboxDropArgs {
  client: CoreClient;
  connectionsShell?: JourneyConnectionsShell;
  onDone(): void;
}

export function InboxDropHost({ client, connectionsShell, onDone, ...args }: InboxDropHostProps) {
  const drop = useInboxDrop(args);
  const { viewRef } = args;

  // Attach native DOM dragover/dragleave/drop directly to the River map root so `river-view.tsx`
  // needs zero static drop props or handlers.
  useEffect(() => {
    const el = viewRef.current;
    if (el === null) return;
    const onOver = (ev: DragEvent) =>
      drop.dragProps.onDragOver(ev as unknown as React.DragEvent<HTMLElement>);
    const onLeave = (ev: DragEvent) =>
      drop.dragProps.onDragLeave(ev as unknown as React.DragEvent<HTMLElement>);
    const onDrop = (ev: DragEvent) =>
      drop.dragProps.onDrop(ev as unknown as React.DragEvent<HTMLElement>);
    el.addEventListener("dragover", onOver);
    el.addEventListener("dragleave", onLeave);
    el.addEventListener("drop", onDrop);
    return () => {
      el.removeEventListener("dragover", onOver);
      el.removeEventListener("dragleave", onLeave);
      el.removeEventListener("drop", onDrop);
    };
  }, [viewRef, drop.dragProps]);

  if (drop.request === null) return null;
  return (
    <InboxDropDialog
      request={drop.request}
      client={client}
      filesShell={args.filesShell}
      connectionsShell={connectionsShell}
      onClose={drop.clear}
      onDone={onDone}
    />
  );
}
