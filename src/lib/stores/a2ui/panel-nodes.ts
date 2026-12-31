/**
 * What follows a saved panel's files (D-125, A2UI/AD-16): its page, and the nodes of its folder, its page and its states
 * in the person's graph.
 *
 * The file is first and is all that a save promises. What is done here comes after it, may fail, and is done again at
 * the next save, or when a panel or a list of states is opened next: so nothing is made twice, for a node is told by
 * the file it stands for, and each step looks first at what is there. It is the person's own direct change of the
 * graph, through the edits the map uses for a new file.
 *
 * - A title is the name the person confirmed, as the file or the folder has it, never a word of an agent's. A title
 *   somebody gave a node since stays.
 * - Each node says that it is a panel's and not to be trusted: the second sign by which its text stays outside content
 *   where somebody takes the file's own name away.
 * - Edges lead to the nodes the person was shown at the save and to no other, and say nothing.
 */
import { askGraph } from "@/lib/ask-graph";
import { type CoreClient, isCoreError } from "@/lib/core";
import type { GraphEditVm } from "@/lib/core/gen/operations";
import {
  type FileEntry,
  FileRefusal,
  pageFiles,
  refusalOf,
} from "@/lib/keeperbook/session/page-files";
import { type Owner, ownerNow, principalNow } from "@/lib/keeperbook/session/principal";
import { isUntold, OUTSIDE_TITLE, owedOf, paid } from "@/lib/stores/a2ui/nodes-owed";
import {
  ABOUT_MAX,
  isKeepers,
  type PageState,
  pageBody,
  pageName,
  pageText,
  samePage,
  stateRead,
} from "@/lib/stores/a2ui/panel-page";
import { isTooLarge, jsonOf, type StateFiles, textOf } from "@/lib/stores/a2ui/saved-files";
import {
  isSavedPanel,
  PANELS_FOLDER,
  readFileName,
  shownName,
} from "@/lib/stores/a2ui/saved-names";
import { type DrivePlace, placeKey } from "@/lib/stores/a2ui/saved-places";
import { logSaved } from "@/lib/stores/a2ui/saved-states";
import { fileKey } from "@/lib/stores/a2ui/state-marks";
import { heardState, saidOfState } from "@/lib/stores/a2ui/state-said";

type Core = Pick<CoreClient, "call">;

// ── The graph ───────────────────────────────────────────────────────────────────────────────────

const ID = /^[A-Za-z0-9-]{1,64}$/;

/** Positive integer part number from a saved conversation's `okf:extra.part`; `null` if missing or invalid. */
function partOf(value: unknown): number | null {
  if (typeof value === "number" && Number.isInteger(value) && value >= 1) return value;
  if (typeof value === "string" && /^\d+$/.test(value.trim())) {
    const parsed = Number.parseInt(value.trim(), 10);
    return Number.isInteger(parsed) && parsed >= 1 ? parsed : null;
  }
  return null;
}

