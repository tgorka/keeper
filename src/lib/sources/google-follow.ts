/**
 * Pure domain rules for following a recognised Google address in a drive's Google connection
 * (Story 4.2: C4-REQ-07, C4-REQ-08).
 *
 * Shared by the inbox drop/paste dialog (`inbox-drop-dialog.tsx`), the Inbox stone intake
 * (`inbox-intake.ts`), and the Settings connection form (`connection-form.tsx`). Imports no Tauri
 * IPC or React code so it stays clean for both desktop and web-extension bundles.
 */
import type { ConnectionChange } from "@/lib/ipc/gen/ConnectionChange";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { ConnectionVm } from "@/lib/ipc/gen/ConnectionVm";
import type { DriveConnectionsVm } from "@/lib/ipc/gen/DriveConnectionsVm";
import type { GoogleAddress, GoogleAddressKind } from "./google-address";

export interface ReadableGoogleConnection {
  readonly name: string;
  readonly document: ConnectionDocumentVm;
  readonly targetMissing: boolean;
  readonly said: string | null;
}

export type GoogleFollowAvailability =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly message: string }
  | {
      readonly status: "already";
      readonly connection: ReadableGoogleConnection;
      readonly fixed: string | null;
      readonly pickerNotice: string;
    }
  | { readonly status: "fixed"; readonly reason: string; readonly again: boolean }
  | { readonly status: "none"; readonly unreadCount: number; readonly pickerNotice: string }
  | { readonly status: "ready"; readonly connections: readonly ReadableGoogleConnection[] };

export type GoogleFollowOutcome =
  | { readonly phase: "confirming"; readonly sentence: string }
  | { readonly phase: "waiting"; readonly sentence: string; readonly pickerNotice: string }
  | { readonly phase: "refused"; readonly sentence: string }
  | { readonly phase: "followed"; readonly sentence: string; readonly pickerNotice: string };

/**
 * Plain-English statement of when Google's own picker must still allow the file or folder for a
 * Google connection, and where that is done (C4-REQ-08). Names no private program.
 */
export function googlePickerNotice(
  kind: GoogleAddressKind,
  connection?: {
    readonly name: string;
    readonly document: Pick<ConnectionDocumentVm, "runner" | "secret">;
  },
): string {
  const folderNote =
    kind === "folder"
      ? " Picking a folder in Google's picker may still need you to pick the files inside it."
      : "";
  if (connection === undefined) {
    return (
      `Google's own picker must still allow this ${kind} for the connection before its runner can read it. ` +
      "Allow it in your runner's Google sign-in picker (Settings › Sync & drives › Connections)." +
      folderNote
    );
  }
  const { name, document } = connection;
  const where =
    document.secret !== null
      ? `when signing in for ${document.secret} (Settings › Sync & drives › Connections)`
      : `in ${document.runner}'s Google sign-in picker (Settings › Sync & drives › Connections)`;
  return (
    `Google's own picker must still allow this ${kind} for ${name} before ${document.runner} can read it. ` +
    `Allow it ${where}.${folderNote}`
  );
}

/** Readable Google connections on `drive`, excluding any unreadable document this keeper cannot parse. */
export function readableGoogleConnections(
  drive: DriveConnectionsVm | undefined,
): ReadableGoogleConnection[] {
  if (drive === undefined) return [];
  const out: ReadableGoogleConnection[] = [];
  for (const conn of drive.connections) {
    if (conn.document !== null && conn.document.provider === "google") {
      out.push({
        name: conn.name,
        document: conn.document,
        targetMissing: conn.targetMissing,
        said: conn.said,
      });
    }
  }
  return out;
}

/**
 * Determine what can be done to follow `google` on `domain` right now:
 * - Already followed on a Google connection of this drive -> says so, never added twice.
 * - Person may not change this drive's connections (`fixed !== null`) -> says who may, before choosing.
 * - No Google connections on this drive -> leads to creating one with the address kept.
 * - One or more Google connections -> ready to follow (one directly, several by choice).
 */
