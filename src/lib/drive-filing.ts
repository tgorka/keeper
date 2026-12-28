/**
 * Filing (graph-modules E04 S4, D-74): an item of a drive's `inbox` gets its place, and goes back.
 *
 * It is two steps, and done when both are: the file moves on its drive, the same file with its history,
 * then one change of the graph follows it (`file_entry`, which reads the drive's own rows and text and
 * is told of neither). A refused move changes nothing of the graph. What the map did not take is said,
 * and can be asked for again: {@link finishFiling} and {@link backInTheInbox}, also when keeper stopped
 * in between.
 *
 * Whether an item is its person's own text (`keeper:written`, D-59) is no business of anything here.
 */
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphEditVm } from "@/lib/core/gen/operations";
import {
  directoryEntry,
  entryOf,
  type Inbox,
  type InboxFolder,
  type InboxItem,
  isRecord,
  liesIn,
  list,
  moveEntry,
  textOf,
} from "@/lib/drive-inbox";
import { logFailure } from "@/lib/failure";
import type { GraphEditAnswerVm } from "@/lib/ipc/gen/GraphEditAnswerVm";
import type { GraphFiledVm } from "@/lib/ipc/gen/GraphFiledVm";

/** Where an item can be filed: a collection of its own domain. */
export interface Place {
  nodeId: string;
  title: string;
}

/** A place found by its name, and what it lies in. */
export interface FoundPlace extends Place {
  within: string | null;
}

/** An item as it was filed: all that taking it back needs. */
export interface FiledItem {
  domain: string;
  server: string;
  entryId: string;
  nodeId: string | null;
  title: string;
  folder: boolean;
  /** The place, its folder, and what the file is called there. */
  into: InboxFolder & { title: string; name: string };
  /** The list it waited in, and what it was called there. */
  from: InboxFolder & { name: string };
  /** What the map changed for it; `null` where it took nothing yet. */
  filed: GraphFiledVm | null;
  /** The change of the map that may still wait on this device. */
  requestId: string | null;
  /** The map took it, and could not read all it needed: it can be asked again. */
  unread: boolean;
}

export type Filing =
  /** Filed on the drive; `said` is what the person should know of it. */
  | { kind: "filed"; item: FiledItem; said: string | null }
  /** The folder holds `name` already: nothing moved. */
  | { kind: "taken"; name: string }
  /** Nothing moved, for the reason said. */
  | { kind: "waits"; said: string }
  /** The person took it back in time: nothing moved. */
  | { kind: "left" };

/** The largest document read for what it says of itself. */
const MOST_TEXT = 2 * 1024 * 1024;
/** How many places are offered at once. */
const MOST_PLACES = 6;

/** As the drive compares names: `Plan.md` is `plan.md`, in any Unicode form. */
const fold = (name: string) => name.normalize("NFC").toLowerCase();

/** The graph's half; a refusal is its sentence. */
async function edit(
  client: CoreClient,
  at: DomainVm,
  change: GraphEditVm,
): Promise<{ answer: Partial<GraphEditAnswerVm>; refused: string | null }> {
  try {
    const raw: unknown = await client.call("graph.edit", {
      target: { server: at.server, domain: at.domain },
      edit: change,
    });
    const answer = isRecord(raw) ? (raw as Partial<GraphEditAnswerVm>) : {};
    const refused = answer.ok === true ? null : (answer.sentence ?? "keeper did not say why.");
    return { answer, refused };
  } catch (raw) {
    logFailure("inbox.filing")(raw);
    const why = isRecord(raw) ? textOf(raw, "message") : null;
    return { answer: {}, refused: why ?? "keeper could not update the river map." };
  }
}

/** The change `answer` keeps, while nobody has said what became of it. */
const requestOf = ({ kept, request_id }: Partial<GraphEditAnswerVm>) =>
  kept === true ? (request_id ?? null) : null;

/**
 * Bring the words of a document to this device before it moves, so that they are there though the server
 * goes meanwhile. Best effort: what could not be read is said by the map.
 */
async function bringText(
  client: CoreClient,
  at: DomainVm,
  item: { entryId: string; name: string; folder: boolean; size?: number | null },
): Promise<void> {
  if (item.folder || !/\.md$/i.test(item.name) || (item.size ?? 0) > MOST_TEXT) return;
  const target = { server: at.server, domain: at.domain };
  await client
    .call("files.get", { target, entry: item.entryId })
    .catch(logFailure("inbox.filing.text"));
}

