/** Rooms by their address in the browser rig (D-52): the mock inbox's rooms, on their accounts. */
import type { InboxRoomVm } from "@/lib/ipc/client";
import type { AddressVm } from "@/lib/ipc/gen/AddressVm";

/** `room_uris`. The rig reads the plain form alone; Rust reads the whole scheme. */
export const roomUrisFake = (addresses: readonly string[]): (string | null)[] =>
  addresses.map((address) => {
    const id = /^(?:matrix:roomid\/|!)([^/?#\s]+)$/.exec(address.trim())?.[1];
    return id === undefined ? null : `matrix:roomid/${id}`;
  });

/** `rooms_at` over `rooms`. */
export function roomsAtFake(rooms: readonly InboxRoomVm[], addresses: readonly string[]) {
  const uris = roomUrisFake(addresses);
  return addresses.map((address, at): AddressVm => {
    const uri = uris[at];
    if (uri === null) return { address, uri, rooms: [] };
    return {
      address,
      uri,
      rooms: rooms
        .filter(({ roomId }) => uri === `matrix:roomid/${roomId.slice(1)}`)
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