export function inspectGoogleFollow(
  vm: ConnectionsVm | null,
  error: string | null,
  domain: string,
  google: GoogleAddress,
): GoogleFollowAvailability {
  if (error !== null) return { status: "error", message: error };
  if (vm === null) return { status: "loading" };

  const drive = vm.drives.find((one) => one.domain === domain);
  const googleConns = readableGoogleConnections(drive);

  const already = googleConns.find((conn) => conn.document.include.includes(google.include));
  if (already !== undefined) {
    return {
      status: "already",
      connection: already,
      fixed: drive?.fixed ?? null,
      pickerNotice: googlePickerNotice(google.kind, already),
    };
  }

  if (drive?.fixed !== null && drive?.fixed !== undefined) {
    return { status: "fixed", reason: drive.fixed, again: drive.again };
  }

  if (googleConns.length === 0) {
    const unreadCount = (drive?.connections ?? []).filter((c) => c.document === null).length;
    return {
      status: "none",
      unreadCount,
      pickerNotice: googlePickerNotice(google.kind),
    };
  }

  return { status: "ready", connections: googleConns };
}

/**
 * Snapshot readable Google documents on `drive` by name so a `replace` sends the exact `was` the
 * person saw and never overwrites a change made elsewhere meanwhile.
 */
export function snapshotGoogleDocuments(
  drive: DriveConnectionsVm | undefined,
): Map<string, ConnectionDocumentVm> {
  const map = new Map<string, ConnectionDocumentVm>();
  for (const conn of readableGoogleConnections(drive)) {
    map.set(conn.name, structuredClone(conn.document));
  }
  return map;
}

/**
 * Build the `ConnectionChange` (`replace`) that adds `google.include` to `was`, keeping every
 * other field and every existing `include` entry verbatim (including any property this UI does not
 * inspect). Returns `null` if `was.include` already contains `google.include`.
 */
export function buildGoogleFollowChange(
  name: string,
  was: ConnectionDocumentVm,
  google: GoogleAddress,
): ConnectionChange | null {
  if (was.include.includes(google.include)) return null;
  const document: ConnectionDocumentVm = {
    ...was,
    include: [...was.include, google.include],
  };
  return { kind: "replace", name, was, document };
}

/**
 * Evaluate whether the server has confirmed following `google` in `connectionName` on `domain`.
 * Never claims the document is followed while offline, still saving, or before `ConnectionsVm`
 * reflects the server-accepted document.
 */
export function evaluateFollowOutcome(
  vm: ConnectionsVm | null,
  domain: string,
  connectionName: string,
  google: GoogleAddress,
): GoogleFollowOutcome {
  const drive = vm?.drives.find((one) => one.domain === domain);
  if (drive === undefined) {
    return { phase: "confirming", sentence: "Waiting for the server to confirm…" };
  }
  if (drive.fixed !== null) {
    return { phase: "refused", sentence: drive.fixed };
  }
  const conn: ConnectionVm | undefined = drive.connections.find(
    (one) => one.name === connectionName,
  );
  if (conn === undefined) {
    return {
      phase: "refused",
      sentence: drive.said ?? "This connection was taken away meanwhile.",
    };
  }
  const pickerNotice = googlePickerNotice(
    google.kind,
    conn.document !== null ? { name: conn.name, document: conn.document } : undefined,
  );
  if (conn.said !== null) {
    if (conn.said.startsWith("Saving")) {
      return { phase: "confirming", sentence: "Waiting for the server to confirm…" };
    }
    if (conn.said.startsWith("Waiting")) {
      return { phase: "waiting", sentence: conn.said, pickerNotice };
    }
    return { phase: "refused", sentence: conn.said };
  }
  if (!drive.current) {
    return {
      phase: "waiting",
      sentence: "Waiting. It is saved when this device is online.",
      pickerNotice,
    };
  }
  if (conn.document?.include.includes(google.include)) {
    return {
      phase: "followed",
      sentence: `Followed by ${conn.name} (into ${conn.document.target}).`,
      pickerNotice,
    };
  }
  return { phase: "confirming", sentence: "Waiting for the server to confirm…" };
}
