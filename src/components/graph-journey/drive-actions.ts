/**
 * Drive file & folder actions for River Journey and `LeafViewer`. Each is two steps, and is done
 * only when both are: the drive's own (its bytes and manifest, which the search index and the
 * embeddings follow by themselves), then the graph's, which the river map draws and nothing else
 * updates at once:
 * - Save a file: `files.put`, then `sync_document` (title, description, tags, properties, links);
 * - Create a file (`.md` default, guarded against silent overwrite), add files, or create a folder
 *   (stone): `files.put` / `files.mkdir`, then `add_entry` (its node, its place and what the document
 *   says of itself). In a drive with an `inbox` a file waits there, tied to the place it was made on
 *   (graph-modules E04), unless it is put there now; a folder never waits;
 * - Rename: the drive entry, its extension kept, then the node's title;
 * - Make a variant: a copy of the file beside its main one (`files.copy`, no byte sent), then its node,
 *   tied to the main file's (`graph.edit_version`, D-90);
 * - Add a web page or another address: a node alone, which stands for it (D-83, D-93); no drive has a part in it;
 * - Delete: the entry (desktop `keeper_files::organise` deletes a folder with everything in it),
 *   then `archive_tree` (the node and what only it holds).
 * A drive step that landed is never reported as failed: what the map could not take is said as a
 * `notice` beside it.
 *
 * Pure over `CoreClient` and optional `JourneyFilesShell` — imports no Tauri shell command so the
 * web extension chunk stays clean (`check:web-extension`).
 */

import { type CoreClient, isCoreError } from "@/lib/core";
import type {
  DomainVm,
  GraphEditVm,
  GraphRiverNodeVm,
  GraphViewNodeOutput,
} from "@/lib/core/gen/operations";
import { directoryEntry, inboxOf, liesIn } from "@/lib/drive-inbox";
import { logFailure } from "@/lib/failure";
import { isPageName, pageTitle } from "@/lib/keeperbook/page-name";
import { renamedPage } from "@/lib/keeperbook/page-naming";
import { programScheme } from "@/lib/sources/program";
import type { JourneyFilesShell } from "./shell-port";
import { PROPOSED_SENTENCE, verdictOf } from "./use-inspector";

const logDriveAction = logFailure("journey.driveActions");

/** Inline put byte ceiling from `keeper-files` (`3 MiB - 64 KiB`). */
export const INLINE_PUT_MAX_BYTES = 3 * 1024 * 1024 - 64 * 1024;
const MAX_NAME_UTF8_BYTES = 255;

/** Resolved drive coordinates for a graph node backed by a drive file or folder. */
export interface NodeDriveTarget {
  kind: "file" | "dir";
  entryId: string;
  drive: string;
  /** Drive-relative path (`""` for the drive root). */
  path: string;
  name: string;
  isRoot: boolean;
}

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
}

/** The document a save is of: its node, and the text the drive held before it. */
export interface SavedDocument {
  nodeId: string;
  before: string;
}

/** Where something new goes. */
export interface Placing {
  /** Straight into the place, whether or not the drive has an inbox (E04-REQ-03). */
  now?: boolean;
}

/** A file picked to be added: its name and its bytes. */
export type PickedFile = Pick<File, "name" | "arrayBuffer">;

export interface CreatedItem {
  kind: "file" | "folder";
  name: string;
  entryId: string | null;
  nodeId: string | null;
  path: string | null;
  proposed?: boolean;
  /** Why the map does not show it yet, though the drive has it. */
  notice?: string;
}

export interface RenamedItem {
  /** The name on the drive (`plan.md`), or the node's title where no drive backs it. */
  name: string;
  /** The name on the map (`plan`). */
  title: string;
  proposed?: boolean;
  /** What the map did not take of a rename the drive did. */
  notice?: string;
}

export interface DeleteNodePlan {
  question: string;
  detail: string;
  refusal: string | null;
  driveTarget: NodeDriveTarget | null;
}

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

/** Encode a UTF-8 string into standard padded base64. */
export const utf8ToBase64 = (text: string): string => toBase64(new TextEncoder().encode(text));

