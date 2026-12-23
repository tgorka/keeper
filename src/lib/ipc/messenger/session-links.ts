/** A session's `rooms` and `people` in its README (D-52; Companion E05 S7). */
import { invoke } from "@/lib/ipc/client";
import type { SessionLinkKey } from "@/lib/ipc/gen/SessionLinkKey";

/**
 * The README `text` with `value` added to list `key`, or taken out when `remove`: every other byte as
 * it was, and `text` itself when nothing had to change. It reads and writes no file. Rejects with the
 * `IpcError` envelope (`code: "notesInvalid"`) and its sentence for a list written in a way keeper does
 * not change, and for a value it would not follow itself.
 */
export async function sessionLinksEdit(
  text: string,
  key: SessionLinkKey,
  value: string,
  remove: boolean,
): Promise<string> {
  return await invoke<string>("session_links_edit", { text, key, value, remove });
}
