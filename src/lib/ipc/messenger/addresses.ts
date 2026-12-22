/** A room's address and the rooms it leads to (D-52): for drafts, sessions and open rooms alike. */
import { invoke } from "@/lib/ipc/client";
import type { AddressVm } from "@/lib/ipc/gen/AddressVm";

/**
 * What each address is, in the order given: `matrix:roomid/…` as a session's README and a program's
 * draft write it, or a bare room id, whose `uri` is what to write. `rooms` names each account that is
 * in the room, with its name, network and how many are in it; it is empty when none is. The page
 * never reads or makes an address itself.
 */
export async function roomsAt(addresses: readonly string[]): Promise<AddressVm[]> {
  return await invoke<AddressVm[]>("rooms_at", { addresses });
}