function graphOf(core: Core, { server, domain }: DrivePlace, still: () => boolean = () => true) {
  const target = { server, domain };
  /** What an edit came to; `null` where the graph, or its server, said no. */
  const edit = async (edit: GraphEditVm): Promise<{ readonly node: string | null } | null> => {
    if (!still()) return null;
    const answer = await core.call("graph.edit", { target, edit });
    if (!still()) return null;
    if (answer.ok) return { node: answer.created_node ?? null };
    // Its sentence may name a node.
    logSaved("a2ui.node_edit", new Error("refused"));
    return null;
  };
  /** Connects `nodeId` to `to` by `okf:links_to`; "They are already connected this way." counts as tied. */
  const connect = async (nodeId: string, to: string): Promise<boolean> => {
    if (!still()) return false;
    const answer = await core.call("graph.edit", {
      target,
      edit: {
        kind: "connect",
        node_id: nodeId,
        relation: "okf:links_to",
        outgoing: true,
        target: { kind: "existing", id: to },
      },
    });
    if (!still()) return false;
    if (answer.ok || answer.sentence === "They are already connected this way.") return true;
    logSaved("a2ui.node_edit", new Error("refused"));
    return false;
  };
  const rows = async (query: string): Promise<readonly (readonly unknown[])[]> => {
    if (!still()) throw new FileRefusal("other", "somebody else is at work");
    const answer = await askGraph(core, { target, query, limit: 1_000 });
    if (!still()) throw new FileRefusal("other", "somebody else is at work");
    if (answer.problem != null) throw new Error("the graph did not answer");
    return answer.rows.map((row) => row.map((cell) => cell?.value));
  };
  return {
    still,
    edit,
    connect,
    /** The nodes `node` leads to by `okf:links_to`. */
    async leadsTo(node: string): Promise<ReadonlySet<unknown>> {
      if (!ID.test(node)) return new Set();
      const found = await rows(
        `MATCH (a)-[:\`okf:links_to\`]->(b) WHERE a.id = '${node}' RETURN DISTINCT b.id`,
      );
      return new Set(found.map(([id]) => id));
    },
    /** The node of the file a conversation is saved in, its first part; `null` where that is not one alone. */
    async conversation(thread: string, environment: string | null): Promise<string | null> {
      // What an agent said of itself may be anything; an id is this.
      if (!/^[A-Za-z0-9._~:%-]{1,512}$/.test(thread)) return null;
      const found = await rows(
        [
          `MATCH (f:File) WHERE f.\`okf:extra\`.t3_thread = '${thread}'`,
          "RETURN f.id, f.`okf:extra`.part, f.`okf:extra`.t3_environment",
        ].join(" "),
      );
      const matching = found.flatMap(([id, rawPart, rawEnv]) => {
        const part = partOf(rawPart);
        const env = typeof rawEnv === "string" && rawEnv.trim() !== "" ? rawEnv.trim() : null;
        if (typeof id !== "string" || part === null) return [];
        if (environment !== null && env !== environment) return [];
        return [{ id, part, env }];
      });
      if (matching.length === 0) return null;
      const parts = new Set(matching.map((one) => one.part));
      const places = new Set(matching.map((one) => one.env ?? ""));
      if (parts.size !== matching.length || places.size > 1) return null;
      matching.sort((a, b) => a.part - b.part);
      return matching[0]?.id ?? null;
    },
    async told(node: string) {
      if (!still()) return null;
      try {
        const view = await core.call("graph.view_node", { target, node });
        if (!still() || !view.ok) return null;
        const has = (key: string) => view.properties.find((one) => one.key === key)?.value;
        return { title: view.node.title, lifecycle: view.lifecycle, has };
      } catch (error: unknown) {
        if (isCoreError(error) && error.code === "NOT_FOUND") return null;
        throw error;
      }
    },
  };
}
type Graph = ReturnType<typeof graphOf>;

/**
 * Nodes created by `add_entry` that may still be waiting in `keeper-graph`'s local queue before `files.ls`
 * (`kg_file_refs`) reflects them: keyed by person, place and entry id, in memory alone.
 */
const MOST_KNOWN = 500;
const queuedNodes = new Map<string, string>();
const queuedKey = (principal: string, place: DrivePlace, entryId: string) =>
  `${principal} ${placeKey(place)} ${entryId}`;

function rememberNode(principal: string, place: DrivePlace, entryId: string, nodeId: string): void {
  const key = queuedKey(principal, place, entryId);
  queuedNodes.delete(key);
  queuedNodes.set(key, nodeId);
  const [oldest] = queuedNodes.keys();
  if (queuedNodes.size > MOST_KNOWN && oldest !== undefined) queuedNodes.delete(oldest);
}

/** The node id this window last saw created or synced for `entryId` on `place` for `principal`, if any. */
export const knownNodeOf = (
  place: DrivePlace,
  entryId: string,
  principal: string | null = principalNow(),
): string | null =>
  principal === null ? null : (queuedNodes.get(queuedKey(principal, place, entryId)) ?? null);

/** Standing `.panel.md` proposals per `(principal, place, path)` so follow-ups do not re-propose unchanged states. */
const proposedPages = new Map<string, { readonly revision: string; readonly body: string }>();

