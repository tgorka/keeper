/**
 * The drives of modules with things waiting in their inboxes (graph-modules E04, `?river=inbox`), and
 * the files half of them: `files.ls`, `files.get`, `files.put` and `files.move` over the nodes of
 * `dev/river-fixture.ts`, and the edits that put an entry on the map, hold it where it lies, file it and
 * take that back.
 * An entry's id is its node's after `e-`; one no edit has placed yet is on the drive alone.
 *
 * It is a fixture: the contract is `keeper-files`' `module.rs` and `keeper-graph`'s `entry_edits.rs`.
 */
import type {
  GraphCypherCellVm,
  GraphEditVm,
  GraphRiverNodeVm,
  GraphVersionEditVm,
} from "@/lib/core/gen/operations";
import type { GraphFiledVm } from "@/lib/ipc/gen/GraphFiledVm";
import {
  findNodes,
  growRiver,
  MODULE_IDS,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverHolder,
  riverNode,
  riverRevision,
  shapeRiver,
  TEAM_DOMAIN,
  TEAM_IDS,
  viewNode,
} from "./river-fixture";

/** What the drive holds beside its nodes: a file's name and time, and one no node stands for yet. */
interface Held {
  name: string;
  atMs: number;
  /** The folder it lies in, by node: a move changes it before the map follows. */
  parent: string;
  domain: string;
}

const HELD = new Map<string, Held>();
const TARGETS = new Map<string, string>();
/** The top folder of each drive's files. */
const TOPS: Record<string, string> = {
  [RIVER_DOMAIN.domain]: RIVER_IDS.root,
  [TEAM_DOMAIN.domain]: TEAM_IDS.folder,
};
const HOUR = 3_600_000;
let made = 0;

export function shapeInbox(): void {
  shapeRiver();
  HELD.clear();
  TARGETS.clear();
  const now = Date.now();
  const wait = (
    { domain }: { domain: string },
    inbox: string,
    items: [string, string, number, string?][],
  ) => {
    for (const name of ["new", "progress", "review"])
      growRiver.folder(`${inbox}-${name}`, name, inbox);
    for (const [list, name, hours, target] of items) {
      const id = `w-${name.replace(/\W+/g, "-").toLowerCase()}`;
      const parent = `${inbox}-${list}`;
      growRiver.file(parent, id, name.replace(/\.md$/, ""), undefined);
      HELD.set(id, { name, atMs: now - hours * HOUR, parent, domain });
      if (target !== undefined) TARGETS.set(id, target);
    }
  };
  wait(RIVER_DOMAIN, "m-inbox", [
    ["new", "Ferry times.md", 1, "m-journal"],
    ["new", "A thought on the walk home.md", 5],
    ["new", "harbor-map.png", 30, MODULE_IDS.media],
    ["progress", "Pier survey, second draft.md", 3, MODULE_IDS.wiki],
    ["review", "What the pilots said, summed up.md", 2, "m-study"],
  ]);
  wait(TEAM_DOMAIN, "mt-inbox", [
    ["new", "Notes of the call.md", 4, "mt-product"],
    ["progress", "Brand voice.md", 48, "mt-product"],
  ]);
}

/**
 * `?river=variants`: the same drives with a folder of offers in the private one, three files of which one has
 * two variants (graph-modules E09 S3).
 */
export function shapeVariants(): void {
  shapeInbox();
  const { domain } = RIVER_DOMAIN;
  growRiver.folder("m-offers", "Offers", MODULE_IDS.wiki);
  for (const [id, name] of [
    ["o-offer", "Harbor offer.md"],
    ["o-ana", "Harbor offer for Ana.md"],
    ["o-ferry", "Harbor offer for the ferry line.md"],
    ["o-prices", "Prices.md"],
    ["o-terms", "Terms.md"],
  ]) {
    growRiver.file("m-offers", id, name.replace(/\.md$/, ""), undefined);
    HELD.set(id, { name, atMs: Date.now() - HOUR, parent: "m-offers", domain });
  }
  growRiver.variant("o-ana", "o-offer");
  growRiver.variant("o-ferry", "o-offer");
}