/** The folder of `place` and what lies in it; it throws why nothing can be filed there. */
async function folderOf(client: CoreClient, inbox: Inbox, at: DomainVm, place: Place) {
  const target = { server: at.server, domain: at.domain };
  const other = "Choose another place.";
  const view = await client.call("graph.view_node", { target, node: place.nodeId });
  if (view.lifecycle !== "active") throw new Error(`“${place.title}” is archived. ${other}`);
  const entry = directoryEntry(view);
  if (entry === null) {
    throw new Error(`“${place.title}” has no folder on the drive. ${other}`);
  }
  const folder = await list(client, at, entry);
  if (
    folder.own.drive !== inbox.drive ||
    folder.own.path === "" ||
    liesIn(inbox, folder.own.path)
  ) {
    throw new Error(`Nothing is filed in “${place.title}”. ${other}`);
  }
  return folder;
}

/** What keeps `name` from being a file's, if anything does. */
export function nameRefusal(name: string): string | null {
  if (name.trim() === "") return "Enter a name.";
  return /[/\\\0]/.test(name) || name.trim() === "." || name.trim() === ".."
    ? "A name cannot contain slashes, or be “.” or “..”."
    : null;
}

/**
 * File `item` in `place`, as `name` where another was given. The folder is asked first: where it holds
 * that name, nothing moves. Nor does anything once `takenBack` says so, up to the move itself.
 */
export async function fileItem(
  client: CoreClient,
  inbox: Inbox,
  item: InboxItem,
  place: Place,
  name: string = item.name,
  takenBack: () => boolean = () => false,
): Promise<Filing> {
  const refusal = nameRefusal(name);
  if (refusal !== null) throw new Error(refusal);
  const called = name.trim();
  const from = inbox.lists[item.list];
  if (from === undefined) throw new Error("This drive's inbox has no such list.");
  // The list may be old, and the question asked a while ago: another device may have filed it.
  const waits = await list(client, item, from.entryId);
  if (!waits.inside.some((one) => one.entryId === item.entryId && one.name === item.name)) {
    throw new Error("It was moved or renamed meanwhile. Look at the inbox again.");
  }
  const { own, inside } = await folderOf(client, inbox, item, place);
  const taken = inside.find(
    (one) => fold(one.name) === fold(called) && one.entryId !== item.entryId,
  );
  if (taken !== undefined) return { kind: "taken", name: taken.name };
  await bringText(client, item, item);
  if (takenBack()) return { kind: "left" };
  const { proposed } = await moveEntry(client, item, item.entryId, own, called);
  if (proposed) {
    return { kind: "waits", said: "Sent for review: it is filed once that is approved." };
  }
  const { answer, refused } = await edit(client, item, {
    kind: "file_entry",
    entry_id: item.entryId,
    folder: own.entryId,
    ...(called === item.name ? {} : { named: item.name }),
  });
  const { entryId, drive, path } = own;
  return {
    kind: "filed",
    said:
      refused === null
        ? (answer.note ?? null)
        : `It is in ${place.title} on the drive, but the map did not take it: ${refused}`,
    item: {
      domain: item.domain,
      server: item.server,
      entryId: item.entryId,
      nodeId: item.nodeId ?? answer.created_node ?? null,
      title: item.title,
      folder: item.folder,
      into: { entryId, drive, path, title: place.title, name: called },
      from: { ...from, name: item.name },
      filed: answer.filed ?? null,
      requestId: requestOf(answer),
      unread: answer.unread === true,
    },
  };
}

/** Where a filed item is found: `null` once it is neither where it was filed nor back. */
async function whereIs(client: CoreClient, item: FiledItem): Promise<"filed" | "back" | null> {
  const { inside } = await list(client, item, item.into.entryId);
  const there = inside.find(({ entryId }) => entryId === item.entryId);
  if (there !== undefined) return there.name === item.into.name ? "filed" : null;
  const back = await list(client, item, item.from.entryId);
  return back.inside.some(({ entryId }) => entryId === item.entryId) ? "back" : null;
}

/** Whether `item` can still be taken back: its file is where it was filed, called as it was there. */
export const canUndo = async (client: CoreClient, item: FiledItem): Promise<boolean> =>
  (await whereIs(client, item)) !== null;

/**
 * Take `item` back into the inbox, with the place it was meant for: its file, then the map. What was
 * saved in it meanwhile stays. Answers what the map did not take, or what the person should know; it can
 * be asked again then.
 */
export async function undoFiling(
  client: CoreClient,
  item: FiledItem,
): Promise<{ undone: boolean; said: string | null }> {
  const { from } = item;
  const at = await whereIs(client, item);
  if (at === null) {
    throw new Error("It was moved, renamed or deleted since. Move it in Files instead.");
  }
  if (at === "filed") {
    const { inside } = await list(client, item, from.entryId);
    const taken = inside.find((one) => fold(one.name) === fold(from.name));
    if (taken !== undefined) {
      throw new Error(
        `Another “${taken.name}” waits in the inbox. Give that one another name first.`,
      );
    }
    await bringText(client, item, { ...item, name: item.into.name });
    const { proposed } = await moveEntry(client, item, item.entryId, from, from.name);
    if (proposed) {
      return { undone: false, said: "Sent for review: it is back once that is approved." };
    }
  }
  const { answer, refused } = await edit(client, item, {
    kind: "unfile_entry",
    entry_id: item.entryId,
    folder: from.entryId,
    // The map may have followed by itself since: it takes back what it finds then.
    ...(item.filed === null ? {} : { filed: item.filed }),
  });
  return refused === null
    ? { undone: true, said: answer.note ?? null }
    : {
        undone: false,
        said: `It is back in the inbox on the drive, but the map did not take it: ${refused}`,
      };
}

