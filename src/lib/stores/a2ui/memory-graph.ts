/**
 * An in-memory graph beside a {@link MemoryDrive}, behind the operations `panel-nodes.ts` asks for: a node for each
 * entry, told by its entry, the folders above it with it; for the tests of saved panels and the dev page only.
 *
 * Strict like real Rust (`keeper-graph` / `keeper-files`):
 * - Newly queued `add_entry` / `set_title` / `archive_node` / `connect` edits live in the local overlay and do NOT
 *   appear in `files.ls` (`showNodes`) or `graph.cypher` until {@link MemoryGraph.settle} runs (simulating accepted
 *   `kg_file_refs` / `kg_nodes` / `kg_edges` sync).
 * - `add_entry` for a new entry walks parent folders and checks whether each folder's bound node is *active*
 *   (`way()` / `made_folders()` in `entry_edits/mod.rs`); an archived folder node causes a second unmarked `Collection`
 *   node to be created.
 * - `set_title` refuses empty or unchanged titles (`plan.rs:183`).
 * - `graph.view_node` and `graph.river` throw `CoreError` (`NOT_FOUND` / `unknown_domain`) for unknown nodes or wrong
 *   domains, and `graph.river` / `graph.cypher` filter archived nodes.
 */
import type { CoreClient } from "@/lib/core";
import type { GraphEditVm } from "@/lib/core/gen/operations";
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import { MEMORY_SERVER, type MemoryDrive } from "@/lib/stores/a2ui/memory-drive";
import { isSavedPanel } from "@/lib/stores/a2ui/saved-names";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";

/**
 * Test/study helper: settles both Rust identity mirrors for `actorId`, or resets them to unsettled/pending when
 * `actorId === null` (`"nobody"` settles as unpaired).
 */
export function setPrincipalForTest(actorId: string | null, server = MEMORY_SERVER): void {
  if (actorId === null) {
    accountStore.setState({
      vm: NO_ACCOUNT,
      mirrorStatus: "pending",
      awaitingSubscription: true,
      mirrorRetryNonce: 0,
    });
    hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
    return;
  }
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  accountStore.getState().setSubscribedVm({
    ...NO_ACCOUNT,
    configured: false,
    state: "none",
    revision: 1,
  });
  hqHolderStore
    .getState()
    .setHolder(
      actorId === "nobody"
        ? { kind: "nobody" }
        : { kind: "person", server, actorId, clientId: `${actorId}-c1` },
    );
}

export interface MemoryNode {
  readonly id: string;
  readonly entry: string | null;
  readonly kind: "Collection" | "Resource";
  title: string;
  active: boolean;
  readonly properties: Record<string, string>;
}

interface ReplicaNode {
  title: string;
  active: boolean;
}

export type GraphMood = "well" | "refuse" | "fail" | "refuse_connect";

export interface MemoryGraph {
  /** The drive's client, with the graph's operations. */
  readonly client: CoreClient;
  readonly nodes: readonly MemoryNode[];
  /** `[from, to]` of every edge `okf:links_to`, by node. */
  readonly links: readonly (readonly [string, string])[];
  /** The node of the entry at `path` (from the local overlay + replica). */
  nodeAt(path: string): MemoryNode | undefined;
  /** A node already accepted in the replica, as somebody else or the drive's import made it. */
  add(node: Partial<MemoryNode> & { readonly id: string }): MemoryNode;
  /** Syncs queued local overlay edits into `files.ls` (`kg_file_refs`). */
  settle(): void;
  /** The file(s) of the conversation `thread`: `[nodeId, part, environment]`. */
  setConversation(
    thread: string,
    rows: readonly (readonly [string, unknown, string | null])[],
  ): void;
  /** Whether unqualified `:links_to` in Cypher fails as ambiguous (`Found::Many`). */
  setAmbiguousLinks(ambiguous: boolean): void;
  /** `refuse`: every edit is answered with a no; `refuse_connect`: only `connect` is refused; `fail`: throws UNAVAILABLE. */
  setMood(mood: GraphMood): void;
}

const coreError = (code: string, reason: string, message = reason): CoreError & Error =>
  Object.assign(new Error(message), { code, reason, retryable: false }) as CoreError & Error;