const nameOf = (id: string): string => HELD.get(id)?.name ?? riverNode(id)?.title ?? "";
const parentOf = (id: string): string | undefined => HELD.get(id)?.parent ?? riverHolder(id);

function pathOf(id: string, domain: string): string {
  const names: string[] = [];
  for (
    let at: string | undefined = id;
    at !== undefined && at !== TOPS[domain];
    at = parentOf(at)
  ) {
    names.unshift(nameOf(at));
  }
  return names.join("/");
}

const isFolder = (id: string): boolean => riverNode(id)?.collection === true;

function entry(id: string, domain: string) {
  const node = riverNode(id);
  return {
    id: `e-${id}`,
    drive: "main",
    name: nameOf(id),
    path: pathOf(id, domain),
    kind: isFolder(id) ? "dir" : "file",
    parent_id: `e-${id === TOPS[domain] ? id : parentOf(id)}`,
    mtime_ms: HELD.get(id)?.atMs ?? null,
    node:
      node === undefined
        ? null
        : { id, kind: "Resource", title: node.title, lifecycle: "active", titleGenerated: false },
  };
}

/** Everything that lies in folder `id`, a file no node stands for yet among it. */
function inside(id: string, domain: string): string[] {
  const members = (riverNode(id)?.members ?? []).filter((one) => parentOf(one) === id);
  const others = [...HELD].flatMap(([one, held]) => (held.parent === id ? [one] : []));
  return [...new Set([...members, ...others])].filter((one) => nameOf(one) !== "" && domain !== "");
}

function folderAt(path: string, domain: string): string {
  return path
    .split("/")
    .filter((name) => name !== "")
    .reduce((at, name) => {
      const found = inside(at, domain).find((one) => isFolder(one) && nameOf(one) === name);
      if (found === undefined)
        throw { code: "NOT_FOUND", reason: "not_found", message: "not found" };
      return found;
    }, TOPS[domain]);
}

const cut = (path: string): [string, string] => {
  const at = path.lastIndexOf("/");
  return [path.slice(0, Math.max(0, at)), path.slice(at + 1)];
};

const cell = (node: GraphRiverNodeVm): GraphCypherCellVm => ({
  kind: "node",
  nodes: [{ node, incoming: 0, path: [], collection: null }],
  relations: [],
  text: node.title,
  value: null,
});

function edit(change: GraphEditVm, domain: string): unknown {
  const kept = { ok: true, kept: true, request_id: "req-inbox", sentence: "Saved." };
  if (change.kind === "add_entry") {
    const id = change.entry_id.slice(2);
    const held = HELD.get(id);
    if (held === undefined) return undefined;
    growRiver.file(held.parent, id, held.name.replace(/\.md$/, ""), undefined);
    if (change.target != null) TARGETS.set(id, change.target);
    return { ...kept, created_node: id };
  }
  if (change.kind === "file_entry" || change.kind === "unfile_entry") {
    const id = change.entry_id.slice(2);
    const node = riverNode(id);
    const held = HELD.get(id);
    if (node === undefined || held === undefined) return undefined;
    growRiver.move(id, held.parent);
    if (change.kind === "unfile_entry") {
      const filed = change.filed as GraphFiledVm | undefined;
      const [target] = filed?.targets ?? [];
      if (target !== undefined) TARGETS.set(id, target);
      node.title = filed?.was.title ?? node.title;
      node.tags = filed?.was.tags ?? [];
      return { ...kept, created_node: null };
    }
    const target = TARGETS.get(id);
    TARGETS.delete(id);
    const was = { title: node.title, tags: node.tags ?? [], properties: {} };
    // What its text says: a page of the harbour's, whatever it is.
    const text = /\.md$/.test(held.name)
      ? { title: `${node.title}, as told`, tags: ["harbor"] }
      : {};
    Object.assign(node, text);
    const gave = { tags: [], properties: {}, ...text };
    const filed = { was, gave, targets: target === undefined ? [] : [target], made: [], had: [] };
    return { ...kept, created_node: null, filed };
  }
  if (change.kind === "hold_entry") {
    const at = parentOf(change.node_id);
    if (at !== undefined) growRiver.move(change.node_id, at);
    return { ...kept, created_node: null };
  }
  return domain === "" ? kept : undefined;
}