function rememberProposal(key: string, revision: string, body: string): void {
  proposedPages.delete(key);
  proposedPages.set(key, { revision, body });
  const [oldest] = proposedPages.keys();
  if (proposedPages.size > MOST_KNOWN && oldest !== undefined) proposedPages.delete(oldest);
}

/** Test-only: forget locally remembered queued node ids and standing page proposals (as after a restart). */
export function forgetQueuedNodesForTest(): void {
  queuedNodes.clear();
  proposedPages.clear();
}

const MARK = "okf:integrity";
const TYPE = "okf:type";
type Says = "Panel" | "Panel state";

/** Fresh lookup of an entry's node in `files.ls` when `add_entry` reports it is already bound. */
async function freshNode(files: StateFiles, place: DrivePlace, entry: FileEntry) {
  const parent = entry.path.slice(0, Math.max(0, entry.path.lastIndexOf("/")));
  const listed = (await files.list({ drive: place.drive, path: parent })) ?? [];
  return listed.find((one) => one.id === entry.id)?.node ?? null;
}

type NodeFound =
  | { readonly id: string; readonly active: true }
  | { readonly id: string; readonly active: false };

/** The node of `entry`, told as the person called it; `null` where it does not stand whole. */
async function nodeFor(
  graph: Graph,
  files: StateFiles,
  place: DrivePlace,
  entry: FileEntry,
  title: string,
  says: Says,
  principal: string,
  revive = false,
): Promise<NodeFound | null> {
  let node = entry.node;
  if (node !== null) rememberNode(principal, place, entry.id, node.id);
  if (node?.lifecycle === "merged") return { id: node.id, active: false };
  if (node !== null && node.lifecycle !== "active" && !revive) {
    return { id: node.id, active: false };
  }

  let id: string | null = null;
  let told: Awaited<ReturnType<Graph["told"]>> = null;
  if (node === null) {
    const remembered = knownNodeOf(place, entry.id, principal);
    if (remembered !== null) {
      const seen = await graph.told(remembered);
      if (!graph.still()) return null;
      if (seen === null) {
        queuedNodes.delete(queuedKey(principal, place, entry.id));
      } else if (seen.lifecycle === "merged") {
        return { id: remembered, active: false };
      } else if (seen.lifecycle === "active") {
        id = remembered;
        told = seen;
      } else if (!revive) {
        return { id: remembered, active: false };
      } else {
        node = { id: remembered, title: seen.title, lifecycle: seen.lifecycle };
      }
    }
  } else if (node.lifecycle === "active") {
    id = node.id;
  }

  if (id === null) {
    // One that was archived with its file comes back, the same with its edges.
    const said = { title, tags: [], captured: false };
    const made = await graph.edit({ kind: "add_entry", entry_id: entry.id, said });
    if (made === null) return null;
    if (made.node !== null) {
      rememberNode(principal, place, entry.id, made.node);
      id = made.node;
    } else if (node !== null) {
      id = node.id;
    } else {
      const fresh = await freshNode(files, place, entry);
      if (fresh === null) return null;
      rememberNode(principal, place, entry.id, fresh.id);
      if (fresh.lifecycle === "merged") return { id: fresh.id, active: false };
      if (fresh.lifecycle !== "active" && !revive) return { id: fresh.id, active: false };
      id = fresh.id;
    }
  }
  told ??= await graph.told(id);
  if (told === null) return null;
  if (told.lifecycle === "merged" || (told.lifecycle !== "active" && !revive)) {
    return { id, active: false };
  }
  // Any okf:type already on the node (keeper's or a person's own) means the node was stamped or edited:
  // never overwrite its type and never put back a removed okf:integrity mark, on folder, page, or state alike.
  // When okf:type is absent (brand-new node, untouched import placeholder, or an untyped active node
  // indistinguishable from an interrupted add_entry), set okf:integrity first and okf:type second.
  const signs =
    told.has(TYPE) !== undefined
      ? []
      : ([
          [MARK, "untrusted"],
          [TYPE, says],
        ] as const);
  for (const [key, value] of signs) {
    if (told.has(key) === value) continue;
    const edit: GraphEditVm = {
      kind: "set_property",
      node_id: id,
      key,
      value: { kind: "text", value },
    };
    if ((await graph.edit(edit)) === null) return null;
  }
  if (told.title === OUTSIDE_TITLE && title !== OUTSIDE_TITLE) {
    if ((await graph.edit({ kind: "set_title", node_id: id, title })) === null) return null;
  }
  return { id, active: true };
}

