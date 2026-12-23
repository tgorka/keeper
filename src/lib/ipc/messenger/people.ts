/** The rooms a person's addresses lead to (D-53; Companion E05 S6). */
import { invoke } from "@/lib/ipc/client";
import type { HandleRoomsVm } from "@/lib/ipc/gen/HandleRoomsVm";

/**
 * What each handle of a person's note is, and the rooms it leads to, in the order given. The page
 * never reads a handle itself. Rejects with the `IpcError` envelope (`code: "unsupported"`) and its
 * sentence while it is not built.
 */
export async function peopleRooms(handles: readonly string[]): Promise<HandleRoomsVm[]> {
  return await invoke<HandleRoomsVm[]>("people_rooms", { handles });
}
