/**
 * Inbox drop, paste, and path-based upload helpers (Story 4.1: C4-REQ-01..05).
 *
 * Self-contained over `CoreClient` and existing public exports of `drive-actions.ts`, so
 * `drive-actions.ts`, `leaf-viewer.tsx`, and `standalone-file-window.tsx` gain zero bytes
 * (`check:journey-chunks`).
 */
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphEditVm } from "@/lib/core/gen/operations";
import { inboxOf, isRecord, textOf } from "@/lib/drive-inbox";
import { logFailure } from "@/lib/failure";
import { notifyInboxChanged } from "@/lib/inbox-signal";
import type { UploadRunVm } from "@/lib/ipc/gen/UploadRunVm";
import { classifyAddress } from "@/lib/sources/classify-address";
import {
  type AddedFiles,
  type AddedPage,
  actionErrorSentence,
  addDriveFiles,
  addWebPage,
  type CreatedItem,
  destinationOf,
  INLINE_PUT_MAX_BYTES,
  NOT_SENT_STOPPED,
  type NodeDriveTarget,
  normalizeSingleName,
  type PickedFile,
  type Placing,
} from "./drive-actions";
import { nameWaits } from "./drive-save";
import { verdictOf } from "./use-inspector";

const logInboxDropAction = logFailure("journey.inboxDropActions");

const AFTER_SYNC =
  "Saved on this device. It goes to the drive when you are back online, and onto the map with the drive's next import.";

/** Where a dropped or picked item is written, and the stone it is meant for when that is another. */
export interface InboxDestination {
  folder: Pick<NodeDriveTarget, "entryId" | "drive" | "path">;
  meantFor: string | null;
  waits: boolean;
}

async function editGraph(
  client: CoreClient,
  target: { server: string; domain: string },
  edit: GraphEditVm,
  onNode?: (id: string) => void,
): Promise<string | null> {
  try {
    const answer: unknown = await client.call("graph.edit", { target, edit });
    const made = isRecord(answer) ? textOf(answer, "created_node") : null;
    if (made !== null && made.trim() !== "") onNode?.(made);
    if (isRecord(answer) && answer.ok === true && answer.kept === false) return null;
    const verdict = verdictOf(answer);
    return verdict.kind === "refused" ? verdict.sentence : null;
  } catch (error: unknown) {
    logInboxDropAction(error);
    return actionErrorSentence(error, "keeper could not update the river map.");
  }
}

async function placeEntryOnMap(
  client: CoreClient,
  target: { server: string; domain: string },
  entryId: string | null,
  meantFor: string | null,
): Promise<{ nodeId: string | null; notice?: string }> {
  if (entryId === null) return { nodeId: null, notice: AFTER_SYNC };
  let nodeId: string | null = null;
  const refused = await editGraph(
    client,
    target,
    {
      kind: "add_entry",
      entry_id: entryId,
      text: undefined,
      ...(meantFor === null ? {} : { target: meantFor }),
    },
    (id) => {
      nodeId = id;
    },
  );
  if (refused === null) return { nodeId };
  const base = `It is on the drive, but the map does not show it yet: ${refused}`;
  return {
    nodeId,
    notice: meantFor === null ? base : `${base} In the inbox it stands without its place then.`,
  };
}

/**
 * Resolve the upload destination for a drop or picker action: when `placeId` is `null` (the inbox
 * place itself), goes straight into the drive's `inbox/new` without a target; otherwise uses
 * {@link destinationOf} so drops on another stone land in `inbox/new` with that stone as target.
 */
export async function resolveInboxDestination(
  client: CoreClient,
  domain: DomainVm,
  placeId: string | null,
  placing: Placing = {},
): Promise<InboxDestination> {
  if (placeId === null) {
    const inbox = await inboxOf(client, domain, null);
    if (inbox === null) throw new Error("This drive has no inbox.");
    return { folder: inbox.lists.new, meantFor: null, waits: true };
  }
  const to = await destinationOf(client, domain, placeId, placing);
  if (to === null) throw new Error("This collection has no folder on a drive to put files in.");
  return to;
}

/**
 * Add a web or program address to the drive's inbox (`inbox/new`), optionally tied to
 * `targetNodeId` via `keeper:target` (C4-REQ-01, C4-REQ-03). Routes through
 * {@link classifyAddress} (Story 4.2 seam). Falls back to adding directly on `targetNodeId` when
 * the drive has no inbox (E04-REQ-04). `null` once `takenBack` says so before it was sent.
 */