/**
 * Ties `node` to each of `about` it does not lead to yet. A target that is gone, archived or merged is let go;
 * a refusal that may pass (target still active) returns `false` so the edge stays owed.
 */
async function tie(graph: Graph, node: string, about: readonly string[]): Promise<boolean> {
  if (!graph.still()) return false;
  const wanted = about.filter((id) => ID.test(id) && id !== node).slice(0, ABOUT_MAX);
  if (wanted.length === 0) return true;
  const there = await graph.leadsTo(node);
  if (!graph.still()) return false;
  let settled = true;
  for (const id of wanted) {
    if (!graph.still()) return false;
    if (there.has(id)) continue;
    const done = await graph.connect(node, id);
    if (!graph.still()) return false;
    if (done) continue;
    // Target missing, archived or merged: let the edge go. Target still active: refusal may pass, keep owed.
    const seen = await graph.told(id);
    if (!graph.still()) return false;
    if (seen === null || seen.lifecycle !== "active") continue;
    if ((await graph.leadsTo(node)).has(id)) continue;
    settled = false;
  }
  return graph.still() && settled;
}

// ── The page and the nodes ──────────────────────────────────────────────────────────────────────

/** What a state's file says that its page repeats; `null` where that cannot be read, or is no saved state. */
async function readOf(
  files: StateFiles,
  place: DrivePlace,
  entry: FileEntry,
  still: () => boolean = () => true,
) {
  const key = fileKey(entry);
  if (saidOfState(key) === undefined) {
    if (isTooLarge(entry)) return null;
    try {
      heardState(key, jsonOf(await textOf(files, entry.id)));
    } catch (error: unknown) {
      if (still()) logSaved("a2ui.page_read", error);
      return null;
    }
  }
  return stateRead(saidOfState(key), place.domain);
}

const fold = (name: string) => name.normalize("NFC").toLowerCase();
const byAge = (a: FileEntry, b: FileEntry) => (a.name === b.name ? 0 : a.name < b.name ? 1 : -1);

/** How often the page is written again where another device did so first. */
const TRIES = 3;

type PageOutcome = "written" | "person" | "pending";

/** Guards every call on `files` so nothing is read or written once `still()` turns false. */
function guardFiles(files: StateFiles, still: () => boolean): StateFiles {
  const ours =
    <A extends unknown[], T>(ask: (...args: A) => Promise<T>) =>
    async (...args: A): Promise<T> => {
      if (!still()) throw new FileRefusal("other", "somebody else is at work");
      const answer = await ask(...args);
      if (!still()) throw new FileRefusal("other", "somebody else is at work");
      return answer;
    };
  return {
    list: ours(files.list),
    folder: ours(files.folder),
    put: ours(files.put),
    bring: ours(files.bring),
    text: ours(files.text),
  };
}

/**
 * Writes the page where it does not say already what is so.
 * `"person"`: somebody made it their own and it stays (counts as there).
 * `"pending"`: the put is waiting, became a conflict copy, or another person took over (not settled yet).
 */