/** What `operation` answers here; `undefined` leaves it to the river's own fixture. */
export function inboxCall(operation: string, raw: unknown): unknown {
  const input = raw as Record<string, unknown> & { target: { domain: string; server: string } };
  const domain = input.target?.domain ?? "";
  switch (operation) {
    case "graph.view_node": {
      const id = String(input.node);
      const answer = viewNode({ target: input.target, node: id });
      if (!isFolder(id) || (id !== TOPS[domain] && pathOf(id, domain) === "")) return answer;
      const value = `files:${domain}/e-${id}`;
      const property = { key: "okf:directory", display: value, value, kind: "text" as const };
      return {
        ...answer,
        properties: [...answer.properties, { ...property, editable: false, lock: "source" }],
      };
    }
    case "graph.find":
      if (input.kind !== "Vocabulary") return undefined;
      return { ok: true, domain, revision: riverRevision(), groups: [], count: 1, next: null };
    case "graph.cypher": {
      if (!String(input.query).includes("keeper:target")) return undefined;
      const vm = (id: string) => viewNode({ target: input.target, node: id }).node;
      const rows = [...TARGETS]
        .filter(([item]) => HELD.get(item)?.domain === domain && riverNode(item) !== undefined)
        .map(([item, place]) => [cell(vm(item)), cell(vm(place))]);
      return {
        ok: true,
        domain,
        revision: riverRevision(),
        columns: ["item", "place"],
        rows,
        elapsed_ms: 1,
        truncated: false,
      };
    }
    case "graph.edit":
      return edit(input.edit as GraphEditVm, domain);
    case "files.drives":
      return { drives: [{ name: "main", root_id: `e-${TOPS[domain]}` }] };
    case "files.ls": {
      const id = String(input.entry).slice(2);
      const entries = inside(id, domain).map((one) => entry(one, domain));
      return { folder: entry(id, domain), entries };
    }
    case "files.get":
      return { file: "/cache" };
    case "files.put": {
      if (input.entry != null) return { outcome: "accepted", entry_id: input.entry };
      const [folder, name] = cut(String(input.path));
      made += 1;
      const id = `made-${made}`;
      HELD.set(id, { name, atMs: Date.now(), parent: folderAt(folder, domain), domain });
      return { outcome: "accepted", entry_id: `e-${id}` };
    }
    case "files.copy": {
      const beside = String(input.beside ?? input.entry).slice(2);
      const parent = parentOf(beside) ?? "";
      const name = String(input.name);
      const same = (one: string) => nameOf(one).toLowerCase() === name.toLowerCase();
      if (inside(parent, domain).some(same)) return { outcome: "taken" };
      made += 1;
      const id = `made-${made}`;
      HELD.set(id, { name, atMs: Date.now(), parent, domain });
      return { outcome: "copied", entry_id: `e-${id}`, path: pathOf(id, domain) };
    }
    case "graph.edit_version": {
      const edit = input.edit as GraphVersionEditVm;
      if (edit.kind !== "variant") return undefined;
      const id = edit.entry_id.slice(2);
      const held = HELD.get(id);
      if (held === undefined) return undefined;
      growRiver.file(held.parent, id, held.name.replace(/\.md$/, ""), undefined);
      growRiver.variant(id, edit.of);
      return { ok: true, kept: true, sentence: "Saved.", created_node: id };
    }
    case "files.move": {
      const id = String(input.entry).slice(2);
      const [folder, name] = cut(String(input.to));
      const held = HELD.get(id);
      const parent = folderAt(folder, domain);
      HELD.set(id, { name, atMs: held?.atMs ?? Date.now(), parent, domain });
      return { outcome: "accepted" };
    }
    default:
      return undefined;
  }
}

/** For the study page: the drives' own answers, without the rig. */
export function inboxAnswer(operation: string, input: unknown): unknown {
  const own = inboxCall(operation, input);
  if (own !== undefined) return own;
  if (operation === "graph.find") return findNodes(input as Parameters<typeof findNodes>[0]);
  throw { code: "NOT_FOUND", reason: "unknown_operation", message: operation };
}
