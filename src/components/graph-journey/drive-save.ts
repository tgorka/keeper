/**
 * Save UTF-8 text into a drive file entry and sync its details onto its graph node.
 * Split from `drive-actions.ts` so `LeafViewer` and `StandaloneFileWindow` do not pull in
 * file creation, renaming, deletion and variant helpers.
 *
 * Pure over `CoreClient` — imports no Tauri shell command (`check:web-extension`).
 */

import { type CoreClient, isCoreError } from "@/lib/core";
import type { DomainVm, GraphEditVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { verdictOf } from "./use-inspector";

const logDriveSave = logFailure("journey.driveActions");

/** Inline put byte ceiling from `keeper-files` (`3 MiB - 64 KiB`). */
export const INLINE_PUT_MAX_BYTES = 3 * 1024 * 1024 - 64 * 1024;

export interface SaveFileResult {
  outcome: string;
  sentence: string;
  entryId: string;
  /** `true` when the server saved the edit as a separate conflict copy rather than overwriting. */
  conflictCopy?: boolean;
  /** `true` when the server recreated a deleted entry under a new `entryId`. */
  recreated?: boolean;
  /** The node standing for a recreated file, when the map took it. */
  nodeId?: string | null;
  /** What the graph did not take of a save the drive did. */
  notice?: string;
  /** The content that waits on this device to be sent: what the next save is made from. */
  unsent?: string;
}

/** Of a save the server refused for now: it is on this device, and is asked again. */
const NOT_TAKEN_YET =
  "Saved on this device. The server does not take it yet; keeper keeps it and asks again by itself.";

/** The document a save is of: its node, and the text the drive held before it. */
export interface SavedDocument {
  nodeId: string;
  before: string;
}

/** Why an item put on the drive while offline is not on the map: its entry is not made yet. */
export const AFTER_SYNC =
  "Saved on this device. It goes to the drive when you are back online, and onto the map with the drive's next import.";

/** Extract a human-readable error message from a CoreError, IpcError, or generic Error. */
export function actionErrorSentence(error: unknown, fallback: string): string {
  if (isCoreError(error) && error.message.trim() !== "") return error.message;
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    typeof error.message === "string" &&
    error.message.trim() !== ""
  ) {
    return error.message;
  }
  return fallback;
}

/** What a new file is refused with whose name one has that waits on this device: no list of the drive has it. */
export function nameWaits(error: unknown, name: string): unknown {
  return isCoreError(error) && error.reason === "files.exists"
    ? new Error(`“${name}” waits on this device to be sent already. Give this one another name.`)
    : error;
}

/** Encode a UTF-8 string into standard padded base64. */
export const utf8ToBase64 = (text: string): string => toBase64(new TextEncoder().encode(text));

/** Standard padded base64, without overflowing the call stack. */
export function toBase64(bytes: Uint8Array): string {
  if (bytes.byteLength > INLINE_PUT_MAX_BYTES) {
    throw new Error(
      "This file is too large to send from the map (maximum 2.9 MiB). Add it in Files instead.",
    );
  }
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    let part = "";
    for (let j = 0; j < slice.length; j += 1) {
      part += String.fromCharCode(slice[j]);
    }
    binary += part;
  }
  return btoa(binary);
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

export function stringField(record: unknown, key: string): string | null {
  if (!isRecord(record)) return null;
  const v = record[key];
  return typeof v === "string" && v.trim() !== "" ? v : null;
}

/**
 * The graph's half of an action whose drive half landed: `null` once the map holds it, else why not.
 * An edit of something the graph says already is no refusal.
 */
export async function graphStep(
  client: CoreClient,
  target: { server: string; domain: string },
  edit: GraphEditVm,
  onNode?: (id: string) => void,
): Promise<string | null> {
  return graphAnswer(client.call("graph.edit", { target, edit }), onNode);
}

/** What became of an edit of the graph, as {@link graphStep} says it. */
export async function graphAnswer(
  asked: Promise<unknown>,
  onNode?: (id: string) => void,
): Promise<string | null> {
  try {
    const answer: unknown = await asked;
    const made = stringField(answer, "created_node");
    if (made !== null) onNode?.(made);
    if (isRecord(answer) && answer.ok === true && answer.kept === false) return null;
    const verdict = verdictOf(answer);
    return verdict.kind === "refused" ? verdict.sentence : null;
  } catch (error: unknown) {
    logDriveSave(error);
    return actionErrorSentence(error, "keeper could not update the river map.");
  }
}

/**
 * Place a new drive entry on the map, with what its text says when it is a document, where it is
 * meant to go, and whether it was begun in keeper's own editor: one change for all of it.
 */