async function writePage(
  files: StateFiles,
  graph: Graph,
  place: DrivePlace,
  folder: string,
  owner: Owner,
): Promise<PageOutcome> {
  const { drive, domain } = place;
  const called = folder.slice(folder.lastIndexOf("/") + 1);
  const path = `${folder}/${pageName(called)}`;
  const propKey = `${owner.principal ?? ""} ${placeKey(place)} ${fold(path)}`;
  let prev: { readonly id: string; readonly revision: string } | null = null;
  for (let again = 1; ; again += 1) {
    if (!owner.still()) return "pending";
    const listed = (await files.list({ drive, path: folder })) ?? [];
    if (!owner.still()) return "pending";
    const saved = listed.filter(({ dir, name }) => !dir && isSavedPanel(name)).sort(byAge);
    const there = listed.find((one) => !one.dir && fold(one.path) === fold(path));
    // If a revisioned put just failed with `changed` and the replica still shows the exact same revision
    // (e.g. an earlier put is waiting locally in the queue), stop immediately instead of retrying 3 times.
    if (prev !== null && there?.id === prev.id && there.revision === prev.revision) {
      return "pending";
    }
    const old = there === undefined ? null : await textOf(files, there.id);
    if (!owner.still()) return "pending";
    if (old === null && saved.length === 0) {
      proposedPages.delete(propKey);
      return "written";
    }
    if (old !== null && !(await isKeepers(old))) {
      if (!owner.still()) return "pending";
      proposedPages.delete(propKey);
      return "person";
    }
    if (!owner.still()) return "pending";
    const states: PageState[] = [];
    for (const entry of saved) {
      if (!owner.still()) return "pending";
      const { name, at } = readFileName(entry.name);
      states.push({
        file: entry.name,
        name,
        at,
        read: await readOf(files, place, entry, owner.still),
      });
    }
    if (!owner.still()) return "pending";
    const originState = states.find(({ read }) => read?.thread)?.read ?? null;
    // Only a file on the person's own drive names its conversation, and only where that drive has a graph.
    const conversation =
      originState?.thread == null || !place.own || !place.hasGraph
        ? null
        : await graph
            .conversation(originState.thread, originState.environment)
            .catch((error: unknown) => {
              if (owner.still()) logSaved("a2ui.page_conversation", error);
              return null;
            });
    if (!owner.still()) return "pending";
    const facts = { domain, title: shownName(called), states, conversation, before: old };
    const text = await pageText(facts, new Date());
    if (!owner.still()) return "pending";
    if (old !== null && samePage(old, text)) {
      proposedPages.delete(propKey);
      return "written";
    }
    const baseRevision = there?.revision ?? "";
    const body = pageBody(text);
    const standing = proposedPages.get(propKey);
    if (standing !== undefined && standing.revision === baseRevision && standing.body === body) {
      return "pending";
    }
    prev = there === undefined ? null : { id: there.id, revision: there.revision };
    const at =
      there === undefined ? { drive, path } : { entry: there.id, expected: there.revision };
    try {
      // keeper's words and an agent's: not the person's own writing.
      const end = await files.put(at, new TextEncoder().encode(text), { written: false });
      if (!owner.still()) return "pending";
      if (end.kind === "saved") {
        proposedPages.delete(propKey);
        return "written";
      }
      if (end.kind === "waiting" && end.proposed) {
        rememberProposal(propKey, baseRevision, body);
      } else {
        proposedPages.delete(propKey);
      }
      return "pending";
    } catch (error: unknown) {
      if (!owner.still()) return "pending";
      const { kind } = refusalOf(error);
      if (again >= TRIES || (kind !== "changed" && kind !== "exists")) throw error;
    }
  }
}

export interface Followed {
  /** The page says what is so, or somebody made it their own. */
  readonly page: boolean;
  /** Every node that was asked for stands, with its edges. */
  readonly nodes: boolean;
}