/** Standard padded base64, without overflowing the call stack. */
function toBase64(bytes: Uint8Array): string {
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

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function stringField(record: unknown, key: string): string | null {
  if (!isRecord(record)) return null;
  const v = record[key];
  return typeof v === "string" && v.trim() !== "" ? v : null;
}

function readListedTarget(raw: unknown): NodeDriveTarget | null {
  if (!isRecord(raw)) return null;
  const id = typeof raw.id === "string" ? raw.id : null;
  const drive = typeof raw.drive === "string" ? raw.drive : null;
  const name = typeof raw.name === "string" ? raw.name : null;
  const path = typeof raw.path === "string" ? raw.path : null;
  const kind = raw.kind === "dir" ? "dir" : raw.kind === "file" ? "file" : null;
  const parentId = typeof raw.parent_id === "string" ? raw.parent_id : null;
  if (id === null || drive === null || name === null || path === null || kind === null) {
    return null;
  }
  return {
    kind,
    entryId: id,
    drive,
    path,
    name,
    isRoot: path === "" || (parentId !== null && parentId === id),
  };
}

/** Validate a single file or folder name before sending it to the drive. */
export function normalizeSingleName(raw: string, defaultExt?: string): string {
  const trimmed = raw.trim();
  if (trimmed === "") throw new Error("Enter a name.");
  if (
    trimmed === "." ||
    trimmed === ".." ||
    trimmed.includes("/") ||
    trimmed.includes("\\") ||
    trimmed.includes("\0") ||
    trimmed.includes("\uFFFD")
  ) {
    throw new Error("A name cannot contain slashes, NUL characters, or be '.' or '..'.");
  }
  const finalName = defaultExt && !trimmed.includes(".") ? `${trimmed}.${defaultExt}` : trimmed;
  if (new TextEncoder().encode(finalName).byteLength > MAX_NAME_UTF8_BYTES) {
    throw new Error("This name is too long (maximum 255 bytes).");
  }
  return finalName;
}

function joinDrivePath(parentPath: string, name: string): string {
  const cleanParent = parentPath.replace(/^\/+|\/+$/g, "");
  return cleanParent === "" ? name : `${cleanParent}/${name}`;
}

function siblingDrivePath(currentPath: string, newName: string): string {
  const clean = currentPath.replace(/^\/+|\/+$/g, "");
  const slash = clean.lastIndexOf("/");
  return slash < 0 ? newName : `${clean.slice(0, slash)}/${newName}`;
}

function isProtectedRootView(view: GraphViewNodeOutput): boolean {
  return view.parent == null && view.node.kind === "Collection";
}

function readListedEntries(listed: unknown): NodeDriveTarget[] {
  if (!isRecord(listed) || !Array.isArray(listed.entries)) return [];
  const out: NodeDriveTarget[] = [];
  for (const entry of listed.entries) {
    const parsed = readListedTarget(entry);
    if (parsed !== null) out.push(parsed);
  }
  return out;
}

/**
 * Locate a file entry's `{ drive, path, name }` via metadata-only `files.ls` on its parent folder
 * (never calling `files.get`, so renaming or deleting an uncached large file downloads zero bytes).
 */
async function resolveFileTargetWithoutDownload(
  client: CoreClient,
  target: { server: string; domain: string },
  view: GraphViewNodeOutput,
  fileEntryId: string,
): Promise<NodeDriveTarget | null> {
  // 1. Check the parent collection's `okf:directory` via `files.ls`.
  if (view.parent != null) {
    try {
      const parentView = await client.call("graph.view_node", { target, node: view.parent.id });
      const parentDirId = directoryEntry(parentView);
      if (parentDirId !== null) {
        const listed = await client.call("files.ls", { target, entry: parentDirId });
        const found = readListedEntries(listed).find((e) => e.entryId === fileEntryId);
        if (found !== undefined) return found;
      }
    } catch (error: unknown) {
      logDriveAction(error);
    }
  }

  // 2. Check drive roots via metadata-only `files.ls` (covers top-level files whose parent is root).
  try {
    const drivesAns = await client.call("files.drives", { target });
    for (const d of drivesAns.drives) {
      if (!isRecord(d) || typeof d.root_id !== "string") continue;
      const listed = await client.call("files.ls", { target, entry: d.root_id });
      const found = readListedEntries(listed).find((e) => e.entryId === fileEntryId);
      if (found !== undefined) return found;
    }
  } catch (error: unknown) {
    logDriveAction(error);
  }

  return null;
}

/** Assert a `graph.edit` answer was accepted or proposed, throwing the refusal sentence otherwise. */
function assertGraphEditAccepted(
  answer: unknown,
  fallback: string,
): { createdNode: string | null } {
  const verdict = verdictOf(answer);
  if (verdict.kind === "refused") {
    throw new Error(verdict.sentence || fallback);
  }
  const createdNode =
    isRecord(answer) && typeof answer.created_node === "string" ? answer.created_node : null;
  return { createdNode };
}

/**
 * The graph's half of an action whose drive half landed: `null` once the map holds it, else why not.
 * An edit of something the graph says already is no refusal.
 */
async function graphStep(
  client: CoreClient,
  target: { server: string; domain: string },
  edit: GraphEditVm,
  onNode?: (id: string) => void,
): Promise<string | null> {
  return graphAnswer(client.call("graph.edit", { target, edit }), onNode);
}

/** What became of an edit of the graph, as {@link graphStep} says it. */
async function graphAnswer(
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
    logDriveAction(error);
    return actionErrorSentence(error, "keeper could not update the river map.");
  }
}

