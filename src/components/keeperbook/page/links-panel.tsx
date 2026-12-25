import { openKeeperLink } from "@/lib/links/open-link";
import { followExternalUrl } from "@/lib/notes/follow-link";
import { PanelItem } from "./chrome-popover";

/** Opens an address with keeper's own opener. `null`, or a sentence about why it stayed shut. */
export async function openAddress(address: string): Promise<string | null> {
  if (/^keeper:/i.test(address)) {
    return (await openKeeperLink(address)) ? null : "keeper could not open this link.";
  }
  return await followExternalUrl(address);
}

/** The addresses in a box, written out: one opens what one has read, never what the words said it was. */
export function LinksPanel({
  addresses,
  onOpen,
}: {
  readonly addresses: readonly string[];
  onOpen(address: string): void;
}) {
  return addresses.map((address) => (
    <PanelItem
      key={address}
      label={address}
      className="break-all"
      onPress={() => onOpen(address)}
    />
  ));
}
