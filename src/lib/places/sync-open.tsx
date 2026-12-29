/**
 * A conflict under Sync, opened (graph-modules E12 S4, D-95): the module's fill of `node/open/v1`, both texts
 * of a file that was changed on two sides and the choice between them, in the frame every module opens in
 * (`node-open.tsx`). It hears what its row hears, so it says where a choice is until the run ends. A chunk of
 * its own, which comes with the press; it takes nothing from the feeds, or the map would open with more.
 * `Compare` on a file in two versions opens here too (`two-versions-open.tsx`).
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useMemo, useRef, useState } from "react";
import { OutsideConflict, type Side } from "@/components/files/outside-conflict";
import { useConnections } from "@/hooks/use-connections";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import { connectionKeep, connectionOrigin } from "@/lib/ipc/client";
import { leafViewerKind } from "@/lib/viewers/leaf-kind";
import { conflictAt } from "./sync-conflict";
import { TwoVersions } from "./two-versions-open";
import { pairOf } from "./version-pair";

const log = logFailure("places.sync.open");

export const OVER_SENTENCE =
  "This is settled: the file has one text again. The other one is among its versions.";
export const GONE_SENTENCE = "No run names this file any more, so there is nothing to choose.";
export const UNKNOWN_SENTENCE =
  "Nothing is known here of this conflict now: its drive does not follow the source any more, or this device does not have its runs.";

export function SyncOpen(props: NodeSlotProps) {
  const id = props.opened?.id ?? "";
  const pair = useMemo(() => pairOf(id), [id]);
  return pair === null ? <OutsideOpen {...props} /> : <TwoVersions pair={pair} />;
}

function OutsideOpen({ opened }: NodeSlotProps) {
  const { vm: value, failed } = useConnections(true);
  const found = conflictAt(value, opened?.id ?? "");
  const at = typeof found === "string" ? null : found;
  /** What was chosen while this stood open: once the run ended, the conflict is not there to say it. */
  const chose = useRef<Side | null>(null);
  if (at?.conflict.settle?.chosen != null) chose.current = at.conflict.settle.chosen.keep;
  const [url, setUrl] = useState<string | null>(null);
  const domain = at?.domain;
  const entryId = at?.entryId;
  useEffect(() => {
    if (domain === undefined || entryId === undefined) return;
    let here = true;
    connectionOrigin(domain, entryId, null).then((origin) => {
      if (here) setUrl(origin?.url ?? null);
    }, log);
    return () => {
      here = false;
    };
  }, [domain, entryId]);
  if (at === null) {
    const said =
      value === null
        ? (failed ?? "Reading what this drive follows…")
        : found === "unknown"
          ? UNKNOWN_SENTENCE
          : chose.current === null
            ? GONE_SENTENCE
            : OVER_SENTENCE;
    return (
      <p role="status" className="p-4 text-sm">
        {said}
      </p>
    );
  }
  const name = at.conflict.file?.name ?? at.conflict.path;
  return (
    <OutsideConflict
      domain={at.domain}
      provider={at.provider}
      conflict={at.conflict}
      name={name}
      kind={leafViewerKind(name, null)}
      onOriginal={url === null ? undefined : () => void openUrl(url).catch(log)}
      keep={(side) => connectionKeep(at.domain, at.name, at.entryId, side)}
    />
  );
}