/** Why an item put on the drive while offline is not on the map: its entry is not made yet. */
const AFTER_SYNC =
  "Saved on this device. It goes to the drive when you are back online, and onto the map with the drive's next import.";

/**
 * The name the map shows for an entry, as the drive's import writes it: a document's without `.md`, a
 * folder's without its order number (`10-notes` is `notes`), any other file's as it is.
 */
function mapTitle(name: string, isDir: boolean): string {
  if (!isDir && isPageName(name)) return pageTitle(name);
  if (isDir) return /^\d{1,3}-(.*\S.*)$/.exec(name)?.[1] ?? name;
  const stem = /^(.+)\.md$/i.exec(name)?.[1];
  // A document with no title of its own is its name, dashes and underscores read as spaces.
  return stem?.replace(/[-_]/g, " ").trim() || name;
}

/** The extension of `name` (`.md`), or `null`: a dot file, a spaced or a long tail has none. */
function extensionOf(name: string): string | null {
  return /^.+(\.[A-Za-z0-9]{1,10})$/.exec(name)?.[1] ?? null;
}

/**
 * `typed` with the extension `current` has, unless one was typed: renaming a document to `test` never
 * makes it a file keeper cannot read. A page of Keeperbook stays a page whatever was typed.
 */
export function withKeptExtension(typed: string, current: string): string {
  const page = renamedPage(typed, current);
  if (page !== null) return page;
  const kept = extensionOf(current);
  return kept === null || extensionOf(typed) !== null ? typed : `${typed}${kept}`;
}

/** The drive's own name of what `nodeId` stands for (`plan.md`, not its title), or `null`. */
export async function driveNameOf(
  client: CoreClient,
  domain: DomainVm,
  nodeId: string,
): Promise<string | null> {
  const { driveTarget } = await resolveNodeDriveTarget(client, domain, nodeId);
  return driveTarget?.name ?? null;
}

/**
 * Resolve a graph node (file or collection/stone) to its backing drive coordinates, or `null` if
 * the node is a pure graph node without a drive entry.
 */