export async function placeOnMap(
  client: CoreClient,
  target: { server: string; domain: string },
  entryId: string | null,
  text?: string,
  more: { target?: string; written?: true } = {},
): Promise<{ nodeId: string | null; notice?: string }> {
  if (entryId === null) return { nodeId: null, notice: AFTER_SYNC };
  let nodeId: string | null = null;
  const refused = await graphStep(
    client,
    target,
    { kind: "add_entry", entry_id: entryId, text, ...more },
    (id) => {
      nodeId = id;
    },
  );
  return refused === null
    ? { nodeId }
    : { nodeId, notice: `It is on the drive, but the map does not show it yet: ${refused}` };
}

/**
 * What the document of `nodeId` says of itself, onto its node, after its text became another: `null`
 * once the map holds it, else why not.
 */
export async function describeAnew(
  client: CoreClient,
  domain: DomainVm,
  { nodeId, before }: SavedDocument,
  text: string,
): Promise<string | null> {
  const target = { server: domain.server, domain: domain.domain };
  const edit: GraphEditVm = { kind: "sync_document", node_id: nodeId, before, text };
  const refused = await graphStep(client, target, edit);
  return refused === null ? null : `The map could not take its new details: ${refused}`;
}

/**
 * Save UTF-8 text into an existing drive file entry, then its details onto its node. `madeFrom` is
 * the content that waited on this device when the text was read: the save follows it, and is refused
 * (`files.changed`) where something else was saved there meanwhile.
 */
export async function saveFileText(
  client: CoreClient,
  domain: DomainVm,
  entryId: string,
  text: string,
  document?: SavedDocument,
  madeFrom: string | null = null,
): Promise<SaveFileResult> {
  const target = { server: domain.server, domain: domain.domain };
  const put = {
    target,
    entry: entryId,
    content: utf8ToBase64(text),
    // Typed in keeper's own editor: a note keeps the mark that its text is the person's (D-59).
    written: true,
  };
  const answer: unknown = await (madeFrom === null
    ? client.call("files.put", put)
    : client.call("files.put", { ...put, expected_content: madeFrom }).catch((error: unknown) => {
        // keeper's service from before this window knows no such word.
        const older =
          isCoreError(error) &&
          error.code === "INVALID_ARGUMENT" &&
          /expected_content|does not take/.test(error.message);
        if (older) return client.call("files.put", put);
        throw error;
      }));
  const outcome =
    isRecord(answer) && typeof answer.outcome === "string" ? answer.outcome : "accepted";
  // Refused for now, a save stays on this device and is sent again: it is saved, and what the next one is made from.
  const kept = outcome === "refused" ? stringField(answer, "content_id") : null;
  if ((outcome === "refused" && kept === null) || outcome === "dropped") {
    const detail =
      stringField(answer, "refused") ??
      stringField(answer, "dropped") ??
      "keeper could not save this file.";
    throw new Error(detail);
  }
  if (outcome === "conflict_copy") {
    const conflictName =
      isRecord(answer) && isRecord(answer.conflict) ? stringField(answer.conflict, "name") : null;
    return {
      outcome,
      sentence:
        conflictName !== null
          ? `Saved as a conflict copy (“${conflictName}”) because the file changed elsewhere.`
          : "Saved as a conflict copy because the file changed elsewhere.",
      entryId,
      conflictCopy: true,
    };
  }
  if (outcome === "recreated") {
    const recreatedId =
      isRecord(answer) && isRecord(answer.recreated)
        ? stringField(answer.recreated, "entry_id")
        : null;
    const nextEntryId = recreatedId ?? stringField(answer, "entry_id") ?? entryId;
    // Another entry, so another node: the old one went with the file that was removed.
    const placed =
      document === undefined || nextEntryId === entryId
        ? {}
        : await placeOnMap(client, target, nextEntryId, text);
    return {
      outcome,
      sentence: "Saved (recreated file after it was removed elsewhere).",
      entryId: nextEntryId,
      recreated: true,
      ...placed,
    };
  }
  const sentence =
    outcome === "proposed"
      ? "Saved as a proposal awaiting review."
      : outcome === "queued"
        ? "Saved locally — syncing when online."
        : outcome === "sent"
          ? "Sent — waiting for server confirmation."
          : kept !== null
            ? NOT_TAKEN_YET
            : "Saved.";
  const savedEntryId = stringField(answer, "entry_id") ?? entryId;
  // What the document now says of itself; a proposal says nothing until it is accepted.
  const notice =
    document === undefined || outcome === "proposed"
      ? null
      : await describeAnew(client, domain, document, text);
  const waits = outcome === "queued" || outcome === "sent" || kept !== null;
  const unsent = waits ? stringField(answer, "content_id") : null;
  return {
    outcome,
    sentence,
    entryId: savedEntryId,
    ...(notice === null ? {} : { notice }),
    ...(unsent === null ? {} : { unsent }),
  };
}
