/**
 * Waits for the node of a file that was opened as an entry of its drive (`src/lib/leaf-key.ts`). The drive's import
 * makes it seconds later, or once there is a network again, and the graph then tells that it moved: nothing is
 * asked by the clock.
 */
import { coreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import type { LinkState } from "../places/links";

export interface FollowEntry {
  readonly drive: DomainVm;
  /** The entry it is now; `null` while the drive has none for it. */
  entryId(): Promise<string | null>;
  nodeOfEntry(domain: string, entryId: string): Promise<string | null>;
  onLink(link: string): Promise<LinkState>;
  /** The map has it, as the node `id` of its drive. It is told once. */
  onNode(hit: { node: GraphRiverNodeVm; path: readonly GraphRiverNodeVm[] }, id: string): void;
}

const logEntry = logFailure("journey.followEntry");

/** Answers what ends the waiting. */
export function followEntry(of: FollowEntry): () => void {
  const { drive } = of;
  let over = false;
  let looks = false;
  /** The graph moved while it was looked into. */
  let again = false;
  const look = async () => {
    again = looks;
    if (looks || over) return;
    looks = true;
    try {
      do {
        again = false;
        const entry = await of.entryId();
        const node = entry === null ? null : await of.nodeOfEntry(drive.domain, entry);
        const found = node === null ? "gone" : await of.onLink(nodeLink(drive.domain, node));
        if (over) return;
        if (node !== null && typeof found !== "string") {
          stop();
          of.onNode(found.hit, node);
          return;
        }
      } while (again);
    } finally {
      looks = false;
    }
  };
  const lookNow = () => void look().catch(logEntry);
  const watch = coreClient().watch(
    "graph.watch",
    { target: { server: drive.server, domain: drive.domain } },
    { onEvent: lookNow, onEnd: () => {} },
  );
  const stop = () => {
    over = true;
    watch.stop();
  };
  watch.started.catch(logEntry);
  lookNow();
  return stop;
}
