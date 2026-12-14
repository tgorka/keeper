/**
 * The graph commands for `mock-shell.ts`: a viewing aid, never evidence. Rust
 * (`keeper_graph::ui`) decides everything this imitates; where the two
 * disagree, this file is wrong.
 *
 * One domain (`tgdrive`) holds ~30 nodes of several kinds: collections, notes'
 * resources bound to files, people, concepts, tags and an archived edge. A
 * second (`neuradrive`) has no graph rows yet.
 *
 * An edit goes the way the queue takes it: waiting (~0.8 s), then sending
 * (~0.8 s), then its outcome: on "Old budget" a conflict, on a Guidance node
 * sent for review, a tag `forbidden` refused, everything else saved. A saved
 * edit's rows arrive a moment later (the replica's next pull), and only then
 * does the node show it and its "Saved." entry go. A second edit of a node
 * whose edit still waits joins it (one change); while that one is being sent,
 * the second is refused with Rust's sentence. `?graph=offline` keeps every
 * edit waiting; `?graph=locked` shows the locked queue's reason;
 * `?graphNotes=git` makes every note a git vault's (no Graph tab).
 */

type Value = string | number | boolean | null | Record<string, unknown> | unknown[];

interface MockNode {
  id: string;
  kind: string;
  title: string;
  description: string | null;
  properties: Record<string, Value>;
  lifecycle: string;
  revision: number;
}

interface MockEdge {
  id: string;
  from: string;
  to: string;
  relation: string;
  lifecycle: string;
}

type Edit = { kind: string } & Record<string, unknown>;

/** One edit of an intent, and the node it creates. */
interface Part {
  edit: Edit;
  createdNode: string | null;
}

interface MockIntent {
  requestId: string;
  summary: string;
  state: string;
  parts: Part[];
  nodes: string[];
  sendAt: number;
  resolveAt: number;
  arriveAt: number;
}

/** One part with its intent's state: what the views read. */
interface Flat extends Part {
  requestId: string;
  state: string;
}

const params = new URLSearchParams(window.location.search);
const OFFLINE = params.get("graph") === "offline";
const LOCKED = params.get("graph") === "locked";
const GIT_NOTES = params.get("graphNotes") === "git";
const DOMAIN = "tgdrive";
const NOT_HERE =
  "This domain's graph is not on this device yet. It arrives with the domain's next sync; until then there is nothing to show or edit.";
const SENDING =
  "The previous change of this node is still being sent: make this edit once it is saved.";
const LOCKED_SENTENCE =
  "This domain's graph is locked on this device: its access was withdrawn or refused, so the edits kept here are not sent and none can be made. It unlocks only once the server grants this device the domain's graph again; the app cannot do that yet.";

let counter = 100;
const mint = () => `01JGMOCK${String(++counter).padStart(18, "0")}`;

const nodes = new Map<string, MockNode>();
const edges: MockEdge[] = [];
const tags = new Map<string, Set<string>>();
const fileRefs = new Map<string, string>();
/** Where the Files mock (`mock-shell.ts`, tgdrive's read-only tree) lists each bound entry. */
const FILE_PLACES: Record<string, { drive: string; path: string; folder: string }> = {
  "01JGENTRY0000000000000000Q4": {
    drive: "tgdrive",
    path: "reports/Q4 report.md",
    folder: "reports",
  },
  "ro-plan": { drive: "tgdrive", path: "plan.pdf", folder: "" },
};
const intents: MockIntent[] = [];

function addNode(kind: string, title: string, properties: Record<string, Value> = {}): string {
  const id = mint();
  nodes.set(id, {
    id,
    kind,
    title,
    description: null,
    properties,
    lifecycle: "active",
    revision: 1,
  });
  return id;
}
function connect(from: string, relation: string, to: string, lifecycle = "active") {
  edges.push({ id: mint(), from, to, relation, lifecycle });
}
function tag(id: string, ...texts: string[]) {
  tags.set(id, new Set([...(tags.get(id) ?? []), ...texts]));
}

