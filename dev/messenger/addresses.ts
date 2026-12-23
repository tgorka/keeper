/** Rooms by their address in the browser rig (D-53): the mock inbox's rooms, on their accounts. */
import type { InboxRoomVm } from "@/lib/ipc/client";
import type { AddressVm } from "@/lib/ipc/gen/AddressVm";

/** `rooms_at` over `rooms`. The rig reads the plain form alone; Rust reads the whole scheme. */
export function roomsAtFake(rooms: readonly InboxRoomVm[], addresses: readonly string[]) {
  return addresses.map((address): AddressVm => {
    const id = /^(?:matrix:roomid\/|!)([^/?#\s]+)$/.exec(address.trim())?.[1];
    if (id === undefined) return { address, uri: null, rooms: [] };
    return {
      address,
      uri: `matrix:roomid/${id}`,
      rooms: rooms
        .filter(({ roomId }) => roomId === `!${id}`)
        .map(({ accountId, roomId, displayName, network }) => ({
          accountId,
          roomId,
          name: displayName,
          network,
          members: 3,
        })),
    };
  });
}
