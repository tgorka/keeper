/**
 * An in-memory graph beside a {@link MemoryDrive}, behind the operations `panel-nodes.ts` asks for: a node for each
 * entry, told by its entry, the folders above it with it; for the tests of saved panels and the dev page only.
 */
import type { CoreClient } from "@/lib/core";
import type { GraphEditVm } from "@/lib/core/gen/operations";
import { MEMORY_SERVER, type MemoryDrive } from "@/lib/stores/a2ui/memory-drive";
import { isSavedPanel } from "@/lib/stores/a2ui/saved-names";

export interface MemoryNode {
  readonly id: string;
  readonly entry: string | null;
  readonly kind: "Collection" | "Resource";
  title: string;
  active: boolean;
  readonly properties: Record<string, string>;
}

export interface MemoryGraph {
  /** The drive's client, with the graph's operations. */
  readonly client: CoreClient;
  readonly nodes: readonly MemoryNode[];
  /** `[from, to]` of every edge `okf:links_to`, by node. */
  readonly links: readonly (readonly [string, string])[];
  /** The node of the entry at `path`. */
  nodeAt(path: string): MemoryNode | undefined;
  /** A node as somebody else, or the drive's import, makes it. */
  add(node: Partial<MemoryNode> & { readonly id: string }): MemoryNode;
  /** The file of the conversation `thread`. */
  setConversation(thread: string, rows: readonly (readonly [string, number, string])[]): void;
  /** `refuse`: every edit is answered with a no; `fail`: no question is answered at all. */
  setMood(mood: "well" | "refuse" | "fail"): void;
}

export function createMemoryGraph(drive: MemoryDrive, domain: string): MemoryGraph {
  const nodes: MemoryNode[] = [];
  const links: [string, string][] = [];
  const conversations = new Map<string, readonly (readonly [string, number, string])[]>();
  let mood: "well" | "refuse" | "fail" = "well";
  const of = (entry: string) => nodes.find((node) => node.entry === entry);
  const byId = (id: string) => nodes.find((node) => node.id === id);
  drive.showNodes((entry) => {
    const node = of(entry);
    if (node === undefined) return undefined;
    const { id, title, active } = node;
    return { id, title, lifecycle: active ? "active" : "archived" };
  });
  const add: MemoryGraph["add"] = (node) => {
    const whole = {
      ...{ entry: null, kind: "Resource" as const, title: node.id, active: true, properties: {} },
      ...node,
    };
    nodes.push(whole);
    return whole;
  };
  const no = (sentence: string) => ({ ok: false, kept: false, sentence });
  const yes = (more: object = {}) => ({ ok: true, kept: true, sentence: "Saved.", ...more });
  const place = (entry: string, title?: string): MemoryNode | null => {
    const at = drive.at(domain, entry);
    if (at === null) return null;
    const above = at.path.slice(0, Math.max(0, at.path.lastIndexOf("/")));
    const holder = above === "" ? null : drive.idAt(domain, above);
    if (holder !== null && of(holder) === undefined) place(holder);
    const name = at.path.slice(at.path.lastIndexOf("/") + 1);
    const outside = !at.dir && (isSavedPanel(name) || /\.panel\.md$/i.test(name));
    return add({
      id: `node-${nodes.length + 1}`,
      entry,
      kind: at.dir ? "Collection" : "Resource",
      title: title ?? name,
      properties: outside ? { "okf:integrity": "untrusted" } : {},
    });
  };
  const edited = (edit: GraphEditVm) => {
    if (mood === "refuse") return no("The server refused it.");
    switch (edit.kind) {
      case "add_entry": {
        const there = of(edit.entry_id);
        if (there?.active) return { ...yes(), kept: false };
        if (there !== undefined) {
          there.active = true;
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
        node.title = edit.title;
        return yes();
      }
      case "archive_node": {
        const node = byId(edit.node_id);
        if (!node?.active) return no("This node is already archived.");
        node.active = false;
        return yes();
      }
      case "connect": {
        const to = edit.target.kind === "existing" ? edit.target.id : "";
        const held = links.some(([a, b]) => a === edit.node_id && b === to);
        if (held) return no("They are already connected this way.");
        if (!byId(edit.node_id)?.active || !byId(to)?.active) return no("This node is not here.");
        links.push([edit.node_id, to]);
        return yes();
      }
      default:
        return no(`${edit.kind} is not done here`);
    }
  };
  const asked = (query: string): readonly (readonly unknown[])[] => {
    const from = /a\.id = '([^']+)'/.exec(query)?.[1];
    if (from !== undefined) return links.filter(([a]) => a === from).map(([, b]) => [b]);
    return conversations.get(/t3_thread = '([^']+)'/.exec(query)?.[1] ?? "") ?? [];
  };
  const operations: Record<string, (input: never) => unknown> = {
    "graph.edit": ({ edit }: { edit: GraphEditVm }) => edited(edit),
    "graph.view_node": ({ node: id }: { node: string }) => {
      const node = byId(id);
      if (node === undefined) return { ok: false };
      const properties = Object.entries(node.properties).map(([key, value]) => ({ key, value }));
      return { ok: true, node: { id, title: node.title, kind: node.kind }, properties };
    },
    "link.resolve": ({ link }: { link: string }) => {
      const [, at, id] = /^keeper:\/\/d\/([a-z0-9]+)\/node\/(.+)$/.exec(link) ?? [];
      return { kind: "node", server: MEMORY_SERVER, domain: at, node: id };
    },
    "graph.river": ({ focus }: { focus: string }) => {
      const node = byId(focus);
      return node === undefined
        ? { ok: false }
        : { ok: true, selected: { id: node.id, title: node.title, kind: node.kind }, path: [] };
    },
    "graph.cypher": ({ query }: { query: string }) => ({
      problem: null,
      rows: asked(query).map((row) => row.map((value) => ({ value }))),
    }),
  };
  const client = {
    async call(operation: string, input: unknown) {
      const answer = operations[operation];
      if (answer === undefined) return drive.client.call(operation as never, input as never);
      if (mood === "fail") throw Object.assign(new Error("unanswered"), { code: "UNAVAILABLE" });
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
    setConversation: (thread, rows) => void conversations.set(thread, rows),
    setMood(to) {
      mood = to;
    },
  };
}