// The fixture graph.
const finance = addNode("Collection", "Finance");
const projects = addNode("Collection", "Projects");
const people = addNode("Collection", "People");
const reports = addNode("Collection", "Reports");
connect(finance, "contains", reports);
const q4 = addNode("Resource", "Q4 report.md", { "ex:status": "draft", "ex:pages": 12 });
fileRefs.set("01JGENTRY0000000000000000Q4", q4);
const plan = addNode("Resource", "plan.pdf");
fileRefs.set("ro-plan", plan);
const q4Node = nodes.get(q4);
if (q4Node) q4Node.description = "The fourth quarter's numbers and what they mean.";
const q3 = addNode("Resource", "Q3 report.md", { "ex:status": "final" });
const budget = addNode("Concept", "Budget 2027");
const oldBudget = addNode("Concept", "Old budget");
const revenue = addNode("Concept", "Revenue");
const margins = addNode("Concept", "Margins");
const ana = addNode("ex:Person", "Ana", { "ex:role": "CFO" });
const tom = addNode("ex:Person", "Tom", { "ex:role": "Analyst" });
const keeper = addNode("Resource", "keeper roadmap.md");
const graphNode = addNode("Concept", "Knowledge graph");
const guide = addNode("Guidance", "How we write reports");
for (const id of [q4, q3]) connect(reports, "contains", id);
for (const id of [budget, revenue, margins, oldBudget]) connect(finance, "contains", id);
for (const id of [ana, tom]) connect(people, "contains", id);
for (const id of [keeper, graphNode]) connect(projects, "contains", id);
connect(q4, "ex:cites", revenue);
connect(q4, "ex:cites", margins);
connect(q4, "ex:cites", q3, "archived");
connect(ana, "ex:wrote", q4);
connect(tom, "ex:reviewed", q4);
connect(budget, "ex:follows", oldBudget);
connect(revenue, "ex:part_of", budget);
connect(guide, "guidance_scope", reports);
connect(keeper, "ex:about", graphNode);
const extra = ["Cash flow", "Forecast", "Costs", "Payroll", "Taxes", "Audit", "Board pack", "KPIs"];
for (const title of extra) {
  const id = addNode("Concept", title);
  connect(finance, "contains", id);
  connect(id, "ex:related", budget);
}
for (const title of ["Sync", "Files", "Notes", "Agents"]) {
  const id = addNode("Concept", title);
  connect(projects, "contains", id);
  connect(keeper, "ex:mentions", id);
}
tag(q4, "finance/q4", "board");
tag(q3, "finance/q3");
tag(budget, "finance", "planning");
tag(ana, "team");
tag(tom, "team");

const waiting = (intent: { state: string }) =>
  ["queued", "submitting", "pending_visibility", "unresolved"].includes(intent.state);

/** Every part of the intents in `list`, with its intent's state. */
const flat = (list: MockIntent[]): Flat[] =>
  list.flatMap((i) => i.parts.map((p) => ({ ...p, requestId: i.requestId, state: i.state })));

const SENTENCES: Record<string, [string, string]> = {
  queued: [
    "waiting",
    "Waiting to sync: kept on this device and sent once the server can be reached.",
  ],
  submitting: ["waiting", "Sending to the server."],
  accepted: ["saved", "Saved."],
  proposed: ["proposed", "Sent for review: it lands once a reviewer approves it."],
  conflict: ["conflict", "Changed elsewhere before this edit arrived: reload and make it again."],
  rejected: ["refused", "Refused by the server: you may not change this domain's graph."],
};