export async function resolveNodeDriveTarget(
  client: CoreClient,
  domain: DomainVm,
  nodeId: string,
  allowDriveRootFallback = false,
): Promise<{ view: GraphViewNodeOutput; driveTarget: NodeDriveTarget | null }> {
  const target = { server: domain.server, domain: domain.domain };
  const view = await client.call("graph.view_node", { target, node: nodeId });

  const fileEntryId = view.locator?.entry_id ?? null;
  if (fileEntryId !== null && fileEntryId !== "") {
    const found = await resolveFileTargetWithoutDownload(client, target, view, fileEntryId);
    if (found !== null) return { view, driveTarget: found };
    throw new Error("keeper could not locate this file on the drive.");
  }

  const dirEntryId = directoryEntry(view);
  if (dirEntryId !== null) {
    // Do NOT swallow errors here: a folder backed by a drive directory must not silently fall back
    // to the drive root or pure-graph mode when `files.ls` fails.
    const listed = await client.call("files.ls", { target, entry: dirEntryId });
    const parsed = "folder" in listed ? readListedTarget(listed.folder) : null;
    if (parsed !== null) return { view, driveTarget: parsed };
    throw new Error("keeper could not read this folder on the drive.");
  }

  // Only fall back to the drive root when creating inside the domain's single root collection.
  if (allowDriveRootFallback && isProtectedRootView(view)) {
    try {
      const drivesAns = await client.call("files.drives", { target });
      const valid = drivesAns.drives.filter(
        (d): d is Record<string, unknown> =>
          isRecord(d) && typeof d.name === "string" && typeof d.root_id === "string",
      );
      if (valid.length === 1) {
        const only = valid[0];
        return {
          view,
          driveTarget: {
            kind: "dir",
            entryId: String(only.root_id),
            drive: String(only.name),
            path: "",
            name: String(only.name),
            isRoot: true,
          },
        };
      }
    } catch (error: unknown) {
      logDriveAction(error);
    }
  }

  return { view, driveTarget: null };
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

/** Save UTF-8 text into an existing drive file entry, then its details onto its node. */
export async function saveFileText(
  client: CoreClient,
  domain: DomainVm,
  entryId: string,
  text: string,
  document?: SavedDocument,
): Promise<SaveFileResult> {
  const target = { server: domain.server, domain: domain.domain };
  const answer: unknown = await client.call("files.put", {
    target,
    entry: entryId,
    content: utf8ToBase64(text),
    // Typed in keeper's own editor: a note keeps the mark that its text is the person's (D-59).
    written: true,
  });
  const outcome =
    isRecord(answer) && typeof answer.outcome === "string" ? answer.outcome : "accepted";
  if (outcome === "refused" || outcome === "dropped") {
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
          : "Saved.";
  const savedEntryId = stringField(answer, "entry_id") ?? entryId;
  // What the document now says of itself; a proposal says nothing until it is accepted.
  const notice =
    document === undefined || outcome === "proposed"
      ? null
      : await describeAnew(client, domain, document, text);
  return notice === null
    ? { outcome, sentence, entryId: savedEntryId }
    : { outcome, sentence, entryId: savedEntryId, notice };
}

/**
 * Place a new drive entry on the map, with what its text says when it is a document, where it is
 * meant to go, and whether it was begun in keeper's own editor: one change for all of it.
 */
async function placeOnMap(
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

/** Where a new file is written, and the place it is meant for when that is another. */
interface Destination {
  folder: Pick<NodeDriveTarget, "entryId" | "drive" | "path">;
  /** The node of the place the person stood on, while it waits for it. */
  meantFor: string | null;
  waits: boolean;
}

/**
 * Where something new made on `placeId` goes: `inbox/new` of its drive, meant for the place, or the
 * place's own folder when it is to go there now or the drive has no inbox. `null` for a collection no
 * folder is behind, in a drive without one.
 *
 * A drive's top, the domain's own collection and the inbox itself are no place to be meant for.
 */
export async function destinationOf(
  client: CoreClient,
  domain: DomainVm,
  placeId: string,
  { now = false }: Placing = {},
): Promise<Destination | null> {
  const { view, driveTarget } = await resolveNodeDriveTarget(client, domain, placeId, true);
  const place = driveTarget?.kind === "dir" && driveTarget.drive !== "" ? driveTarget : null;
  const inbox = now
    ? null
    : // A drive that cannot say whether it has one is as it always was.
      await inboxOf(client, domain, place?.drive ?? null).catch((error: unknown) => {
        logDriveAction(error);
        return null;
      });
  if (inbox === null) {
    return place === null ? null : { folder: place, meantFor: null, waits: false };
  }
  const none =
    isProtectedRootView(view) || place?.isRoot === true || (place && liesIn(inbox, place.path));
  return { folder: inbox.lists.new, meantFor: none ? null : placeId, waits: true };
}

/** Put `bytes` on the drive as `name` in `folder`, never over a file that is there. */
async function putNew(
  client: CoreClient,
  target: { server: string; domain: string },
  { folder, waits }: Destination,
  name: string,
  bytes: Uint8Array,
): Promise<{ made: CreatedItem; outcome: string }> {
  const listed = await client.call("files.ls", { target, entry: folder.entryId });
  // As the drive compares names: one written in another Unicode form is the same.
  const fold = (one: string) => one.normalize("NFC").toLowerCase();
  const folded = fold(name);
  const collision = readListedEntries(listed).find((e) => fold(e.name) === folded);
  if (collision !== undefined) {
    throw new Error(
      waits
        ? `“${collision.name}” already waits in the inbox. Give this one another name.`
        : `“${collision.name}” already exists in this folder.`,
    );
  }
  const path = joinDrivePath(folder.path, name);
  const answer: unknown = await client.call("files.put", {
    target,
    drive: folder.drive,
    path,
    content: toBase64(bytes),
  });
  const outcome =
    isRecord(answer) && typeof answer.outcome === "string" ? answer.outcome : "accepted";
  if (outcome === "refused" || outcome === "dropped") {
    throw new Error(
      stringField(answer, "refused") ??
        stringField(answer, "dropped") ??
        "keeper could not create this file on the drive.",
    );
  }
  const entryId = stringField(answer, "entry_id");
  const proposed = outcome === "proposed";
  return { made: { kind: "file", name, entryId, nodeId: null, path, proposed }, outcome };
}

/**
 * Begin a new file on the place `placeId` (`.md` when no extension is typed): a note of keeper's own
 * editor. It waits in the drive's inbox with the place it is meant for, or goes there at once
 * ({@link destinationOf}); an existing file is never overwritten. In a collection no folder is behind
 * it is a graph `Resource` alone.
 */
export async function createDriveFile(
  client: CoreClient,
  domain: DomainVm,
  placeId: string,
  rawName: string,
  placing: Placing = {},
): Promise<CreatedItem> {
  const fileName = normalizeSingleName(rawName, "md");
  const target = { server: domain.server, domain: domain.domain };
  const to = await destinationOf(client, domain, placeId, placing);
  if (to !== null) {
    const stem = fileName.replace(/\.[^.]+$/, "");
    const body = fileName.toLowerCase().endsWith(".md") ? `# ${stem}\n\n` : "";
    const bytes = new TextEncoder().encode(body);
    const { made, outcome } = await putNew(client, target, to, fileName, bytes);
    if (made.proposed) return made;
    // Another file took the name first, or it came back from a delete: not the note begun here.
    const begun = outcome !== "conflict_copy" && outcome !== "recreated";
    const placed = await placeOnMap(client, target, made.entryId, body, {
      ...(to.meantFor === null ? {} : { target: to.meantFor }),
      ...(begun ? { written: true } : {}),
    });
    return { ...made, ...placedFor(placed, to.meantFor) };
  }

  // Pure graph collection fallback (no backing drive directory).
  const created = await client.call("graph.edit", {
    target,
    edit: {
      kind: "connect",
      node_id: placeId,
      relation: "contains",
      outgoing: true,
      target: { kind: "new", node_kind: "Resource", title: fileName },
    },
  });
  const { createdNode } = assertGraphEditAccepted(created, "keeper could not create this file.");
  return {
    kind: "file",
    name: fileName,
    entryId: null,
    nodeId: createdNode,
    path: null,
  };
}

/** `placed`, saying too that the place it was made on is not kept where the map did not take it. */
function placedFor<P extends { notice?: string }>(placed: P, meantFor: string | null): P {
  if (meantFor === null || placed.notice === undefined) return placed;
  return { ...placed, notice: `${placed.notice} In the inbox it stands without its place then.` };
}

/** What a variant is made from, and the name its main file has: what the person is asked with. */
export interface VariantPlan {
  /** The file copied. */
  copied: NodeDriveTarget;
  /** The main file it will stand beside: the copied one, unless that is a variant itself. */
  main: NodeDriveTarget;
}

/** The files a variant of `nodeId` is made of. Which one is the main file, its node says. */
export async function planVariant(
  client: CoreClient,
  domain: DomainVm,
  nodeId: string,
): Promise<VariantPlan> {
  const { view, driveTarget: copied } = await resolveNodeDriveTarget(client, domain, nodeId);
  if (copied === null || copied.kind !== "file") throw new Error("Only a file has variants.");
  if (view.variant_of == null) return { copied, main: copied };
  const { driveTarget: main } = await resolveNodeDriveTarget(client, domain, view.variant_of.id);
  return { copied, main: main ?? copied };
}

/**
 * Make a variant of the file `nodeId` stands for (D-90): a file `rawName` with the same content beside the
 * main file, and its node tied to the main file's. The drive copies what it holds, so nothing is sent and
 * no size is too large. A variant of a variant is tied to the main file: Rust finds it (`version_edits.rs`).
 */
export async function makeVariant(
  client: CoreClient,
  domain: DomainVm,
  nodeId: string,
  rawName: string,
): Promise<CreatedItem> {
  const target = { server: domain.server, domain: domain.domain };
  const { copied, main } = await planVariant(client, domain, nodeId);
  const name = normalizeSingleName(withKeptExtension(rawName.trim(), copied.name));
  const made = await client.call("files.copy", {
    target,
    entry: copied.entryId,
    beside: main.entryId,
    name,
  });
  if (made.outcome === "taken") {
    throw new Error(`“${name}” already exists in this folder. Give the variant another name.`);
  }
  if (made.outcome === "unsent" || made.entry_id == null) {
    throw new Error(
      `This device has changes of “${copied.name}” that were not sent yet, so no variant was made. Try again once they are sent.`,
    );
  }
  let node: string | null = null;
  const refused = await graphAnswer(
    client.call("graph.edit_version", {
      target,
      edit: { kind: "variant", entry_id: made.entry_id, of: nodeId },
    }),
    (id) => {
      node = id;
    },
  );
  return {
    kind: "file",
    name,
    entryId: made.entry_id,
    nodeId: node,
    path: made.path ?? null,
    ...(refused === null
      ? {}
      : {
          notice: `The copy is on the drive, but it is not tied to “${main.name}” as its variant: ${refused}`,
        }),
  };
}

/** An address put on a place, and what the person is told of it. */
export interface AddedPage {
  /** The node that stands for it: made now, or standing there before. A proposal has none yet. */
  nodeId: string | null;
  /** The place had this address already: nothing was made. */
  stood: boolean;
  /** It is the address of a place in a program, and no web page's. */
  program: boolean;
  sentence: string;
}

/**
 * Add the web page, or the place in a program, at `address` to the place `placeId` (D-83, D-93): one node,
 * which the place holds. What an address may be, whether the drive takes it and whether the place has it
 * already, is Rust's to say (`source_edits.rs`). What is behind it is not asked for anything.
 */
export async function addWebPage(
  client: CoreClient,
  domain: DomainVm,
  placeId: string,
  address: string,
  title: string,
): Promise<AddedPage> {
  const answer: unknown = await client.call("graph.edit", {
    target: { server: domain.server, domain: domain.domain },
    edit: {
      kind: "connect",
      node_id: placeId,
      relation: "contains",
      outgoing: true,
      target: { kind: "new", node_kind: "Resource", title, address },
    },
  });
  const nodeId = stringField(answer, "created_node");
  const sentence = stringField(answer, "sentence") ?? "";
  const program = programScheme(address) !== null;
  if (isRecord(answer) && answer.ok === true && answer.kept === false) {
    return { nodeId, stood: true, program, sentence };
  }
  const verdict = verdictOf(answer);
  if (verdict.kind === "refused") {
    throw new Error(verdict.sentence || "keeper could not add this address.");
  }
  if (verdict.kind === "proposed") {
    return { nodeId: null, stood: false, program, sentence: `${PROPOSED_SENTENCE}.` };
  }
  return { nodeId, stood: false, program, sentence };
}

/** The files added, and those that were not, each with why. */
export interface AddedFiles {
  items: CreatedItem[];
  refused: { name: string; why: string }[];
}

/**
 * Add `files` on the place `placeId`, each an item of its own that goes where a new note would. Their
 * text is nobody's of keeper's own editor, so none is marked as the person's writing (E04-REQ-01).
 */
export async function addDriveFiles(
  client: CoreClient,
  domain: DomainVm,
  placeId: string,
  files: readonly PickedFile[],
  placing: Placing = {},
): Promise<AddedFiles> {
  const target = { server: domain.server, domain: domain.domain };
  const to = await destinationOf(client, domain, placeId, placing);
  if (to === null) throw new Error("This collection has no folder on a drive to put files in.");
  const added: AddedFiles = { items: [], refused: [] };
  // One after another: two of one name are told apart by the drive.
  for (const file of files) {
    try {
      const name = normalizeSingleName(file.name);
      const bytes = new Uint8Array(await file.arrayBuffer());
      const { made } = await putNew(client, target, to, name, bytes);
      const meant = to.meantFor === null ? {} : { target: to.meantFor };
      if (made.proposed) {
        added.items.push(made);
        continue;
      }
      const placed = await placeOnMap(client, target, made.entryId, undefined, meant);
      added.items.push({ ...made, ...placedFor(placed, to.meantFor) });
    } catch (error: unknown) {
      logDriveAction(error);
      const why = actionErrorSentence(error, "keeper could not add this file.");
      added.refused.push({ name: file.name, why });
    }
  }
  return added;
}

/**
 * Create a new folder (stone / collection) inside `parentNodeId`.
 * Makes it on the drive (`files.mkdir`) and places it on the map, empty as it is; a graph
 * `Collection` when no drive backs the parent.
 */
export async function createDriveFolder(
  client: CoreClient,
  domain: DomainVm,
  parentNodeId: string,
  rawName: string,
): Promise<CreatedItem> {
  const folderName = normalizeSingleName(rawName);
  const target = { server: domain.server, domain: domain.domain };
  const { driveTarget } = await resolveNodeDriveTarget(client, domain, parentNodeId, true);

  if (driveTarget !== null && driveTarget.kind === "dir" && driveTarget.drive !== "") {
    const childPath = joinDrivePath(driveTarget.path, folderName);
    const made = await client.call("files.mkdir", {
      target,
      drive: driveTarget.drive,
      path: childPath,
    });
    if (made.outcome === "already_exists") {
      throw new Error(`A folder named “${folderName}” already exists here.`);
    }
    if (made.outcome === "refused" || made.outcome === "dropped") {
      throw new Error("keeper could not create this folder on the drive.");
    }
    return {
      kind: "folder",
      name: folderName,
      entryId: made.id,
      path: made.path,
      ...(await placeOnMap(client, target, made.id)),
    };
  }

  // Pure graph collection fallback.
  const created = await client.call("graph.edit", {
    target,
    edit: {
      kind: "connect",
      node_id: parentNodeId,
      relation: "contains",
      outgoing: true,
      target: { kind: "new", node_kind: "Collection", title: folderName },
    },
  });
  const { createdNode } = assertGraphEditAccepted(created, "keeper could not create this folder.");
  return {
    kind: "folder",
    name: folderName,
    entryId: null,
    nodeId: createdNode,
    path: null,
  };
}

/**
 * Rename a file or folder (stone): the drive entry when drive-backed (`shell.rename` or
 * `files.move`), a file keeping its extension unless a new one is typed, then the node's title
 * (never while the drive rename is only proposed). The node, its tags and its links stay.
 */
export async function renameJourneyNode(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  rawName: string,
  shell?: JourneyFilesShell,
): Promise<RenamedItem> {
  // What stands for something outside keeper has a title and no name of a file: any text will do.
  const typed =
    node.source !== undefined && rawName.trim() !== ""
      ? rawName.trim()
      : normalizeSingleName(rawName);
  const target = { server: domain.server, domain: domain.domain };
  const { view, driveTarget } = await resolveNodeDriveTarget(client, domain, node.id, false);

  if (isProtectedRootView(view) || driveTarget?.isRoot === true) {
    throw new Error("A drive's top folder cannot be renamed here.");
  }
  const isDir = driveTarget?.kind === "dir";
  const newName =
    driveTarget?.kind === "file"
      ? normalizeSingleName(withKeptExtension(typed, driveTarget.name))
      : typed;

  // The name it has already: nothing to do, and the title it shows may be the document's own.
  if (driveTarget !== null && newName === driveTarget.name) {
    return { name: newName, title: view.node.title };
  }

  let proposed = false;
  if (driveTarget !== null) {
    if (driveTarget.drive === "" || driveTarget.path === "") {
      throw new Error("keeper could not determine this item's path on the drive.");
    }
    if (shell !== undefined) {
      await shell.rename(domain.domain, driveTarget.drive, driveTarget.path, newName);
    } else {
      const moved: unknown = await client.call("files.move", {
        target,
        entry: driveTarget.entryId,
        to_drive: driveTarget.drive,
        to: siblingDrivePath(driveTarget.path, newName),
      });
      const outcome =
        isRecord(moved) && typeof moved.outcome === "string" ? moved.outcome : "accepted";
      if (outcome === "refused" || outcome === "dropped") {
        throw new Error(
          stringField(moved, "refused") ?? "keeper could not rename this item on the drive.",
        );
      }
      if (outcome === "proposed") proposed = true;
    }
  }

  const title = driveTarget === null ? newName : mapTitle(newName, isDir);
  if (proposed || title === view.node.title) return { name: newName, title, proposed };
  const refused = await graphStep(client, target, {
    kind: "set_title",
    node_id: node.id,
    title,
  });
  if (refused === null) return { name: newName, title, proposed };
  // A pure graph node has no drive half that landed: its refusal is the whole answer.
  if (driveTarget === null) throw new Error(refused);
  return {
    name: newName,
    title,
    proposed,
    notice: `Renamed on the drive, but the map still shows the old name: ${refused}`,
  };
}

/** Build a confirmation plan before deleting a file or folder (stone). */
export async function planDeleteJourneyNode(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  shell?: JourneyFilesShell,
): Promise<DeleteNodePlan> {
  const target = { server: domain.server, domain: domain.domain };
  const { view, driveTarget } = await resolveNodeDriveTarget(client, domain, node.id, false);

  if (isProtectedRootView(view) || driveTarget?.isRoot === true) {
    return {
      question: `Delete “${node.title}”?`,
      detail: "",
      refusal: "A drive's top folder cannot be deleted from the river map.",
      driveTarget,
    };
  }

  // A variant is no link that breaks: it is a file of its own from then on (D-90).
  const varied = view.variants?.length ?? 0;
  const links = Math.max(0, view.incoming_total - varied);
  const left =
    varied === 0
      ? ""
      : varied === 1
        ? " Its variant stays, as a file of its own."
        : ` Its ${varied} variants stay, each as a file of its own.`;
  const linked =
    links === 0
      ? ""
      : ` ${links === 1 ? "One other item links" : `${links} other items link`} to it: the ${links === 1 ? "link" : "links"} will lead nowhere.`;

  if (driveTarget !== null) {
    if (shell !== undefined && driveTarget.drive !== "" && driveTarget.path !== "") {
      try {
        const plan = await shell.deletePlan(domain.domain, driveTarget.drive, driveTarget.path);
        return {
          question: plan.question,
          detail: `${plan.detail}${linked}${left}`.trim(),
          refusal: plan.refusal ?? null,
          driveTarget,
        };
      } catch (error: unknown) {
        logDriveAction(error);
      }
    }
    const isDir = driveTarget.kind === "dir" || node.kind === "Collection";
    if (isDir) {
      // Without desktop recursive delete, check if the folder has children (`files.delete` refuses non-empty).
      try {
        const listed = await client.call("files.ls", { target, entry: driveTarget.entryId });
        const children = readListedEntries(listed);
        if (children.length > 0) {
          return {
            question: `Delete the folder “${driveTarget.name}”?`,
            detail: "",
            refusal: "This folder is not empty. Empty it first or delete it from the desktop app.",
            driveTarget,
          };
        }
      } catch (error: unknown) {
        logDriveAction(error);
      }
      return {
        question: `Delete the empty folder “${driveTarget.name}”?`,
        detail: "It will be removed from the drive on every device that holds it.",
        refusal: null,
        driveTarget,
      };
    }
    return {
      question: `Delete “${driveTarget.name}”?`,
      detail: `It will be removed from the drive on every device that holds it.${linked}${left}`,
      refusal: null,
      driveTarget,
    };
  }

  const isCollection = node.kind === "Collection";
  return {
    question: isCollection ? `Remove the collection “${node.title}”?` : `Remove “${node.title}”?`,
    detail: `It will be archived from the river map.${linked}`,
    refusal: null,
    driveTarget: null,
  };
}

/**
 * Delete a file or folder (stone) after confirmation: removes the drive entry (using desktop
 * recursive subtree delete when available, else `files.delete`) and takes its node, with everything
 * only a deleted folder held, off the map (unless the drive delete was only proposed).
 */
export async function deleteJourneyNode(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  plan: DeleteNodePlan,
  shell?: JourneyFilesShell,
): Promise<{ proposed?: boolean; notice?: string }> {
  if (plan.refusal !== null) throw new Error(plan.refusal);
  const target = { server: domain.server, domain: domain.domain };
  const { driveTarget } = plan;

  if (driveTarget !== null) {
    let proposed = false;
    if (shell !== undefined && driveTarget.drive !== "" && driveTarget.path !== "") {
      await shell.delete(domain.domain, driveTarget.drive, driveTarget.path);
    } else {
      const deleted: unknown = await client.call("files.delete", {
        target,
        entry: driveTarget.entryId,
      });
      const outcome =
        isRecord(deleted) && typeof deleted.outcome === "string" ? deleted.outcome : "accepted";
      if (outcome === "refused" || outcome === "dropped") {
        throw new Error(
          stringField(deleted, "refused") ?? "keeper could not delete this item from the drive.",
        );
      }
      if (outcome === "proposed") proposed = true;
    }
    if (proposed) return { proposed };
    // The node, and for a folder everything only it holds: nothing of it stays on the map.
    const refused = await graphStep(client, target, { kind: "archive_tree", node_id: node.id });
    if (refused !== null) {
      return {
        proposed,
        notice: `Deleted from the drive, but the map still shows it: ${refused}`,
      };
    }
    return { proposed };
  }

  const edited = await client.call("graph.edit", {
    target,
    edit: { kind: "archive_node", node_id: node.id },
  });
  assertGraphEditAccepted(edited, "keeper could not archive this item.");
  return {};
}