/**
 * Let the map follow an item whose file left the inbox without it: filed by a keeper that stopped in
 * between, or moved by hand. `was` is the item as this window filed it, where it did: what the map changes
 * now is added to what it changed for it before.
 */
export async function finishFiling(
  client: CoreClient,
  at: DomainVm,
  nodeId: string,
  was?: FiledItem,
): Promise<{ item: FiledItem | null; said: string | null }> {
  const entry = was?.entryId ?? (await entryOf(client, at, nodeId));
  if (entry === null) throw new Error("This item stands for no file of the drive.");
  const renamed = was !== undefined && was.from.name !== was.into.name;
  const { answer, refused } = await edit(client, at, {
    kind: "file_entry",
    entry_id: entry,
    ...(renamed ? { named: was.from.name } : {}),
  });
  const said = refused ?? answer.note ?? null;
  if (was === undefined || refused !== null) return { item: was ?? null, said };
  const filed = together(was.filed, answer.filed ?? null);
  const item = { ...was, filed, requestId: requestOf(answer), unread: answer.unread === true };
  return { item, said };
}

/** What two changes of the map for one filing changed together. */
function together(first: GraphFiledVm | null, next: GraphFiledVm | null): GraphFiledVm | null {
  if (first === null || next === null) return first ?? next;
  return {
    was: first.was,
    gave: {
      title: next.gave.title ?? first.gave.title,
      description: next.gave.description ?? first.gave.description,
      tags: [...first.gave.tags, ...next.gave.tags],
      properties: { ...first.gave.properties, ...next.gave.properties },
    },
    targets: [...first.targets, ...next.targets],
    made: [...first.made, ...next.made],
    had: first.had,
  };
}

/**
 * Let the map follow an item that lies in the inbox while the map has it somewhere else: taken back by a
 * keeper that stopped in between, or moved here by hand. It is held where it lies, as outside content,
 * and no word of its text stays on it. Answers what the map refused, or the person should know.
 */
export async function backInTheInbox(
  client: CoreClient,
  inbox: Inbox,
  item: InboxItem,
): Promise<string | null> {
  const folder = inbox.lists[item.list];
  if (folder === undefined) throw new Error("This drive's inbox has no such list.");
  await bringText(client, item, item);
  const { answer, refused } = await edit(client, item, {
    kind: "unfile_entry",
    entry_id: item.entryId,
    folder: folder.entryId,
  });
  return refused ?? answer.note ?? null;
}

/** Whether the change of the map for `item` waits on this device still; `null` where nobody can say. */
export async function stillWaits(client: CoreClient, item: FiledItem): Promise<boolean | null> {
  if (item.requestId === null) return false;
  const target = { server: item.server, domain: item.domain };
  try {
    const { entries = [] } = await client.call("graph.pending", { target });
    const its = entries.find(({ request_id }) => request_id === item.requestId);
    return its !== undefined && OPEN.has(String(its.state));
  } catch (raw) {
    logFailure("inbox.filing.pending")(raw);
    return null;
  }
}

/** The states of a change nobody has decided yet (`keeper-graph`'s `State`). */
const OPEN = new Set([
  "queued",
  "awaiting_approval",
  "submitting",
  "pending_visibility",
  "unresolved",
]);

/** The collections of the domain called something like `words`, outside its inbox. */
export async function findPlaces(
  client: CoreClient,
  at: DomainVm,
  inboxNode: string,
  words: string,
): Promise<FoundPlace[]> {
  if (words.trim() === "") return [];
  const target = { server: at.server, domain: at.domain };
  const { groups } = await client.call("graph.find", {
    target,
    kind: "Collection",
    text: words.trim(),
    limit: 50,
  });
  return groups
    .filter(({ collection, path }) => {
      const above = [collection?.id, ...path.map(({ id }) => id)];
      // What nothing holds is the domain's own collection.
      return collection != null && !above.includes(inboxNode);
    })
    .flatMap(({ collection, hits }) =>
      hits
        .filter(({ node }) => node.id !== inboxNode)
        .map(({ node }) => ({
          nodeId: node.id,
          title: node.title,
          within: collection?.title ?? null,
        })),
    )
    .slice(0, MOST_PLACES);
}