function apply(part: Part) {
  const e = part.edit;
  const node = nodes.get(String(e.node_id ?? ""));
  switch (e.kind) {
    case "set_title":
      if (node) node.title = String(e.title);
      break;
    case "set_description":
      if (node) node.description = (e.description as string | null) ?? null;
      break;
    case "set_property": {
      const value = e.value as { kind: string; value: Value };
      if (node)
        node.properties[String(e.key)] =
          value.kind === "number" ? Number(value.value) : value.value;
      break;
    }
    case "remove_property":
      if (node) delete node.properties[String(e.key)];
      break;
    case "add_tag":
      tag(String(e.node_id), normalise(String(e.tag)));
      break;
    case "remove_tag":
      tags.get(String(e.node_id))?.delete(String(e.tag));
      break;
    case "connect": {
      const target = e.target as { kind: string; id?: string; title?: string; node_kind?: string };
      const other = target.kind === "existing" ? String(target.id) : (part.createdNode as string);
      if (target.kind === "new") {
        nodes.set(other, {
          id: other,
          kind: String(target.node_kind),
          title: String(target.title),
          description: null,
          properties: {},
          lifecycle: "active",
          revision: 1,
        });
      }
      const [from, to] = e.outgoing ? [String(e.node_id), other] : [other, String(e.node_id)];
      connect(from, String(e.relation), to);
      break;
    }
    case "archive_connection":
    case "restore_connection": {
      const edge = edges.find((x) => x.id === e.edge_id);
      if (edge) edge.lifecycle = e.kind === "archive_connection" ? "archived" : "active";
      break;
    }
    case "create_node":
    case "create_entry_node": {
      const id = part.createdNode as string;
      nodes.set(id, {
        id,
        kind: e.kind === "create_node" ? String(e.node_kind) : "Resource",
        title: String(e.title),
        description: null,
        properties: {},
        lifecycle: "active",
        revision: 1,
      });
      if (e.kind === "create_entry_node") fileRefs.set(String(e.entry_id), id);
      break;
    }
    case "archive_node":
    case "restore_node":
      if (node) node.lifecycle = e.kind === "archive_node" ? "archived" : "active";
      break;
  }
  if (node) node.revision += 1;
}

/** Move the intents whose time has come (never offline or locked). */
function settle() {
  if (OFFLINE || LOCKED) return;
  const now = Date.now();
  for (const intent of [...intents]) {
    if (intent.state === "queued" && intent.sendAt <= now) intent.state = "submitting";
    if (intent.state === "submitting" && intent.resolveAt <= now) {
      const outcome = (part: Part) => {
        const node = nodes.get(String(part.edit.node_id ?? ""));
        if (node?.title === "Old budget") return "conflict";
        if (node?.kind === "Guidance") return "proposed";
        if (String(part.edit.tag ?? "") === "forbidden") return "rejected";
        return "accepted";
      };
      const outcomes = intent.parts.map(outcome);
      intent.state = outcomes.find((o) => o !== "accepted") ?? "accepted";
    }
    // A saved edit's rows arrive with the replica's next pull; then its
    // record goes (the driver acknowledges it).
    if (intent.state === "accepted" && intent.arriveAt <= now) {
      for (const part of intent.parts) apply(part);
      intents.splice(intents.indexOf(intent), 1);
    }
  }
}