export async function addAddressToInbox(
  client: CoreClient,
  domain: DomainVm,
  rawAddress: string,
  rawTitle = "",
  options: {
    drive?: string | null;
    targetNodeId?: string | null;
    takenBack?: () => boolean;
  } = {},
): Promise<(AddedPage & { title: string; inInbox: boolean; notice?: string }) | null> {
  const takenBack = options.takenBack ?? (() => false);
  const classified = classifyAddress(rawAddress);
  const address = classified?.address ?? rawAddress.trim();
  const title = rawTitle.trim() || classified?.defaultTitle || address;
  const targetNodeId = options.targetNodeId ?? null;
  const target = { server: domain.server, domain: domain.domain };
  const inbox = await inboxOf(client, domain, options.drive ?? null).catch((error: unknown) => {
    logInboxDropAction(error);
    return null;
  });
  if (inbox === null) {
    if (targetNodeId === null) throw new Error("This drive has no inbox.");
    if (takenBack()) return null;
    const page = await addWebPage(client, domain, targetNodeId, address, title);
    return { ...page, title, inInbox: false };
  }
  let intoNodeId = inbox.lists.new.nodeId ?? null;
  if (intoNodeId === null) {
    const placed = await placeEntryOnMap(client, target, inbox.lists.new.entryId, null);
    intoNodeId = placed.nodeId ?? inbox.nodeId ?? null;
  }
  if (intoNodeId === null) {
    throw new Error("keeper could not locate this drive's inbox on the map.");
  }
  if (takenBack()) return null;
  const page = await addWebPage(client, domain, intoNodeId, address, title);
  let notice: string | undefined;
  if (targetNodeId !== null && targetNodeId !== intoNodeId && page.nodeId !== null) {
    const refused = await editGraph(client, target, {
      kind: "connect",
      node_id: page.nodeId,
      relation: "keeper:target",
      outgoing: true,
      target: { kind: "existing", id: targetNodeId },
    });
    if (refused !== null && !refused.toLowerCase().includes("already connected")) {
      notice = `It waits in the inbox, but without its target: ${refused}`;
    }
  }
  notifyInboxChanged(domain);
  return { ...page, ...(notice === undefined ? {} : { notice }), title, inInbox: true };
}

/** One top-level uploaded item inside `folderPath` whose entry id can be placed on the map. */
export interface UploadedTopEntry {
  kind: "file" | "folder";
  target: string;
  name: string;
  entryId: string;
}

/**
 * Extract the direct children of `folderPath` that reached the drive in `run`, deduplicated by
 * entry id: top-level folders (from `run.folders`) and top-level files (from `run.outcomes`).
 * Nested files inside a dropped folder are omitted so one folder drop gets one `keeper:target`.
 */
export function topLevelUploadedEntries(folderPath: string, run: UploadRunVm): UploadedTopEntry[] {
  const clean = folderPath.replace(/^\/+|\/+$/g, "");
  const prefix = clean === "" ? "" : `${clean}/`;
  const isDirect = (rel: string) => {
    if (!rel.startsWith(prefix)) return false;
    const rest = rel.slice(prefix.length);
    return rest !== "" && !rest.includes("/");
  };
  const seen = new Set<string>();
  const entries: UploadedTopEntry[] = [];
  for (const folder of run.folders ?? []) {
    if (!isDirect(folder.target) || seen.has(folder.entryId)) continue;
    seen.add(folder.entryId);
    entries.push({
      kind: "folder",
      target: folder.target,
      name: folder.target.slice(prefix.length),
      entryId: folder.entryId,
    });
  }
  for (const outcome of run.outcomes) {
    if (outcome.entryId == null || !isDirect(outcome.target) || seen.has(outcome.entryId)) continue;
    seen.add(outcome.entryId);
    entries.push({
      kind: "file",
      target: outcome.target,
      name: outcome.target.slice(prefix.length),
      entryId: outcome.entryId,
    });
  }
  return entries;
}

/**
 * Place the top-level files and folders of a path-based upload onto the map (attaching
 * `keeper:target` when `meantFor` is set) and collect every partial failure by item name
 * (C4-REQ-02, C4-REQ-03, C4-REQ-04).
 */
