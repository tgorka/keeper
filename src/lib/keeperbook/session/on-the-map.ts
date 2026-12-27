/**
 * The nodes of pages (story 3.4). The river opens, pins, links and remembers a file by its node in the graph, and the drive's
 * import makes nodes for Markdown alone. So a page gets one as soon as the drive has its file, called as the page is, and the
 * title follows when the page is named otherwise.
 *
 * Nothing is remembered for later: a folder's listing says of every file which node it has, on every device alike. Where
 * a page has none (it was made on a tablet, which has no graph, or before this was built) the first computer that lists it
 * adds one. Two that do so at once end with one node: the server lets a file have a single active one, and refuses the
 * second.
 *
 * What the graph takes of a page is its title. The text of a file it reads from Markdown only, and the words of a page are
 * found in the file by the search itself, once. No page waits for any of this, and nobody is told when it fails: the page
 * is where it was, and it is tried again.
 */
import type { CoreClient } from "@/lib/core";
import type { GraphEditVm } from "@/lib/core/gen/operations";
import { onDomainsMoved } from "@/lib/domains-moved";
import { logFailure } from "@/lib/failure";
import { isConflictCopy, isPageName, pageTitle } from "../page-name";
import { NOTEBOOKS_FOLDER } from "../shelf";
import type { PageLies } from "./journal-store";
import { type FollowLink, followStatus } from "./link";
import { type DomainTarget, type FileEntry, type PageFiles, refusalOf } from "./page-files";

const log = logFailure("keeperbook.map");

/** How long what was told of a page holds: its row in a listing may lag behind. */
const TOLD_MS = 10 * 60_000;
/** When what did not go is tried again: then ever more seldom, down to {@link SELDOM_MS}. */
const FAILED_MS = 60_000;
const SELDOM_MS = 60 * 60_000;
/** The most pages one listing brings onto the map: every edit is one of those its domain may have in a day. */
export const AT_ONCE = 12;
/** How long the device is given to say whether a domain is linked. */
const LINK_MS = 1_000;

type Listed = Pick<FileEntry, "id" | "name" | "path" | "node">;

export interface PageMap {
  /** The drive has the file of a page now. */
  made(target: DomainTarget, entryId: string, title: string): Promise<void>;
  /** Pages as their folders list them: those of a notebook without a node get one, and every stale title is mended. */
  met(target: DomainTarget, files: readonly Listed[]): Promise<void>;
  /** The page's file is called `path` from now on. */
  named(files: PageFiles, target: DomainTarget, entryId: string, at: PageLies): Promise<void>;
}

/** What the map lacks of `file`; `null` for nothing. */
function lacks({ id, name, path, node }: Listed): GraphEditVm | null {
  // Of two versions that clashed one goes again soon: it is no page of its own on the map.
  if (!isPageName(name) || isConflictCopy(name)) return null;
  const title = pageTitle(name);
  if (node === null) {
    // Only in a notebook. What lies elsewhere may be somebody else's: the inbox, a folder of outside content.
    if (!path.startsWith(`${NOTEBOOKS_FOLDER}/`)) return null;
    return { kind: "add_entry", entry_id: id, said: { title } };
  }
  // Somebody took an archived one off the map on purpose.
  if (node.lifecycle !== "active" || node.title === title) return null;
  return { kind: "set_title", node_id: node.id, title };
}

async function isLinked(domain: string, follow: FollowLink): Promise<boolean> {
  let stop = () => {};
  const said = new Promise<boolean>((resolve) => {
    const timer = setTimeout(() => resolve(false), LINK_MS);
    stop = follow((linked) => {
      const now = linked(domain);
      if (now === null) return;
      clearTimeout(timer);
      // Of a drive that is still being read nobody can say here what its graph lacks.
      resolve(now === true);
    });
  });
  try {
    return await said;
  } finally {
    stop();
  }
}

export function createPageMap(
  client: Pick<CoreClient, "call">,
  follow: FollowLink = followStatus,
): PageMap {
  /** By page, what was told last and until when that holds. */
  const told = new Map<
    string,
    { readonly what: string; readonly until: number; readonly failed: number }
  >();
  /** Domains this device has no graph of. */
  const unmapped = new Set<string>();
  onDomainsMoved(() => unmapped.clear());
  let last: Promise<void> = Promise.resolve();

  /** One after another: they are edits of one graph, and nobody waits for them. */
  const inTurn = (task: () => Promise<void>): Promise<void> => {
    last = last.then(task).catch(log);
    return last;
  };

  async function tell({ server, domain }: DomainTarget, entryId: string, edit: GraphEditVm) {
    if (unmapped.has(domain)) return;
    const key = `${server}\n${domain}\n${entryId}`;
    const what = JSON.stringify(edit);
    const known = told.get(key);
    if (known?.what === what && known.until > Date.now()) return;
    const before = known?.what === what ? known.failed : 0;
    // Before it is asked: another listing may come meanwhile.
    told.set(key, { what, until: Date.now() + TOLD_MS, failed: 0 });
    const failed = () => {
      const until = Date.now() + Math.min(FAILED_MS * 2 ** before, SELDOM_MS);
      told.set(key, { what, until, failed: before + 1 });
    };
    try {
      const answer = await client.call("graph.edit", { target: { server, domain }, edit });
      if (answer.ok) return;
      // Another device was first, or the graph says so already: the next listing shows which.
      failed();
      log(new Error(answer.sentence));
    } catch (error: unknown) {
      const refusal = refusalOf(error);
      if (refusal.kind === "not_held") unmapped.add(domain);
      else {
        failed();
        log(refusal);
      }
    }
  }

  const map: PageMap = {
    made: (target, entryId, title) =>
      inTurn(() =>
        tell(target, entryId, { kind: "add_entry", entry_id: entryId, said: { title } }),
      ),
    met(target, files) {
      const now = Date.now();
      const due = files.flatMap((file) => {
        const edit = unmapped.has(target.domain) ? null : lacks(file);
        if (edit === null) return [];
        const known = told.get(`${target.server}\n${target.domain}\n${file.id}`);
        const held = known?.what === JSON.stringify(edit) && known.until > now;
        return held ? [] : [{ id: file.id, edit }];
      });
      if (due.length === 0) return Promise.resolve();
      return inTurn(async () => {
        // An edit made offline waits in the graph's queue, and would come to somebody as a refusal when another device was first.
        if (!(await isLinked(target.domain, follow))) return;
        for (const { id, edit } of due.slice(0, AT_ONCE)) await tell(target, id, edit);
      });
    },
    async named(files, target, entryId, { drive, path }) {
      if (unmapped.has(target.domain)) return;
      try {
        const slash = path.lastIndexOf("/");
        const listed = await files.list({ drive, path: path.slice(0, Math.max(0, slash)) });
        const file = listed?.find((one) => one.id === entryId);
        // The listing may have the old name still.
        if (file !== undefined)
          await map.met(target, [{ ...file, path, name: path.slice(slash + 1) }]);
      } catch (error: unknown) {
        log(refusalOf(error));
      }
    },
  };
  return map;
}

const maps = new WeakMap<object, PageMap>();

/** The one of this client: what was told by one part of the window is not told again by another. */
export function pageMap(client: Pick<CoreClient, "call">, follow?: FollowLink): PageMap {
  const map = maps.get(client) ?? createPageMap(client, follow);
  maps.set(client, map);
  return map;
}
