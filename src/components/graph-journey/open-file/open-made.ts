/** Opens a file the drive has and the map may not show yet: one that was made this moment. */
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { nodeLink } from "@/lib/links/keeper-link";
import type { LinkState } from "../places/links";

/** How long a file that was just made may take to come to the map. */
const ON_THE_MAP_MS = 10_000;
const LOOK_MS = 500;

export interface OpenMade {
  readonly at: { readonly domain: string; readonly entryId: string; readonly name: string };
  /** Absent where no core knows the drive's entries: then the file is on its way to no map. */
  nodeOfEntry: ((domain: string, entryId: string) => Promise<string | null>) | undefined;
  onLink(link: string): Promise<LinkState>;
  onOpen(node: GraphRiverNodeVm, path: readonly GraphRiverNodeVm[]): void;
  refuse(sentence: string): void;
  /** Whoever asked is there no more. */
  gone(): boolean;
}

export async function openMade(of: OpenMade): Promise<void> {
  const { at, nodeOfEntry } = of;
  if (nodeOfEntry === undefined) return;
  const asked = Date.now();
  for (;;) {
    const node = await nodeOfEntry(at.domain, at.entryId);
    const found = node === null ? "gone" : await of.onLink(nodeLink(at.domain, node));
    if (of.gone()) return;
    if (typeof found !== "string") {
      of.onOpen(found.hit.node, found.hit.path);
      return;
    }
    if (Date.now() - asked > ON_THE_MAP_MS) {
      of.refuse(`“${at.name}” is on the drive, but the map does not show it yet.`);
      return;
    }
    await new Promise((done) => setTimeout(done, LOOK_MS));
  }
}
