/**
 * What stands for something outside keeper and opens nowhere at once (graph-modules E07 S1, D-83): the
 * module `source`'s fill of `node/open/v1`, its address in the frame over the map, with what the person is
 * asked before it leaves (D-89). A web page never comes here: the press hands it to the browser
 * (`open-source.ts`). A chunk of its own, which comes with the press.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useState } from "react";
import { SourceCard } from "@/components/viewers/source-card";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { coreClient } from "@/lib/core";
import type { GraphLocatorVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { sourceAskAgain, sourceOpen } from "@/lib/ipc/client";
import type { SourcesPort } from "./port";

const logSource = logFailure("sources.open");

/** keeper's Rust, as the card asks it. */
const SOURCES: SourcesPort = { open: sourceOpen, askAgain: sourceAskAgain };

export function SourceOpen({ at: [node] }: NodeSlotProps) {
  const [locator, setLocator] = useState<GraphLocatorVm | "unread" | null>(null);
  useEffect(() => {
    if (node === undefined) return;
    let here = true;
    const target = { server: node.server, domain: node.domain };
    coreClient()
      .call("graph.view_node", { target, node: node.node })
      .then(
        (view) => {
          if (here) setLocator(view.locator ?? "unread");
        },
        (raw: unknown) => {
          logSource(raw);
          if (here) setLocator("unread");
        },
      );
    return () => {
      here = false;
    };
  }, [node]);
  if (locator === null || node === undefined) return null;
  return (
    <div className="p-4">
      {locator === "unread" ? (
        <p role="alert">keeper could not read this address now.</p>
      ) : (
        <SourceCard
          kind={locator.kind ?? null}
          address={locator.locator ?? ""}
          needsSignIn={locator.needs_sign_in}
          open={openUrl}
          at={node}
          sources={SOURCES}
          pressed
        />
      )}
    </div>
  );
}
