/**
 * A drive's `inbox` (graph-modules E04): where new things wait with the place they are meant for, in
 * `new`, `progress` and `review`. What the river's actions and the inbox place both ask of it, over
 * the Core API alone, so neither holds the other's code.
 *
 * A drive has one when its graph names a collection of the module `inbox` whose folder holds `new`,
 * and its domain declares `keeper:target`. One that is not shaped so yet, an older `00-inbox` too, has
 * none, and everything there goes where it always went (E04-REQ-04).
 */
import { askGraph } from "@/lib/ask-graph";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphFindOutput, GraphViewNodeOutput } from "@/lib/core/gen/operations";

/** The three folders of `inbox`, in the order an item goes through them. */
export const INBOX_LISTS = ["new", "progress", "review"] as const;
export type InboxList = (typeof INBOX_LISTS)[number];

const MODULE = "keeper:module=inbox";
const TARGET = "keeper:target";
const DIRECTORY = "okf:directory";
/** The most rows one query answers. */
const MOST_TARGETS = 1_000;
/** The most hits one search answers. */
const MOST_FOUND = 100;
/** The most pages of them read, and the most items asked where their files are. */
const MOST_PAGES = 20;
const MOST_LEFT = 20;

/** One folder of a drive, as the drive lists it. */
export interface InboxFolder {
  entryId: string;
  drive: string;
  /** Drive-relative. */
  path: string;
  /** The graph collection node standing for this folder, when the map holds one. */
  nodeId?: string | null;
}

/** A drive's inbox: its own folder, and those of the three it has. */
export interface Inbox extends InboxFolder {
  lists: Partial<Record<InboxList, InboxFolder>>;
}

/** What waits in one of the three. */
export interface InboxItem extends InboxFolder {
  list: InboxList;
  domain: string;
  server: string;
  /** Its name on the drive (or title for an external address). */
  name: string;
  /** Its node; `null` while the map holds none. */
  nodeId: string | null;
  title: string;
  folder: boolean;
  /** In bytes; `null` for a folder or an external address. */
  size?: number | null;
  /** When its file was last written. */
  atMs: number | null;
  /** Where it is meant to go; `null` for one without a place. */
  target: { nodeId: string; title: string } | null;
  /** The map has it somewhere else: keeper stopped as it was taken back, or it was moved here by hand. */
  astray?: boolean;
  /** External address kind/locator label when this item is a web page or program address (no drive file). */
  source?: string;
}

export const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null;
export const textOf = (record: Record<string, unknown>, key: string): string | null => {
  const value = record[key];
  return typeof value === "string" ? value : null;
};

/** The entry an `okf:directory` names (`files:tgdrive/<entry>`). */
export function directoryEntry(view: GraphViewNodeOutput): string | null {
  const value = view.properties.find(({ key }) => key === DIRECTORY)?.value;
  const found = typeof value === "string" ? /^\s*files:.*\/([^/]+?)\s*$/.exec(value) : null;
  return found?.[1] ?? null;
}

interface Listed extends InboxFolder {
  name: string;
  dir: boolean;
  size: number | null;
  atMs: number | null;
  node: { id: string; title: string } | null;
}

function listed(raw: unknown): Listed | null {
  if (!isRecord(raw)) return null;
  const [entryId, drive, path] = [textOf(raw, "id"), textOf(raw, "drive"), textOf(raw, "path")];
  if (entryId === null || drive === null || path === null) return null;
  const node = isRecord(raw.node) && raw.node.lifecycle === "active" ? raw.node : {};
  const [nodeId, title] = [textOf(node, "id"), textOf(node, "title")];
  return {
    entryId,
    drive,
    path,
    name: textOf(raw, "name") ?? "",
    dir: raw.kind === "dir",
    size: typeof raw.size === "number" ? raw.size : null,
    atMs: typeof raw.mtime_ms === "number" ? raw.mtime_ms : null,
    node: nodeId === null ? null : { id: nodeId, title: title ?? "" },
  };
}

/** A folder of the drive and what lies in it. */
export async function list(client: CoreClient, at: DomainVm, entry: string) {
  const target = { server: at.server, domain: at.domain };
  const answer: unknown = await client.call("files.ls", { target, entry });
  const { folder, entries } = isRecord(answer) ? answer : {};
  const own = listed(folder);
  if (own === null) throw new Error("keeper could not read the inbox of this drive.");
  const inside = Array.isArray(entries) ? entries.map(listed) : [];
  return { own, inside: inside.filter((one) => one !== null) };
}

