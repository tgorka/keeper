/**
 * Opens what a node of the map stands for outside keeper (graph-modules E07 S1, D-83): the press reads the
 * node's locator from this device, and its kind says what opening does (`resolvers.ts`). What is no web page
 * goes through keeper's Rust, and is open now only where the person is not to be asked first (D-89). A chunk
 * of its own, which the first such press brings.
 */
import type { CoreClient } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { withoutAddress } from "./address";
import type { SourcesPort } from "./port";
import { openingOf, throughRust } from "./resolvers";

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
  /** keeper's own way out for what is no web page; without one, its address is shown. */
  sources?: SourcesPort;
  /** Whether the person has gone on since they pressed: nothing is opened then. */
  gone(): boolean;
}

/**
 * What became of the press: nothing more to do, a sentence for the person, or an address that is to be shown,
 * since it opens nowhere or the person is asked about it first.
 */
export type SourceOpened = null | { refusal: string } | "show";

export async function openSource(ask: SourceAsk): Promise<SourceOpened> {
  const { client, drive, id, title, open = openInTab, sources, gone } = ask;
  let address = "";
  let where = "";
  try {
    const target = { server: drive.server, domain: drive.domain };
    const { locator } = await client.call("graph.view_node", { target, node: id });
    if (gone()) return null;
    address = locator?.locator ?? "";
    const opening = openingOf(locator?.kind, address);
    if (opening.how === "browser") {
      address = opening.address;
      where = " in your browser";
      await open(address);
      return null;
    }
    if (!throughRust(opening) || sources === undefined) return "show";
    const { state } = await sources.open({ ...target, node: id }, null);
    return state === "opened" ? null : "show";
  } catch (raw) {
    logSource(withoutAddress(raw, address));
    return { refusal: `keeper could not open “${title}”${where}.` };
  }
}