const unknownDomain = () => coreError("NOT_FOUND", "unknown_domain", "unknown_domain");

export function createMemoryGraph(
  drive: MemoryDrive,
  domain: string,
  options?: { readonly autoSettle?: boolean },
): MemoryGraph {
  const autoSettle = options?.autoSettle ?? false;
  const nodes: MemoryNode[] = [];
  /** Accepted replica state visible to `files.ls` (`kg_file_refs`) and `graph.cypher`, keyed by node id. */
  const replica = new Map<string, ReplicaNode>();
  const links: [string, string][] = [];
  /** Accepted replica edges visible to `graph.cypher` (`kg_edges`). */
  const replicaLinks: [string, string][] = [];
  const conversations = new Map<string, readonly (readonly [string, unknown, string | null])[]>();
  let mood: GraphMood = "well";
  let ambiguousLinks = false;
  const of = (entry: string): MemoryNode | undefined => {
    let latest: MemoryNode | undefined;
    for (const node of nodes) {
      if (node.entry !== entry) continue;
      if (node.active) return node;
      latest = node;
    }
    return latest;
  };
  const byId = (id: string) => nodes.find((node) => node.id === id);

  const settle = () => {
    for (const node of nodes) {
      replica.set(node.id, { title: node.title, active: node.active });
    }
    replicaLinks.length = 0;
    for (const edge of links) replicaLinks.push(edge);
  };

  drive.showNodes((entry) => {
    const node = of(entry);
    if (node === undefined) return undefined;
    const synced = replica.get(node.id);
    if (synced === undefined) return undefined;
    return {
      id: node.id,
      title: synced.title,
      lifecycle: synced.active ? "active" : "archived",
    };
  });

  const addNode = (
    node: Partial<MemoryNode> & { readonly id: string },
    synced: boolean,
  ): MemoryNode => {
    const whole: MemoryNode = {
      ...{ entry: null, kind: "Resource" as const, title: node.id, active: true, properties: {} },
      ...node,
    };
    nodes.push(whole);
    if (synced) replica.set(whole.id, { title: whole.title, active: whole.active });
    return whole;
  };
  const add: MemoryGraph["add"] = (node) => addNode(node, true);

  const no = (sentence: string) => ({ ok: false, kept: false, sentence });
  const yes = (more: object = {}) => ({ ok: true, kept: true, sentence: "Saved.", ...more });
  const place = (entry: string, title?: string): MemoryNode | null => {
    const at = drive.at(domain, entry);
    if (at === null) return null;
    const above = at.path.slice(0, Math.max(0, at.path.lastIndexOf("/")));
    const holder = above === "" ? null : drive.idAt(domain, above);
    if (holder !== null && !of(holder)?.active) place(holder);
    const name = at.path.slice(at.path.lastIndexOf("/") + 1);
    const outside = !at.dir && (isSavedPanel(name) || /\.panel\.md$/i.test(name));
    return addNode(
      {
        id: `node-${nodes.length + 1}`,
        entry,
        kind: at.dir ? "Collection" : "Resource",
        title: title ?? name,
        properties: outside ? { "okf:integrity": "untrusted" } : {},
      },
      autoSettle,
    );
  };
  const edited = (edit: GraphEditVm) => {
    if (mood === "refuse") return no("The server refused it.");
    switch (edit.kind) {
      case "add_entry": {
        const there = of(edit.entry_id);
        if (there?.active) return { ...yes(), kept: false };
        if (there !== undefined) {
          there.active = true;
          if (autoSettle) replica.set(there.id, { title: there.title, active: true });
          return yes();
        }
        const title = edit.said?.title;
        const made = place(edit.entry_id, typeof title === "string" ? title : undefined);
        return made === null
          ? no("This item is not in this device's copy of the drive yet: try again in a moment.")
          : yes({ created_node: made.id });
      }
      case "set_property": {
        const node = byId(edit.node_id);
        if (!node?.active || edit.value.kind !== "text") return no("This node is archived.");
        if (node.properties[edit.key] === edit.value.value)
          return no("It already holds that value.");
        node.properties[edit.key] = edit.value.value;
        return yes();
      }
      case "set_title": {
        const node = byId(edit.node_id);
        if (!node?.active) return no("This node is archived.");
        const title = edit.title.trim();
        if (title === "") return no("A node needs a title.");
        if (title === node.title) return no("That is already its title.");
        node.title = title;
        if (autoSettle) replica.set(node.id, { title: node.title, active: node.active });
        return yes();
      }
      case "archive_node": {
        const node = byId(edit.node_id);
        if (!node?.active) return no("This node is already archived.");
        node.active = false;
        if (autoSettle) replica.set(node.id, { title: node.title, active: false });
        return yes();
      }
      case "connect": {
        if (mood === "refuse_connect") return no("The server refused it.");
        const to = edit.target.kind === "existing" ? edit.target.id : "";
        const held = links.some(([a, b]) => a === edit.node_id && b === to);
        if (held) return no("They are already connected this way.");
        if (!byId(edit.node_id)?.active || !byId(to)?.active) return no("This node is not here.");
        const edge: [string, string] = [edit.node_id, to];
        links.push(edge);
        if (autoSettle) replicaLinks.push(edge);
        return yes();
      }
      default:
        return no(`${edit.kind} is not done here`);
    }
  };
  const cypher = (query: string) => {
    if (ambiguousLinks && /\[:links_to\]/.test(query)) {
      return { problem: { message: "links_to is ambiguous" }, rows: [] };
    }
    const from = /a\.id = '([^']+)'/.exec(query)?.[1];
    if (from !== undefined) {
      const active = replicaLinks
        .filter(([a, b]) => a === from && replica.get(a)?.active && replica.get(b)?.active)
        .map(([, b]) => [b]);
      return { problem: null, rows: active.map((row) => row.map((value) => ({ value }))) };
    }
    const thread = /t3_thread = '([^']+)'/.exec(query)?.[1] ?? "";
    const found = (conversations.get(thread) ?? []).filter(([id]) => {
      const existing = byId(id);
      return existing === undefined || replica.get(id)?.active === true;
    });
    return { problem: null, rows: found.map((row) => row.map((value) => ({ value }))) };
  };
  const checkTarget = (target: { readonly domain?: string } | undefined) => {
    if (target?.domain !== domain) throw unknownDomain();
  };
  const operations: Record<string, (input: never) => unknown> = {
    "graph.edit": ({ target, edit }: { target?: { domain?: string }; edit: GraphEditVm }) => {
      checkTarget(target);
      return edited(edit);
    },
    "graph.view_node": ({ target, node: id }: { target?: { domain?: string }; node: string }) => {
      checkTarget(target);
      const node = byId(id);
      if (node === undefined) throw unknownDomain();
      const properties = Object.entries(node.properties).map(([key, value]) => ({ key, value }));
      return {
        ok: true,
        lifecycle: node.active ? "active" : "archived",
        node: { id, title: node.title, kind: node.kind },
        properties,
      };
    },
    "link.resolve": ({ link }: { link: string }) => {
      const [, at, id] = /^keeper:\/\/d\/([a-z0-9]+)\/node\/(.+)$/.exec(link) ?? [];
      return { kind: "node", server: MEMORY_SERVER, domain: at, node: id };
    },
    "graph.river": ({ target, focus }: { target?: { domain?: string }; focus: string }) => {
      checkTarget(target);
      const node = byId(focus);
      if (node === undefined || !node.active) throw unknownDomain();
      return {
        ok: true,
        selected: { id: node.id, title: node.title, kind: node.kind },
        path: [],
      };
    },
    "graph.cypher": ({ target, query }: { target?: { domain?: string }; query: string }) => {
      checkTarget(target);
      return cypher(query);
    },
  };
  const client = {
    async call(operation: string, input: unknown) {
      const answer = operations[operation];
      if (answer === undefined) return drive.client.call(operation as never, input as never);
      if (mood === "fail") throw coreError("UNAVAILABLE", "unanswered", "unanswered");
      return answer(input as never);
    },
    watch: drive.client.watch,
  } as unknown as CoreClient;
  return {
    client,
    nodes,
    links,
    nodeAt: (path) => of(drive.idAt(domain, path) ?? ""),
    add,
    settle,
    setConversation: (thread, rows) => void conversations.set(thread, rows),
    setAmbiguousLinks(ambiguous) {
      ambiguousLinks = ambiguous;
    },
    setMood(to) {
      mood = to;
    },
  };
}