/** The inbox `node` stands for; `null` where it stands for no folder. */
async function inboxAt(client: CoreClient, at: DomainVm, node: string): Promise<Inbox | null> {
  const target = { server: at.server, domain: at.domain };
  const entry = directoryEntry(await client.call("graph.view_node", { target, node }));
  if (entry === null) return null;
  const { own, inside } = await list(client, at, entry);
  const lists: Inbox["lists"] = {};
  for (const name of INBOX_LISTS) {
    const found = inside.find((one) => one.dir && one.name.toLowerCase() === name);
    if (found !== undefined) {
      lists[name] = {
        entryId: found.entryId,
        drive: found.drive,
        path: found.path,
        nodeId: found.node?.id ?? null,
      };
    }
  }
  return { entryId: own.entryId, drive: own.drive, path: own.path, nodeId: node, lists };
}

/**
 * The inbox new things of `drive` wait in; `null` where it has none, or its domain could not say where
 * they are meant to go. Without `drive`, the first of the domain.
 */
export async function inboxOf(
  client: CoreClient,
  at: DomainVm,
  drive: string | null,
): Promise<(Inbox & { lists: { new: InboxFolder } }) | null> {
  const target = { server: at.server, domain: at.domain };
  const [modules, names] = await Promise.all([
    client.call("graph.find", { target, kind: "Collection", properties: [MODULE], limit: 10 }),
    client.call("graph.find", { target, kind: "Vocabulary", text: TARGET, limit: 1 }),
  ]);
  if (names.count === 0) return null;
  for (const { node } of modules.groups.flatMap(({ hits }) => hits)) {
    const inbox = await inboxAt(client, at, node.id);
    const { new: into, ...others } = inbox?.lists ?? {};
    if (inbox === null || into === undefined) continue;
    if (drive === null || inbox.drive === drive) {
      return { ...inbox, lists: { ...others, new: into } };
    }
  }
  return null;
}

/** Whether `path` is the inbox or lies in it. */
export const liesIn = (inbox: Pick<Inbox, "path">, path: string): boolean =>
  path === inbox.path || path.startsWith(`${inbox.path}/`);

/** Where each item of the domain is meant to go, by its node. */
async function targets(client: CoreClient, at: DomainVm) {
  const answer = await askGraph(client, {
    target: { server: at.server, domain: at.domain },
    query: `MATCH (item)-[:\`${TARGET}\`]->(place) RETURN item, place`,
    limit: MOST_TARGETS,
  });
  const by = new Map<string, { nodeId: string; title: string }>();
  for (const [item, place] of answer.rows) {
    const [from, to] = [item?.nodes[0]?.node, place?.nodes[0]?.node];
    if (from !== undefined && to !== undefined) by.set(from.id, { nodeId: to.id, title: to.title });
  }
  return by;
}

/** An item the map still has in the inbox though its file lies somewhere else by now. */
export interface LeftBehind {
  domain: string;
  server: string;
  nodeId: string;
  title: string;
}

interface HeldNode {
  title: string;
  list: InboxList;
  source?: string;
}

/** What the map has in the folders `lists`, by node, of the inbox `node`: each one's title, list, and source. */
async function onTheMap(
  client: CoreClient,
  at: DomainVm,
  node: string,
  listByNode: ReadonlyMap<string, InboxList>,
): Promise<{ held: Map<string, HeldNode>; whole: boolean }> {
  const target = { server: at.server, domain: at.domain };
  const held = new Map<string, HeldNode>();
  let after: string | null = null;
  for (let page = 0; page < MOST_PAGES; page += 1) {
    const found: GraphFindOutput = await client.call("graph.find", {
      target,
      collection: node,
      direct: false,
      limit: MOST_FOUND,
      ...(after === null ? {} : { after }),
    });
    for (const { collection, hits } of found.groups) {
      const listName = listByNode.get(collection?.id ?? "");
      if (listName === undefined) continue;
      for (const { node: hitNode } of hits) {
        held.set(hitNode.id, {
          title: hitNode.title,
          list: listName,
          ...(hitNode.source === undefined ? {} : { source: hitNode.source }),
        });
      }
    }
    after = found.next ?? null;
    if (after === null) return { held, whole: true };
  }
  return { held, whole: false };
}

/** The entry of the drive `node` stands for, a file or a folder; `null` for none. */
export async function entryOf(client: CoreClient, at: DomainVm, node: string) {
  const target = { server: at.server, domain: at.domain };
  const view = await client.call("graph.view_node", { target, node });
  return view.locator?.entry_id ?? directoryEntry(view);
}

/** Whether the file of `node` is on the drive still: one deleted is no item that left the inbox. */
async function stillThere(client: CoreClient, at: DomainVm, node: string): Promise<boolean> {
  const entry = await entryOf(client, at, node);
  if (entry === null) return false;
  try {
    await list(client, at, entry);
    return true;
  } catch (raw) {
    return isRecord(raw) && raw.reason === "not_a_folder";
  }
}

