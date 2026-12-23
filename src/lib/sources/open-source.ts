/**
 * Opens what a node of the map stands for outside keeper (graph-modules E07 S1, D-83): the press reads the
 * node's locator from this device, and its kind says what opening does (`resolvers.ts`). A chunk of its own,
 * which the first such press brings.
 */
import type { CoreClient } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { withoutAddress } from "./address";
import { openingOf } from "./resolvers";

const logSource = logFailure("journey.openSource");

/** Hands `address` to the browser. */
export type OpenAddress = (address: string) => Promise<unknown>;

/** Where keeper is a page of the browser itself: a tab of its own, which knows nothing of this page. */
export const openInTab: OpenAddress = async (address) => {
  window.open(address, "_blank", "noopener,noreferrer");
};

export interface SourceAsk {
  client: Pick<CoreClient, "call">;
  drive: DomainVm;
  /** The node, by its id in that drive. */
  id: string;
  title: string;
  /** keeper's own way to the browser; without one, {@link openInTab}. */
  open?: OpenAddress;
  /** Whether the person has gone on since they pressed: nothing is opened then. */
  gone(): boolean;
}

/**
 * What became of the press: nothing more to do, a sentence for the person, or an address that opens nowhere
 * and is to be shown.
 */
export type SourceOpened = null | { refusal: string } | "show";

export async function openSource(ask: SourceAsk): Promise<SourceOpened> {
  const { client, drive, id, title, open = openInTab, gone } = ask;
  let address = "";
  try {
    const target = { server: drive.server, domain: drive.domain };
    const { locator } = await client.call("graph.view_node", { target, node: id });
    if (gone()) return null;
    const opening = openingOf(locator?.kind, locator?.locator ?? "");
    if (opening.how !== "browser") return "show";
    address = opening.address;
    await open(address);
    return null;
  } catch (raw) {
    logSource(withoutAddress(raw, address));
    return { refusal: `keeper could not open “${title}” in your browser.` };
  }
}
