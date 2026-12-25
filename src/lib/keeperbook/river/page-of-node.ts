/**
 * From a node of the map to the page it stands for, by what this device has: the replica of the graph and of the drive, and
 * the cache of bodies. Nothing here brings a file from the network.
 */
import type { CoreClient } from "@/lib/core";
import type { FilesLsAnswer } from "@/lib/core/gen/modules/files";
import type { GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { parsePage } from "../format";
import { NOTEBOOKS_FOLDER, type Notebook, type Shelf } from "../shelf";
import { TEMPLATES } from "../templates";

interface DomainTarget {
  readonly server: string;
  readonly domain: string;
}

/** A node, by its id in its own drive. */
export interface NodeAt extends DomainTarget {
  readonly node: string;
}

const viewOf = (client: CoreClient, { server, domain }: DomainTarget, node: string) =>
  client.call("graph.view_node", { target: { server, domain }, node });

/**
 * The entry a folder's node names, as `directoryEntry` of `lib/drive-inbox.ts` reads it. That file has far more, and would
 * come in a chunk of its own to all who open a file, if this one asked for it.
 */
function directoryEntry({ properties }: GraphViewNodeOutput): string | null {
  const value = properties.find(({ key }) => key === "okf:directory")?.value;
  return (typeof value === "string" && /^\s*files:.*\/([^/]+?)\s*$/.exec(value)?.[1]) || null;
}

const entryOf = (view: GraphViewNodeOutput): string | null => view.locator?.entry_id || null;

interface Lies {
  readonly id: string;
  readonly drive: string;
  readonly path: string;
}

function liesOf(raw: unknown): Lies | null {
  if (typeof raw !== "object" || raw === null) return null;
  const { id, drive, path } = raw as Record<string, unknown>;
  return typeof id === "string" && typeof drive === "string" && typeof path === "string"
    ? { id, drive, path }
    : null;
}

/** The folder with entry id `folder`, or with `within` the file of that id in it. */
async function findLies(
  client: CoreClient,
  { server, domain }: DomainTarget,
  folder: string,
  within: string | null,
): Promise<Lies | null> {
  const target = { server, domain };
  let after: string | null = null;
  do {
    const limit = within === null ? 1 : 2000;
    const answer: FilesLsAnswer = await client.call("files.ls", {
      target,
      entry: folder,
      limit,
      ...(after === null ? {} : { after }),
    });
    if (!("folder" in answer)) return null;
    if (within === null) return liesOf(answer.folder);
    for (const raw of answer.entries) {
      const lies = liesOf(raw);
      if (lies?.id === within) return lies;
    }
    after = answer.next ?? null;
  } while (after !== null);
  return null;
}

/** The file `entryId` in the folder the node lies in; `null` where that cannot be told. */
async function fileBeside(
  client: CoreClient,
  at: DomainTarget,
  view: GraphViewNodeOutput,
  entryId: string,
): Promise<Lies | null> {
  if (view.parent == null) return null;
  const folder = directoryEntry(await viewOf(client, at, view.parent.id));
  return folder === null ? null : findLies(client, at, folder, entryId);
}

/** A page as this device has it. */
export interface PageHere {
  readonly entryId: string;
  readonly text: string;
  /** Names this very text: the same is the same picture. */
  readonly revision: string;
  /** A picture on the page, `null` where it is not on this device. */
  picture(src: string): Promise<Blob | null>;
}

/** Two numbers of 32 bits over the text (FNV-1a and a second offset): for a key, not for a secret. */
function revisionOf(text: string): string {
  let [a, b] = [0x811c9dc5, 0x01000193];
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    a = Math.imul(a ^ code, 0x01000193);
    b = Math.imul(b ^ code, 0x85ebca6b);
  }
  return `here:${text.length}:${(a >>> 0).toString(36)}${(b >>> 0).toString(36)}`;
}

/** The page node `at` stands for; `null` while this device has no copy of it. */
export async function pageHere(
  client: CoreClient,
  shelf: Shelf,
  at: NodeAt,
): Promise<PageHere | null> {
  const view = await viewOf(client, at, at.node);
  const entryId = entryOf(view);
  if (entryId === null) return null;
  const { server, domain } = at;
  const text = (await shelf.pageHere?.({ server, domain, id: entryId })) ?? null;
  if (text === null) return null;
  // Where the page lies is asked for its first picture: most pages have none.
  let lies: Promise<Lies | null> | null = null;
  return {
    entryId,
    text,
    revision: revisionOf(text),
    async picture(src) {
      lies ??= fileBeside(client, at, view, entryId);
      const file = await lies;
      if (file === null) return null;
      const { drive, path } = file;
      return (await shelf.pageImage?.({ server, domain, drive, id: entryId, path }, src)) ?? null;
    },
  };
}

/** What the page itself says, without anybody opening it. */
export interface PageFacts {
  /** Name of its ruling. */
  readonly paper: string;
  readonly pictures: number;
}

export function factsOf(text: string): PageFacts {
  const { meta, elements } = parsePage(text);
  const sources = [...elements.values()].flatMap((one) => (one.type === "image" ? [one.src] : []));
  return { paper: TEMPLATES[meta.template].name, pictures: sources.length };
}

/** The notebook that the folder `at` is; `null` for any other folder. */
export async function notebookOf(
  client: CoreClient,
  shelf: Shelf,
  at: NodeAt,
): Promise<Notebook | null> {
  const folder = directoryEntry(await viewOf(client, at, at.node));
  if (folder === null) return null;
  const lies = await findLies(client, at, folder, null);
  if (lies === null) return null;
  const parent = lies.path.slice(0, Math.max(0, lies.path.lastIndexOf("/")));
  if (parent !== NOTEBOOKS_FOLDER) return null;
  const { server, domain } = at;
  const books = await shelf.notebooks({ server, domain, drive: lies.drive });
  return books.find((one) => one.id === folder) ?? null;
}