async function followOnce(
  core: Core,
  rawFiles: StateFiles,
  place: DrivePlace,
  folder: string,
  asked: readonly string[],
  owner: Owner,
): Promise<Followed> {
  if (owner.principal === null || !owner.still() || !place.writable) {
    return { page: false, nodes: false };
  }
  const principal = owner.principal;
  const { drive } = place;
  const files = guardFiles(rawFiles, owner.still);
  const graph = graphOf(core, place, owner.still);
  const page = await writePage(files, graph, place, folder, owner).then(
    (outcome) => outcome !== "pending",
    (error: unknown) => {
      if (owner.still()) logSaved("a2ui.page", error);
      return false;
    },
  );
  if (!owner.still()) return { page: false, nodes: false };
  if (!place.hasGraph) return { page, nodes: true };
  let nodes = true;
  try {
    const listed = (await files.list({ drive, path: folder })) ?? [];
    if (!owner.still()) return { page: false, nodes: false };
    const states = listed.filter(({ dir, name }) => !dir && isSavedPanel(name));
    // By itself keeper makes what this device owes, and on a drive that is the person's alone what is missing.
    const wanted = states.filter(
      (entry) =>
        asked.includes(entry.id) ||
        owedOf(entry.id, owner.principal) !== undefined ||
        (place.own && isUntold(entry)),
    );
    if (wanted.length === 0) return { page, nodes };
    const above = (await files.list({ drive, path: PANELS_FOLDER })) ?? [];
    if (!owner.still()) return { page: false, nodes: false };
    const dir = above.find((one) => one.dir && fold(one.path) === fold(folder));
    const title = shownName(folder.slice(folder.lastIndexOf("/") + 1));
    // The folder first: what lies in it is held by its node.
    const folderNode =
      dir === undefined
        ? null
        : await nodeFor(graph, files, place, dir, title, "Panel", principal, false);
    if (!owner.still()) return { page: false, nodes: false };
    if (folderNode === null) return { page, nodes: false };
    if (!folderNode.active) {
      // The person archived the folder's node: make no new node in this folder (add_entry for a new file would
      // cause way() to mint a second unmarked Collection node). Undo still revives a state that already has a node.
      for (const entry of wanted) {
        if (!owner.still()) return { page: false, nodes: false };
        const owed = owedOf(entry.id, principal);
        const existingId = entry.node?.id ?? knownNodeOf(place, entry.id, principal);
        const revive = owed?.revive === true;
        if (revive && existingId !== null) {
          const seen = await graph.told(existingId);
          if (!owner.still()) return { page: false, nodes: false };
          if (seen !== null && seen.lifecycle === "archived") {
            const back = await nodeFor(
              graph,
              files,
              place,
              entry,
              readFileName(entry.name).name,
              "Panel state",
              principal,
              true,
            );
            if (!owner.still()) return { page: false, nodes: false };
            if (back === null) {
              nodes = false;
              continue;
            }
          }
        }
        const latest = owedOf(entry.id, principal);
        if (owner.still() && page && latest !== undefined && (revive || !latest.revive)) {
          paid(entry.id, principal);
        }
      }
      return { page, nodes };
    }
    const own = pageName(folder.slice(folder.lastIndexOf("/") + 1));
    const text = listed.find((one) => !one.dir && fold(one.name) === fold(own));
    const pageNode =
      text === undefined
        ? null
        : await nodeFor(graph, files, place, text, title, "Panel", principal, false);
    if (!owner.still()) return { page: false, nodes: false };
    nodes = pageNode !== null;
    for (const entry of wanted) {
      if (!owner.still()) return { page: false, nodes: false };
      const owed = owedOf(entry.id, principal);
      const revive = owed?.revive === true;
      const node = await nodeFor(
        graph,
        files,
        place,
        entry,
        readFileName(entry.name).name,
        "Panel state",
        principal,
        revive,
      );
      if (!owner.still()) return { page: false, nodes: false };
      if (node === null) {
        nodes = false;
        continue;
      }
      const about: readonly string[] = owed?.about ?? [];
      const stateTied = !node.active || (await tie(graph, node.id, about));
      if (!owner.still()) return { page: false, nodes: false };
      const pageTied = !pageNode?.active || (await tie(graph, pageNode.id, about));
      if (!owner.still()) return { page: false, nodes: false };
      if (!stateTied || !pageTied) {
        nodes = false;
        continue;
      }
      // Owed until the page (including one left alone as the person's own), its node and every edge stand whole.
      // Re-read owed before clearing so a concurrent Undo (revive: true) is never wiped by an earlier save follow-up.
      const latest = owedOf(entry.id, owner.principal);
      const stillSameOwed =
        latest !== undefined &&
        (revive || !latest.revive) &&
        latest.about.every((id) => about.includes(id));
      if (owner.still() && page && pageNode !== null && stillSameOwed) {
        paid(entry.id, owner.principal);
      }
    }
    return { page, nodes };
  } catch (error: unknown) {
    if (owner.still()) logSaved("a2ui.nodes", error);
    return { page: owner.still() && page, nodes: false };
  }
}

