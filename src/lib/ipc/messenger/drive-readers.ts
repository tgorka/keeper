/** Who reads a drive, and the person's yes to them (D-52, CO/AD-13), for keeper's main window. */
import { invoke } from "@/lib/ipc/client";
import type { DriveReadersVm } from "@/lib/ipc/gen/DriveReadersVm";

/** A drive of the server this device is paired with. */
export interface DriveAt {
  server: string;
  domain: string;
  drive: string;
}

/**
 * Who reads the drive now, people and agents, and whether this person said yes to exactly them;
 * `readers` is `null` while keeper does not know. Rejects with the `IpcError` envelope for a drive that
 * is not this person's on this device.
 */
export async function driveReaders({ server, domain, drive }: DriveAt): Promise<DriveReadersVm> {
  return await invoke<DriveReadersVm>("drive_readers", { server, domain, drive });
}

/**
 * The person said yes to `readersSeen`, the ids they were shown: `true`, and remembered, when those are
 * who reads the drive; `false` when it is anyone else by now.
 */
export async function driveReadersAgree(
  { server, domain, drive }: DriveAt,
  readersSeen: readonly string[],
): Promise<boolean> {
  return await invoke<boolean>("drive_readers_agree", { server, domain, drive, readersSeen });
}