export async function finalizeUploadedPaths(
  client: CoreClient,
  domain: DomainVm,
  destination: InboxDestination,
  run: UploadRunVm,
): Promise<AddedFiles> {
  const target = { server: domain.server, domain: domain.domain };
  const top = topLevelUploadedEntries(destination.folder.path, run);
  const items: CreatedItem[] = [];
  const refused: { name: string; why: string }[] = [];

  for (const entry of top) {
    const placed = await placeEntryOnMap(client, target, entry.entryId, destination.meantFor);
    items.push({
      kind: entry.kind,
      name: entry.name,
      entryId: entry.entryId,
      path: entry.target,
      ...placed,
    });
  }
  for (const outcome of run.outcomes) {
    if (outcome.kind === "sent") continue;
    if (outcome.kind === "conflict_copy") {
      const match = items.find((item) => item.entryId === outcome.entryId);
      if (match !== undefined) {
        match.notice = match.notice ? `${outcome.sentence} ${match.notice}` : outcome.sentence;
      } else {
        refused.push({ name: outcome.target, why: outcome.sentence });
      }
      continue;
    }
    refused.push({ name: outcome.target, why: outcome.sentence });
  }
  if (destination.waits) notifyInboxChanged(domain);
  return { items, refused };
}

function bytesToBase64(bytes: Uint8Array): string {
  if (bytes.byteLength > INLINE_PUT_MAX_BYTES) {
    throw new Error(
      "This file is too large to send from the map (maximum 2.9 MiB). Drop it from your file manager instead.",
    );
  }
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    let part = "";
    for (let j = 0; j < slice.length; j += 1) part += String.fromCharCode(slice[j]);
    binary += part;
  }
  return btoa(binary);
}

/** Add browser `File` objects (e.g. pasted or web-dropped) into the inbox or target stone. */
export async function addDroppedFilesToInbox(
  client: CoreClient,
  domain: DomainVm,
  placeId: string | null,
  files: readonly PickedFile[],
  /** Asked before each file: whether the person stopped it. */
  stopped: () => boolean = () => false,
): Promise<AddedFiles> {
  if (placeId !== null) {
    const result = await addDriveFiles(client, domain, placeId, files, {}, stopped);
    if (result.items.length > 0) notifyInboxChanged(domain);
    return result;
  }
  const target = { server: domain.server, domain: domain.domain };
  const to = await resolveInboxDestination(client, domain, null);
  const added: AddedFiles = { items: [], refused: [] };
  const fold = (one: string) => one.normalize("NFC").toLowerCase();
  for (const file of files) {
    if (stopped()) {
      added.refused.push({ name: file.name, why: NOT_SENT_STOPPED });
      continue;
    }
    try {
      const name = normalizeSingleName(file.name);
      const listed: unknown = await client.call("files.ls", { target, entry: to.folder.entryId });
      const entries = isRecord(listed) && Array.isArray(listed.entries) ? listed.entries : [];
      const collision = entries.find(
        (e) => isRecord(e) && typeof e.name === "string" && fold(e.name) === fold(name),
      );
      if (collision !== undefined && isRecord(collision) && typeof collision.name === "string") {
        throw new Error(
          `“${collision.name}” already waits in the inbox. Give this one another name.`,
        );
      }
      const bytes = new Uint8Array(await file.arrayBuffer());
      const path = to.folder.path === "" ? name : `${to.folder.path}/${name}`;
      const answer: unknown = await client
        .call("files.put", {
          target,
          drive: to.folder.drive,
          path,
          content: bytesToBase64(bytes),
        })
        .catch((error: unknown) => {
          throw nameWaits(error, name);
        });
      const outcome =
        isRecord(answer) && typeof answer.outcome === "string" ? answer.outcome : "accepted";
      if (outcome === "refused" || outcome === "dropped") {
        throw new Error(
          (isRecord(answer) ? (textOf(answer, "refused") ?? textOf(answer, "dropped")) : null) ??
            "keeper could not create this file on the drive.",
        );
      }
      const entryId = isRecord(answer) ? textOf(answer, "entry_id") : null;
      const proposed = outcome === "proposed";
      const made: CreatedItem = { kind: "file", name, entryId, nodeId: null, path, proposed };
      if (proposed) {
        added.items.push(made);
        continue;
      }
      const placed = await placeEntryOnMap(client, target, entryId, null);
      added.items.push({ ...made, ...placed });
    } catch (error: unknown) {
      logInboxDropAction(error);
      const why = actionErrorSentence(error, "keeper could not add this file.");
      added.refused.push({ name: file.name, why });
    }
  }
  if (added.items.length > 0) notifyInboxChanged(domain);
  return added;
}