/** Everything that waits in the inbox `node` stands for, newest first, and what was left behind. */
export async function readInbox(
  client: CoreClient,
  at: DomainVm,
  node: string,
): Promise<{ inbox: Inbox; items: InboxItem[]; left: LeftBehind[] }> {
  const inbox = await inboxAt(client, at, node);
  if (inbox === null) throw new Error("This inbox has no folder on its drive.");
  const meant = await targets(client, at);
  const listByNode = new Map<string, InboxList>();
  /** Every node whose file lies in a list, the hidden ones among them. */
  const here = new Set<string>();
  const lists = await Promise.all(
    INBOX_LISTS.map(async (name): Promise<InboxItem[]> => {
      const folder = inbox.lists[name];
      if (folder === undefined) return [];
      const { own, inside } = await list(client, at, folder.entryId);
      if (own.node !== null) listByNode.set(own.node.id, name);
      for (const { node } of inside) if (node !== null) here.add(node.id);
      return inside
        .filter((one) => !one.name.startsWith("."))
        .map((one) => ({
          list: name,
          domain: at.domain,
          server: at.server,
          drive: one.drive,
          path: one.path,
          entryId: one.entryId,
          name: one.name,
          nodeId: one.node?.id ?? null,
          title: one.node?.title || one.name,
          folder: one.dir,
          size: one.size,
          atMs: one.atMs,
          target: (one.node === null ? undefined : meant.get(one.node.id)) ?? null,
        }));
    }),
  );
  const items = lists.flat();
  const { held, whole } = await onTheMap(client, at, node, listByNode);
  // External web-page and program-address items live in the graph's inbox lists without a drive file.
  for (const [nodeId, meta] of held) {
    if (here.has(nodeId) || meta.source === undefined) continue;
    const listFolder = inbox.lists[meta.list];
    items.push({
      list: meta.list,
      domain: at.domain,
      server: at.server,
      drive: listFolder?.drive ?? inbox.drive,
      path: listFolder?.path ?? inbox.path,
      entryId: "",
      name: meta.title,
      nodeId,
      title: meta.title,
      folder: false,
      size: null,
      atMs: null,
      target: meant.get(nodeId) ?? null,
      source: meta.source,
    });
  }
  items.sort((a, b) => (b.atMs ?? 0) - (a.atMs ?? 0) || (a.name < b.name ? -1 : 1));
  // Of what was not read whole nobody can say what is missing.
  for (const item of items) {
    if (whole && listByNode.size > 0 && item.nodeId !== null && item.source === undefined) {
      item.astray = !held.has(item.nodeId);
    }
  }
  const gone = [...held]
    .filter(([nodeId, meta]) => !here.has(nodeId) && meta.source === undefined)
    .slice(0, MOST_LEFT);
  const there = await Promise.all(gone.map(([nodeId]) => stillThere(client, at, nodeId)));
  const left = gone
    .filter((_, n) => there[n])
    .map(([nodeId, meta]) => ({
      domain: at.domain,
      server: at.server,
      nodeId,
      title: meta.title,
    }));
  return { inbox, items, left };
}

/**
 * Move entry `entryId` on its drive into `into`, as `name`: the same file with its history. Whether it
 * was only proposed, so nothing moved yet; it throws what the drive refused it for.
 */
export async function moveEntry(
  client: CoreClient,
  at: DomainVm,
  entryId: string,
  into: InboxFolder,
  name: string,
): Promise<{ proposed: boolean }> {
  const moved: unknown = await client.call("files.move", {
    target: { server: at.server, domain: at.domain },
    entry: entryId,
    to_drive: into.drive,
    to: into.path === "" ? name : `${into.path}/${name}`,
  });
  const answer = isRecord(moved) ? moved : {};
  const outcome = textOf(answer, "outcome") ?? "accepted";
  if (outcome === "accepted" || outcome === "proposed") return { proposed: outcome === "proposed" };
  throw new Error(textOf(answer, "refused") ?? "keeper could not move this item on the drive.");
}

/**
 * Mark `item` as worked on: its file goes to `inbox/progress`, the same file with its history, and its
 * node with it; where it is meant to go stays (E04-REQ-06). Answers what the map did not take of it.
 */
export async function workOn(
  client: CoreClient,
  inbox: Inbox,
  item: InboxItem,
): Promise<string | null> {
  const into = inbox.lists.progress;
  if (into === undefined) throw new Error("This drive's inbox has no “progress” folder.");
  const target = { server: item.server, domain: item.domain };
  const { proposed } = await moveEntry(client, item, item.entryId, into, item.name);
  if (proposed || item.nodeId === null) return null;
  const held: unknown = await client.call("graph.edit", {
    target,
    edit: { kind: "hold_entry", node_id: item.nodeId },
  });
  if (!isRecord(held) || held.ok !== false) return null;
  return `It is in progress on the drive, but the map still shows it where it was: ${textOf(held, "sentence") ?? "it could not be moved there"}`;
}
