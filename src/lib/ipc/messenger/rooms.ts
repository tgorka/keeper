/**
 * A group room and its people (D-52; Companion E05 S4). Inviting somebody is `roomInvite`, and the
 * topic `roomSetTopic`, as `/invite` and `/topic` use them. Each rejects with the `IpcError` envelope,
 * whose message is the sentence to show: what cannot be asked for, or what the server refused and why.
 */
import { invoke } from "@/lib/ipc/client";
import type { RoomCreatedVm } from "@/lib/ipc/gen/RoomCreatedVm";
import type { RoomPeopleVm } from "@/lib/ipc/gen/RoomPeopleVm";

/**
 * Make a private, encrypted room on one account and invite `people` (Matrix ids): answers the room
 * and whom the server would not invite. The room stands without them.
 */
export async function roomCreate(
  accountId: string,
  name: string,
  people: readonly string[],
): Promise<RoomCreatedVm> {
  return await invoke<RoomCreatedVm>("room_create", { accountId, name, people });
}

/**
 * Who is in a room, those whose name holds `named` when it is given, and what may be changed. It
 * reads this device; with `ask`, the server too, for whoever this device does not know.
 */
export async function roomPeople(
  accountId: string,
  roomId: string,
  { named, ask = false }: { named?: string; ask?: boolean } = {},
): Promise<RoomPeopleVm> {
  return await invoke<RoomPeopleVm>("room_people", {
    accountId,
    roomId,
    named: named ?? null,
    ask,
  });
}

/** Remove somebody from a room: ask the person first. */
export async function roomPersonRemove(
  accountId: string,
  roomId: string,
  userId: string,
): Promise<void> {
  await invoke<void>("room_person_remove", { accountId, roomId, userId });
}

/** Change a room's name, for everyone in it. */
export async function roomRename(accountId: string, roomId: string, name: string): Promise<void> {
  await invoke<void>("room_rename", { accountId, roomId, name });
}