/** One folder at a time, whoever asks: a save, a rename, a removal, an `Undo` or an opened list. */
const running = new Map<string, Promise<unknown>>();

function inFolder<T>(place: DrivePlace, folder: string, run: () => Promise<T>): Promise<T> {
  const key = `${placeKey(place)} ${fold(folder)}`;
  const mine = (running.get(key) ?? Promise.resolve()).then(run, run);
  running.set(key, mine);
  void mine.finally(() => {
    if (running.get(key) === mine) running.delete(key);
  });
  return mine;
}

/**
 * Writes the page of `folder` and makes the nodes that are missing. `asked`: states whose nodes are wanted whatever
 * keeper would do by itself, as after a save or an `Undo`. Never throws.
 */
export function panelFollows(
  core: CoreClient,
  place: DrivePlace,
  folder: string,
  asked: readonly string[] = [],
  files?: StateFiles,
  owner: Owner = ownerNow(),
): Promise<Followed> {
  if (owner.principal === null || !owner.still() || !place.writable) {
    return Promise.resolve({ page: false, nodes: false });
  }
  const driveFiles =
    files ??
    pageFiles(core, { server: place.server, domain: place.domain }, undefined, owner.still);
  return inFolder(place, folder, () => followOnce(core, driveFiles, place, folder, asked, owner));
}

async function applyNodeChange(
  core: Core,
  place: DrivePlace,
  node: string | null,
  to: { readonly title: string } | "gone",
  owner: Owner,
  entryId?: string,
  folder?: string,
): Promise<boolean> {
  if (owner.principal === null || !owner.still()) return false;
  let id = node;
  if (id === null && entryId !== undefined) {
    id = knownNodeOf(place, entryId, owner.principal);
    if (id === null && folder !== undefined) {
      const listed =
        (await pageFiles(
          core,
          { server: place.server, domain: place.domain },
          undefined,
          owner.still,
        ).list({
          drive: place.drive,
          path: folder,
        })) ?? [];
      if (!owner.still()) return false;
      const found = listed.find((one) => one.id === entryId)?.node;
      if (found?.lifecycle === "active") {
        rememberNode(owner.principal, place, entryId, found.id);
        id = found.id;
      }
    }
  }
  if (!owner.still()) return false;
  if (id === null) return true;
  const graph = graphOf(core, place, owner.still);
  const edit: GraphEditVm =
    to === "gone"
      ? { kind: "archive_node", node_id: id }
      : { kind: "set_title", node_id: id, title: to.title };
  if ((await graph.edit(edit)) !== null) return true;
  if (!owner.still()) return false;
  // Real Rust refuses set_title when the node already holds that title, and archive_node when already archived/gone.
  const seen = await graph.told(id);
  if (!owner.still()) return false;
  if (to === "gone") return seen === null || seen.lifecycle !== "active";
  return seen !== null && seen.title === to.title.trim();
}

/**
 * Of a state's node: what a new name or a removal of its file changes. `false`: the graph did not take it.
 * When `at` names the folder, serializes with `panelFollows` for that folder and resolves a late-arriving node.
 */
export async function nodeChanged(
  core: Core,
  place: DrivePlace,
  node: string | null,
  to: { readonly title: string } | "gone",
  at?: { readonly folder: string; readonly entryId?: string },
  owner: Owner = ownerNow(),
): Promise<boolean> {
  if (owner.principal === null || !owner.still() || !place.writable || !place.hasGraph) {
    return false;
  }
  const run = async () => {
    if (!owner.still()) return false;
    try {
      return await applyNodeChange(core, place, node, to, owner, at?.entryId, at?.folder);
    } catch (error: unknown) {
      if (owner.still()) logSaved("a2ui.node_changed", error);
      return false;
    }
  };
  return at === undefined ? run() : inFolder(place, at.folder, run);
}
