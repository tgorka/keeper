/**
 * What the drives follow outside keeper (D-88), for its section of Settings: the stream while the section
 * is open, and for a conflict opened over the map (D-95). The same as the map's Sync hears; all read one view
 * model of Rust's.
 */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { connectionsSubscribe, connectionsUnsubscribe } from "@/lib/ipc/client";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import { isIpcError } from "@/lib/panel-kinds";
import { syncErrorMessage } from "@/lib/stores/sync";

export interface Connections {
  /** `null` until they were read. */
  vm: ConnectionsVm | null;
  failed: string | null;
}

const NOT_READ: Connections = { vm: null, failed: null };

export function useConnections(open: boolean): Connections {
  const [read, setRead] = useState(NOT_READ);
  useEffect(() => {
    if (!open) return;
    let on = true;
    let id: string | null = null;
    const ended = logFailure("settings.connections.close");
    connectionsSubscribe((vm) => {
      if (on) setRead({ vm, failed: null });
    }).then(
      (opened) => {
        if (on) id = opened;
        else connectionsUnsubscribe(opened).catch(ended);
      },
      (raw: unknown) => {
        if (!on) return;
        // A device with no drives of a server has nothing to follow.
        if (isIpcError(raw) && raw.code === "unsupported") {
          setRead({ vm: { drives: [], shapes: [] }, failed: null });
          return;
        }
        logFailure("settings.connections")(raw);
        const failed = syncErrorMessage(raw, "What your drives follow could not be read.");
        setRead({ vm: null, failed });
      },
    );
    return () => {
      on = false;
      if (id !== null) connectionsUnsubscribe(id).catch(ended);
      setRead(NOT_READ);
    };
  }, [open]);
  return read;
}
