/** What changed in each saved state since the one before it in its group, found while the list is on the screen (D-125). */
import { useEffect, useMemo, useState } from "react";
import { coreClient } from "@/lib/core";
import { findSince, knownSince, type Listed, type Since } from "@/lib/stores/a2ui/state-changes";
import { filesOf } from "./use-panel-states";

/** `groups`: each the newest first. Answers `null` for what is still looked for. */
export function useSince(
  groups: readonly (readonly Listed[])[],
  on: boolean,
): (row: Listed, before: Listed | undefined) => Since | null {
  const [drawn, setDrawn] = useState(0);
  // What could not be read, until the list is read again.
  const missed = useMemo(() => ({ of: groups, rows: new Set<Listed>() }), [groups]);
  useEffect(() => {
    if (!on) return;
    let wanted = true;
    void (async () => {
      const client = coreClient();
      // The drives one after the other, and what is on this device beside them: it waits for no connection.
      const local = groups.filter((group) => group[0]?.from === "device");
      const remote = groups.filter((group) => !local.includes(group));
      const find = (group: readonly Listed[]) =>
        findSince(
          group,
          (row) => filesOf(client, row.place),
          (row, since) => {
            if (since === "unavailable") missed.rows.add(row);
            setDrawn((was) => was + 1);
          },
          () => wanted,
        );
      const drives = async () => {
        for (const group of remote) await find(group);
      };
      await Promise.all([drives(), ...local.map(find)]);
    })();
    return () => {
      wanted = false;
    };
  }, [groups, on, missed]);
  return useMemo(() => {
    void drawn;
    return (row, before) => (missed.rows.has(row) ? "unavailable" : knownSince(row, before));
  }, [missed, drawn]);
}
