/**
 * Drive file & folder actions for River Journey and `LeafViewer`:
 * - Save edited text / Markdown files via `files.put` (`CoreClient`);
 * - Create new files (`.md` default, guarded against silent overwrite) and folders (stones);
 * - Rename files and folders (syncing both the drive entry and its graph node title);
 * - Plan and confirm deletion of files and folders (using desktop `keeper_files::organise` when
 *   present so non-empty folders delete cleanly with Rust's confirmation plan, or `files.delete` +
 *   `graph.edit` `archive_node` over `CoreClient`).
 *
 * Pure over `CoreClient` and optional `JourneyFilesShell` — imports no Tauri shell command so the
 * web extension chunk stays clean (`check:web-extension`).
 */
import { type CoreClient, isCoreError } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { JourneyFilesShell } from "./shell-port";
import { verdictOf } from "./use-inspector";

const logDriveAction = logFailure("journey.driveActions");

/** Inline put byte ceiling from `keeper-files` (`3 MiB - 64 KiB`). */
export const INLINE_PUT_MAX_BYTES = 3 * 1024 * 1024 - 64 * 1024;
const MAX_NAME_UTF8_BYTES = 255;

const DIRECTORY_KEY = "okf:directory";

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
}

export interface CreatedItem {
  kind: "file" | "folder";
  name: string;
  entryId: string | null;
  nodeId: string | null;
  path: string | null;
  proposed?: boolean;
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

/** Encode a UTF-8 string into standard padded base64 without overflowing the call stack. */
export function utf8ToBase64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  if (bytes.byteLength > INLINE_PUT_MAX_BYTES) {
    throw new Error("This file is too large to save inline (maximum 2.9 MiB).");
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

/** Parse the entry id out of an `okf:directory` value like `"files:tgdrive/<entry_id>"`. */
export function extractEntryIdFromDirRef(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed.startsWith("files:")) return null;
  const slash = trimmed.lastIndexOf("/");
  if (slash < 0) return null;
  const id = trimmed.slice(slash + 1).trim();
  return id === "" ? null : id;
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

function directoryEntryIdOf(view: GraphViewNodeOutput): string | null {
  for (const prop of view.properties) {
    if (prop.key === DIRECTORY_KEY) {
      const fromVal = extractEntryIdFromDirRef(prop.value);
      if (fromVal !== null) return fromVal;
      const fromDisplay = extractEntryIdFromDirRef(prop.display);
      if (fromDisplay !== null) return fromDisplay;
    }
  }
  return null;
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
      const parentDirId = directoryEntryIdOf(parentView);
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

  const dirEntryId = directoryEntryIdOf(view);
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

/** Save UTF-8 text into an existing drive file entry via `files.put`. */
export async function saveFileText(
  client: CoreClient,
  domain: DomainVm,
  entryId: string,
  text: string,
): Promise<SaveFileResult> {
  const target = { server: domain.server, domain: domain.domain };
  const answer: unknown = await client.call("files.put", {
    target,
    entry: entryId,
    content: utf8ToBase64(text),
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
    return {
      outcome,
      sentence: "Saved (recreated file after it was removed elsewhere).",
      entryId: nextEntryId,
      recreated: true,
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
  return { outcome, sentence, entryId: savedEntryId };
}

/**
 * Create a new file (defaulting to `.md` when no extension is typed) inside `parentNodeId`.
 * Checks existing entries first so an existing file is never silently overwritten, writes to the
 * drive via `files.put` (the server indexes the drive entry into the graph automatically), or
 * creates a graph `Resource` node when no drive backs the collection.
 */
export async function createDriveFile(
  client: CoreClient,
  domain: DomainVm,
  parentNodeId: string,
  rawName: string,
  initialContent?: string,
): Promise<CreatedItem> {
  const fileName = normalizeSingleName(rawName, "md");
  const target = { server: domain.server, domain: domain.domain };
  const { driveTarget } = await resolveNodeDriveTarget(client, domain, parentNodeId, true);

  if (driveTarget !== null && driveTarget.kind === "dir" && driveTarget.drive !== "") {
    // Guard against silent overwrite: refuse if a child with the same case-folded name exists.
    const listed = await client.call("files.ls", { target, entry: driveTarget.entryId });
    const folded = fileName.toLowerCase();
    const collision = readListedEntries(listed).find((e) => e.name.toLowerCase() === folded);
    if (collision !== undefined) {
      throw new Error(`“${collision.name}” already exists in this folder.`);
    }

    const childPath = joinDrivePath(driveTarget.path, fileName);
    const stem = fileName.replace(/\.[^.]+$/, "");
    const body = initialContent ?? (fileName.toLowerCase().endsWith(".md") ? `# ${stem}\n\n` : "");
    const answer: unknown = await client.call("files.put", {
      target,
      drive: driveTarget.drive,
      path: childPath,
      content: utf8ToBase64(body),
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
    return {
      kind: "file",
      name: fileName,
      entryId,
      nodeId: null,
      path: childPath,
      proposed: outcome === "proposed",
    };
  }

  // Pure graph collection fallback (no backing drive directory).
  const created = await client.call("graph.edit", {
    target,
    edit: {
      kind: "connect",
      node_id: parentNodeId,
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

/**
 * Create a new folder (stone / collection) inside `parentNodeId`.
 * Uses `shell.makeFolder` on desktop (or `files.mkdir` over `CoreClient`), letting the server
 * index the new directory into the graph; falls back to a graph `Collection` when no drive backs
 * the parent.
 */
export async function createDriveFolder(
  client: CoreClient,
  domain: DomainVm,
  parentNodeId: string,
  rawName: string,
  shell?: JourneyFilesShell,
): Promise<CreatedItem> {
  const folderName = normalizeSingleName(rawName);
  const target = { server: domain.server, domain: domain.domain };
  const { driveTarget } = await resolveNodeDriveTarget(client, domain, parentNodeId, true);

  if (driveTarget !== null && driveTarget.kind === "dir" && driveTarget.drive !== "") {
    const childPath = joinDrivePath(driveTarget.path, folderName);
    let entryId: string | null = null;
    let finalPath = childPath;
    if (shell !== undefined) {
      finalPath = await shell.makeFolder(
        domain.domain,
        driveTarget.drive,
        driveTarget.path,
        folderName,
      );
      try {
        const listed = await client.call("files.ls", {
          target,
          drive: driveTarget.drive,
          path: finalPath,
        });
        entryId = "folder" in listed ? (readListedTarget(listed.folder)?.entryId ?? null) : null;
      } catch (error: unknown) {
        logDriveAction(error);
      }
    } else {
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
      entryId = made.id;
      finalPath = made.path;
    }

    return { kind: "folder", name: folderName, entryId, nodeId: null, path: finalPath };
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
 * Rename a file or folder (stone): updates the drive entry name when drive-backed (via
 * `shell.rename` or `files.move`) and keeps the graph node title in sync via `graph.edit` when the
 * drive change committed (never mutating the graph when a drive rename was only proposed).
 */
export async function renameJourneyNode(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  rawName: string,
  shell?: JourneyFilesShell,
): Promise<{ name: string; proposed?: boolean }> {
  const newName = normalizeSingleName(rawName);
  const target = { server: domain.server, domain: domain.domain };
  const { view, driveTarget } = await resolveNodeDriveTarget(client, domain, node.id, false);

  if (isProtectedRootView(view) || driveTarget?.isRoot === true) {
    throw new Error("A drive's top folder cannot be renamed here.");
  }

  let proposed = false;
  if (driveTarget !== null) {
    if (driveTarget.drive === "" || driveTarget.path === "") {
      throw new Error("keeper could not determine this item's path on the drive.");
    }
    if (newName !== driveTarget.name) {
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
  }

  if (!proposed && view.editable && newName !== view.node.title) {
    const edited = await client.call("graph.edit", {
      target,
      edit: { kind: "set_title", node_id: node.id, title: newName },
    });
    // If this is a pure graph node, surface any refusal; if drive rename already committed,
    // allow a graph-only refusal to pass without failing the already-renamed drive entry.
    if (driveTarget === null) {
      assertGraphEditAccepted(edited, "keeper could not rename this item.");
    }
  }
  return { name: newName, proposed };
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

  if (driveTarget !== null) {
    if (shell !== undefined && driveTarget.drive !== "" && driveTarget.path !== "") {
      try {
        const plan = await shell.deletePlan(domain.domain, driveTarget.drive, driveTarget.path);
        return {
          question: plan.question,
          detail: plan.detail,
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
      detail: "It will be removed from the drive on every device that holds it.",
      refusal: null,
      driveTarget,
    };
  }

  const isCollection = node.kind === "Collection";
  return {
    question: isCollection ? `Remove the collection “${node.title}”?` : `Remove “${node.title}”?`,
    detail: "It will be archived from the river map.",
    refusal: null,
    driveTarget: null,
  };
}

/**
 * Delete a file or folder (stone) after confirmation: removes the drive entry (using desktop
 * recursive subtree delete when available, else `files.delete`) and archives the graph node so it
 * disappears from the River map immediately (unless the drive delete was only proposed).
 */
export async function deleteJourneyNode(
  client: CoreClient,
  domain: DomainVm,
  node: GraphRiverNodeVm,
  plan: DeleteNodePlan,
  shell?: JourneyFilesShell,
): Promise<{ proposed?: boolean }> {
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
    if (!proposed) {
      try {
        await client.call("graph.edit", {
          target,
          edit: { kind: "archive_node", node_id: node.id },
        });
      } catch (error: unknown) {
        logDriveAction(error);
      }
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