function normalise(text: string): string {
  return text
    .trim()
    .replace(/^#+/, "")
    .toLowerCase()
    .replace(/\s*\/\s*/g, "/")
    .replace(/\s+/g, "-");
}

function ref(id: string) {
  const node = nodes.get(id);
  if (node) {
    return { id, kind: node.kind, title: node.title, lifecycle: node.lifecycle, pending: false };
  }
  const part = flat(intents.filter(waiting)).find((p) => p.createdNode === id);
  const e = part?.edit;
  const target = (e?.target ?? {}) as { title?: string; node_kind?: string };
  return {
    id,
    kind: String(e?.node_kind ?? target.node_kind ?? "Resource"),
    title: String(e?.title ?? target.title ?? id),
    lifecycle: "active",
    pending: true,
  };
}

function intentVm(intent: MockIntent) {
  const [tone, sentence] = SENTENCES[intent.state] ?? SENTENCES.queued;
  return {
    requestId: intent.requestId,
    summary: intent.summary,
    state: intent.state,
    resolved: !waiting(intent),
    tone,
    sentence,
    nodes: intent.nodes,
  };
}

function display(value: Value): [string, string] {
  if (typeof value === "string") return [value, "text"];
  if (typeof value === "number") return [String(value), "number"];
  if (typeof value === "boolean") return [String(value), "boolean"];
  return [JSON.stringify(value), "structured"];
}

function nodeVm(id: string) {
  const node = nodes.get(id);
  const open = flat(intents.filter(waiting));
  const created = open.find((p) => p.createdNode === id);
  if (!node && !created) return null;
  const base = ref(id);
  const props = node ? Object.entries(node.properties) : [];
  const settingKeys = new Map<string, Value>();
  for (const p of open) {
    if (p.edit.kind === "set_property" && p.edit.node_id === id) {
      settingKeys.set(String(p.edit.key), (p.edit.value as { value: Value }).value);
    }
  }
  const properties = props.map(([key, value]) => {
    const [shown, kind] = display(value);
    return {
      key,
      display: shown,
      valueKind: kind,
      editable: kind !== "structured",
      removable: true,
      reason: null,
      pending: settingKeys.has(key) ? "setting" : null,
    };
  });
  for (const [key, value] of settingKeys) {
    if (!node?.properties[key]) {
      const [shown, kind] = display(value);
      properties.push({
        key,
        display: shown,
        valueKind: kind,
        editable: true,
        removable: true,
        reason: null,
        pending: "setting",
      });
    }
  }
  const tagVms = [...(tags.get(id) ?? [])].sort().map((text) => ({
    text,
    label: null,
    pending: open.some(
      (p) => p.edit.kind === "remove_tag" && p.edit.node_id === id && p.edit.tag === text,
    )
      ? "removing"
      : null,
  }));
  for (const p of open) {
    if (p.edit.kind === "add_tag" && p.edit.node_id === id) {
      tagVms.push({ text: normalise(String(p.edit.tag)), label: null, pending: "adding" });
    }
  }
  const connections = edges
    .filter((e) => e.from === id || e.to === id)
    .map((e) => ({
      edgeId: e.id,
      relation: e.relation,
      direction: e.from === id ? "out" : "in",
      other: ref(e.from === id ? e.to : e.from),
      lifecycle: e.lifecycle,
      pending: open.some((p) => p.edit.edge_id === e.id)
        ? e.lifecycle === "active"
          ? "archiving"
          : "restoring"
        : null,
    }));
  for (const p of open) {
    if (p.edit.kind === "connect" && p.edit.node_id === id) {
      const target = p.edit.target as { kind: string; id?: string };
      const other = target.kind === "existing" ? String(target.id) : String(p.createdNode);
      connections.push({
        edgeId: `pending-${p.requestId}-${other}`,
        relation: String(p.edit.relation),
        direction: p.edit.outgoing ? "out" : "in",
        other: ref(other),
        lifecycle: "active",
        pending: "adding",
      });
    }
  }
  const files = [...fileRefs.entries()]
    .filter(([, node]) => node === id)
    .map(([entryId]) => {
      const at = FILE_PLACES[entryId];
      return at
        ? { entryId, place: `${at.drive}/${at.path}`, ...at }
        : {
            entryId,
            place: "Not in a drive this device holds.",
            drive: null,
            path: null,
            folder: null,
          };
    });
  const readOnly = node && node.lifecycle !== "active" ? "Archived: restore it to edit it." : null;
  return {
    domain: DOMAIN,
    id,
    kind: base.kind,
    title: base.title,
    description: node?.description ?? null,
    titleGenerated: false,
    descriptionGenerated: false,
    lifecycle: base.lifecycle,
    mergedInto: null,
    revision: node ? String(node.revision) : null,
    pending: base.pending,
    properties,
    tags: tagVms,
    connections,
    connectionsSentence: null,
    files,
    intents: intents.filter((i) => i.nodes.includes(id)).map(intentVm),
    editable: readOnly === null,
    readOnlyReason: readOnly,
  };
}

function answer(id: string | null, extra: Record<string, unknown> = {}) {
  const node = id ? nodeVm(id) : null;
  return {
    domain: DOMAIN,
    node,
    sentence: node ? null : "This node is not in the graph on this device.",
    createForEntry: null,
    createTitle: null,
    archivedNode: null,
    queueSentence: LOCKED ? LOCKED_SENTENCE : null,
    ...extra,
  };
}

/** The edges waiting edits make, dashed in the structure view. */
function waitingEdges(): (MockEdge & { pending: boolean })[] {
  return flat(intents.filter(waiting))
    .filter((p) => p.edit.kind === "connect")
    .map((p) => {
      const target = p.edit.target as { kind: string; id?: string };
      const other = target.kind === "existing" ? String(target.id) : String(p.createdNode);
      const [from, to] = p.edit.outgoing
        ? [String(p.edit.node_id), other]
        : [other, String(p.edit.node_id)];
      return {
        id: `pending-${p.requestId}-${other}`,
        from,
        to,
        relation: String(p.edit.relation),
        lifecycle: "active",
        pending: true,
      };
    });
}

function neighbourhood(focus: string, depth: number, limit: number) {
  const seen = new Map<string, number>([[focus, 0]]);
  let frontier = [focus];
  let truncated = false;
  const used = new Map<string, MockEdge & { pending?: boolean }>();
  const all = [...edges.filter((x) => x.lifecycle === "active"), ...waitingEdges()];
  for (let hop = 1; hop <= depth && !truncated; hop++) {
    const next: string[] = [];
    for (const e of all) {
      if (!frontier.includes(e.from) && !frontier.includes(e.to)) continue;
      used.set(e.id, e);
      for (const end of [e.from, e.to]) {
        if (seen.has(end) || next.includes(end)) continue;
        if (seen.size >= limit) {
          truncated = true;
          break;
        }
        seen.set(end, hop);
        next.push(end);
      }
    }
    frontier = next;
  }
  const vms = [...seen.entries()].map(([id, d]) => ({ node: ref(id), depth: d }));
  return {
    domain: DOMAIN,
    focus,
    depth,
    nodes: vms,
    edges: [...used.values()]
      .filter((e) => seen.has(e.from) && seen.has(e.to))
      .map((e) => ({
        id: e.id,
        from: e.from,
        to: e.to,
        relation: e.relation,
        pending: e.pending === true,
      })),
    truncated,
    sentence: truncated
      ? `More nodes are near than the ${limit} shown: focus a neighbour to see further.`
      : null,
    kinds: [...new Set(vms.map((n) => n.node.kind))],
  };
}

function pendingVm() {
  settle();
  const count = intents.filter(waiting).length;
  return {
    domain: DOMAIN,
    waiting: count,
    caption:
      count === 0
        ? null
        : count === 1
          ? "1 edit waiting to sync"
          : `${count} edits waiting to sync`,
    intents: intents.map(intentVm),
    sentence: LOCKED ? LOCKED_SENTENCE : null,
  };
}

function summary(e: Edit): string {
  switch (e.kind) {
    case "set_title":
      return `Rename to “${e.title}”`;
    case "add_tag":
      return `Add the tag “${normalise(String(e.tag))}”`;
    case "remove_tag":
      return `Remove the tag “${e.tag}”`;
    case "set_property":
      return `Set ${e.key}`;
    case "remove_property":
      return `Remove ${e.key}`;
    case "connect":
      return `Connect —${e.relation}→`;
    case "create_node":
      return `Create ${e.node_kind} “${e.title}”`;
    default:
      return e.kind.replace(/_/g, " ");
  }
}

function refuse(e: Edit): string | null {
  if (LOCKED) return LOCKED_SENTENCE;
  if (e.kind === "connect") {
    const relation = String(e.relation ?? "");
    if (relation === "sources") return "Sources are written with a model's description, not here.";
    if (!["contains", "guidance_scope"].includes(relation) && !/^[^:]+:[^:]+/.test(relation)) {
      return "A relation of your own is written as namespace:name, for example my:cites.";
    }
  }
  if (e.kind === "add_tag" && !/[a-z0-9]/i.test(String(e.tag)))
    return "Not a tag: it needs a letter or a digit.";
  if ((e.kind === "set_title" || e.kind === "create_node") && String(e.title ?? "").trim() === "") {
    return "A node needs a title.";
  }
  return null;
}

/** The nodes whose revision an edit names (what it would stack on). */
function moved(e: Edit): string[] {
  if (e.kind === "create_node" || e.kind === "create_entry_node") return [];
  if (e.kind === "connect") return [];
  if (e.kind === "archive_connection" || e.kind === "restore_connection") {
    return [`edge:${String(e.edge_id)}`];
  }
  return [String(e.node_id ?? "")];
}

function edit(payload: Record<string, unknown>) {
  settle();
  const e = payload.edit as Edit;
  const why = refuse(e);
  if (why) return { kept: false, requestId: null, sentence: why, createdNode: null };
  // What a waiting edit of the same node does to this one: joined while it
  // waits, refused while it is being sent.
  const names = moved(e);
  const under = intents.filter(
    (i) =>
      waiting(i) &&
      i.parts.some((p) =>
        [...moved(p.edit), ...(p.createdNode ? [p.createdNode] : [])].some((n) =>
          names.includes(n),
        ),
      ),
  );
  if (under.some((i) => i.state !== "queued")) {
    return { kept: false, requestId: null, sentence: SENDING, createdNode: null };
  }
  const created =
    e.kind === "create_node" ||
    e.kind === "create_entry_node" ||
    (e.kind === "connect" && (e.target as { kind: string }).kind === "new")
      ? mint()
      : null;
  const edge = edges.find((x) => x.id === e.edge_id);
  const named = [e.node_id, created, edge?.from, edge?.to].filter(
    (x): x is string => typeof x === "string",
  );
  if (e.kind === "connect" && (e.target as { kind: string; id?: string }).kind === "existing") {
    named.push(String((e.target as { id: string }).id));
  }
  for (const joined of under) intents.splice(intents.indexOf(joined), 1);
  const now = Date.now();
  const intent: MockIntent = {
    requestId: mint(),
    summary: [...under.map((i) => i.summary), summary(e)].join("; "),
    state: "queued",
    parts: [...under.flatMap((i) => i.parts), { edit: e, createdNode: created }],
    nodes: [...new Set([...under.flatMap((i) => i.nodes), ...named])],
    sendAt: now + 800,
    resolveAt: now + 1600,
    arriveAt: now + 2400,
  };
  intents.push(intent);
  return {
    kept: true,
    requestId: intent.requestId,
    sentence: `${summary(e)}: kept on this device and sent to the server as soon as it can be reached.`,
    createdNode: created,
  };
}

function suggest(payload: Record<string, unknown>) {
  const text = String(payload.text ?? "").trim();
  const lower = text.toLowerCase();
  const kinds = (payload.kinds as string[]) ?? [];
  const limit = Number(payload.limit ?? 12);
  const base = {
    nodes: [],
    tags: [],
    relations: [],
    propertyKeys: [],
    preview: null,
    canCreate: false,
  };
  switch (payload.field) {
    case "nodes": {
      const all = [...nodes.values()].filter(
        (n) => n.lifecycle === "active" && (kinds.length === 0 || kinds.includes(n.kind)),
      );
      const prefix = all.filter((n) => n.title.toLowerCase().startsWith(lower));
      const contains = all.filter(
        (n) => !prefix.includes(n) && n.title.toLowerCase().includes(lower),
      );
      return {
        ...base,
        nodes: [...prefix, ...contains].slice(0, limit).map((n) => ref(n.id)),
        canCreate: text !== "",
      };
    }
    case "tags": {
      const canonical = normalise(text);
      const uses = new Map<string, number>();
      for (const set of tags.values()) for (const t of set) uses.set(t, (uses.get(t) ?? 0) + 1);
      const found = [...uses.entries()]
        .filter(([t]) => t.startsWith(canonical))
        .map(([t, n]) => ({ text: t, label: null, uses: n }));
      return {
        ...base,
        tags: found.slice(0, limit),
        preview: text === "" ? null : canonical,
        canCreate: text !== "" && !uses.has(canonical),
      };
    }
    case "relations": {
      const inUse = [...new Set(edges.map((e) => e.relation)), "contains", "guidance_scope"];
      const found = [...new Set(inUse)].filter((r) => r.toLowerCase().includes(lower));
      const ok = /^[^:]+:[^:]+/.test(text);
      return {
        ...base,
        relations: found.slice(0, limit),
        canCreate: text !== "" && ok && !found.includes(text),
        preview:
          text !== "" && !ok && !found.includes(text)
            ? "A relation of your own is written as namespace:name, for example my:cites."
            : null,
      };
    }
    default: {
      const keys = new Set<string>();
      for (const n of nodes.values()) for (const k of Object.keys(n.properties)) keys.add(k);
      const found = [...keys].filter((k) => k.toLowerCase().includes(lower));
      return {
        ...base,
        propertyKeys: found.slice(0, limit),
        canCreate: text !== "" && !keys.has(text),
      };
    }
  }
}

function collections(payload: Record<string, unknown>) {
  const parent = (payload.parent as string | null) ?? null;
  const contains = edges.filter((e) => e.relation === "contains" && e.lifecycle === "active");
  const members = (id: string) => contains.filter((e) => e.from === id).length;
  const ids =
    parent === null
      ? [...nodes.values()]
          .filter((n) => n.kind === "Collection" && !contains.some((e) => e.to === n.id))
          .map((n) => n.id)
      : contains.filter((e) => e.from === parent).map((e) => e.to);
  ids.sort((a, b) => {
    const [x, y] = [nodes.get(a), nodes.get(b)];
    const rank = (n?: MockNode) => (n?.kind === "Collection" ? 0 : 1);
    return rank(x) - rank(y) || String(x?.title).localeCompare(String(y?.title));
  });
  return {
    domain: DOMAIN,
    parent: parent ? ref(parent) : null,
    items: ids.map((id) => ({ node: ref(id), members: members(id) })),
    truncated: false,
    sentence:
      ids.length === 0
        ? parent
          ? "This collection is empty."
          : "This domain's graph has no collection yet."
        : null,
  };
}

/** The graph commands, for `mock-shell.ts`'s handler table. */
export function graphMockHandlers(): Record<string, (payload: Record<string, unknown>) => unknown> {
  return {
    graph_domains: () => ({
      domains: [
        {
          domain: DOMAIN,
          ready: true,
          nodes: [...nodes.values()].filter((n) => n.lifecycle === "active").length,
          link: OFFLINE ? "Offline: edits wait on this device" : "Connected",
          sentence: null,
        },
        { domain: "neuradrive", ready: false, nodes: 0, link: "Connecting", sentence: NOT_HERE },
      ],
      sentence: null,
    }),
    graph_node: (p) => {
      settle();
      return p.domain === DOMAIN
        ? answer(String(p.nodeId))
        : { ...answer(null), domain: p.domain, sentence: NOT_HERE };
    },
    graph_node_of_entry: (p) => {
      settle();
      const id =
        fileRefs.get(String(p.entryId)) ??
        flat(intents.filter(waiting)).find((part) => part.edit.entry_id === p.entryId)?.createdNode;
      return id
        ? answer(id)
        : answer(null, {
            sentence: "This item has no node in the graph yet.",
            createForEntry: p.entryId,
            createTitle: "plan.md",
          });
    },
    graph_node_of_note: (p) => {
      settle();
      if (GIT_NOTES || p.vaultId !== "v1") return null;
      return answer(q4);
    },
    graph_neighbourhood: (p) => {
      settle();
      return neighbourhood(String(p.nodeId), Number(p.depth ?? 1), Number(p.limit ?? 200));
    },
    graph_collections: (p) => collections(p),
    graph_suggest: (p) => suggest(p),
    graph_edit: (p) => edit(p),
    graph_pending: () => pendingVm(),
    graph_sync_line: (p) => {
      if (p.domain !== DOMAIN) return { waiting: 0, caption: null, locked: null };
      const count = pendingVm().waiting;
      return {
        waiting: count,
        caption:
          count === 0
            ? null
            : count === 1
              ? "1 graph edit waiting to sync"
              : `${count} graph edits waiting to sync`,
        locked: LOCKED ? LOCKED_SENTENCE : null,
      };
    },
    graph_intent_dismiss: (p) => {
      const at = intents.findIndex((i) => i.requestId === p.requestId && !waiting(i));
      if (at >= 0) intents.splice(at, 1);
      return pendingVm();
    },
  };
}
