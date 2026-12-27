/**
 * T3 Code's client as a place on the river map (D-122): there while the view lives inside keeper's window,
 * or is asked for, and gone with it. Its face is drawn by `components/agents-inside/stone-face.tsx`, which
 * the map loads as the person comes to stand there; what this says is its title and its neighbours.
 *
 * The neighbours are recorded facts of the conversation's row in keeper's own list (the file it is saved
 * in, the sessions its project is worked on in, and the people those list) enriched in memory for local
 * conversations while the person stands on the stone: changed files from ready checkpoints, explicit GitHub
 * pull requests, and notes or people the person explicitly sent as `keeper://d/…` links. Rooms are left
 * out, nothing is taken from what an agent wrote, and nothing enters a graph or is persisted. A linked
 * machine's conversation uses only its project's sessions and people.
 */
import { useEffect, useMemo, useState } from "react";
import type { PlaceLink, PlaceVm } from "@/components/graph-journey/places/contract";
import { titleOf } from "@/lib/companion-rows";
import { logFailure } from "@/lib/failure";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import { plain } from "@/lib/people/people";
import { type ProjectLinks, projectLinks } from "@/lib/people/sessions";
import { useSessionsRead } from "@/lib/people/use-sessions";
import { useCompanion } from "@/lib/stores/companion";
import {
  type CompanionInsideStore,
  riverMeasured,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import {
  readSavedConversationNodes,
  resolveSavedNode,
  type SavedNodeResolution,
} from "./companion-saved";
import {
  type CompanionNeighboursVm,
  canonicalGitHubPullUrl,
  pullLinkId,
  requestPullConfirm,
  useConversationNeighbours,
} from "./conversation-neighbours";
import { publishPlace } from "./published";
import { CONVERSATION_PLACE_ID } from "./requested-place";
import { sessionLink } from "./session-link";
import { useSeen } from "./views-here";

const drawFace = () =>
  import("@/components/agents-inside/stone-face").then((module) => module.StoneFace);

/** Quiet note shown on the conversation stone when a neighbour read was cut short or failed. */
export const PARTIAL_NEIGHBOURS_NOTE = "Some links could not be checked.";

type NodeBucketKind = "saved" | "person" | "changed" | "note" | "session";

const PROVENANCE_LABEL: Record<NodeBucketKind, string> = {
  saved: "Saved",
  person: "Person",
  changed: "Changed",
  note: "Named",
  session: "Works in",
};

interface ResolvedNode {
  kind: NodeBucketKind;
  server: string | undefined;
  domain: string;
  nodeId: string;
  link: string;
  baseId: string;
  verb: string;
  title: string;
  detail: string | null;
  icon: PlaceLink["icon"];
  also: NodeBucketKind[];
}

const normServer = (value: string | null | undefined): string | undefined => {
  if (value === null || value === undefined) return undefined;
  const trimmed = value.trim();
  return trimmed === "" ? undefined : trimmed;
};

function parseNodeTarget(link: string): { domain: string; nodeId: string } | null {
  const parsed = parseKeeperLink(link);
  if (parsed === null || parsed.kind !== "node" || !parsed.domain || !parsed.node) return null;
  return { domain: parsed.domain, nodeId: parsed.node };
}

/**
 * Find the unambiguous conversation row matching `(threadId, environmentId)` across `active` and
 * `other`. When `environmentId` is `null`, accepts only a proven local row (`machine.here === true`),
 * never a remote row of the same id. Returns `null` when multiple distinct rows match.
 */
export function matchConversationRow(
  threadId: string | null,
  environmentId: string | null,
  activeRows: readonly ThreadRowVm[] | undefined,
  otherRows: readonly ThreadRowVm[] | undefined,
): ThreadRowVm | null {
  if (threadId === null || threadId === "") return null;
  if (environmentId !== null && environmentId === "") return null;
  const matches = new Map<string, ThreadRowVm>();
  for (const rows of [activeRows, otherRows]) {
    if (rows === undefined) continue;
    for (const one of rows) {
      if (one.id !== threadId) continue;
      const ok =
        environmentId !== null
          ? one.machine.environmentId === environmentId
          : one.machine.here === true;
      if (!ok) continue;
      const key = `${one.machine.environmentId}\0${one.id}`;
      if (!matches.has(key)) matches.set(key, one);
    }
  }
  return matches.size === 1 ? (matches.values().next().value ?? null) : null;
}

/**
 * What the conversation of `row` leads to: without enrichment, preserves the existing order
 * (`Saved in`, `Works in`, `Person`). With enrichment, emits one of each nonempty kind in table
 * order (`Saved in`, `Changed`, `Pull request`, `Names`, `Person`, `Works in`), then round-robins
 * the rest, deduplicating nodes strictly by `(server, domain, nodeId)` and pull requests by
 * `(repository.toLowerCase(), number)`.
 */
export function neighboursOf(
  row: ThreadRowVm,
  saved: SavedNodeResolution | null,
  session: ProjectLinks | undefined,
  enriched?: CompanionNeighboursVm | null,
  confirmPull?: (id: string) => void,
): PlaceLink[] {
  const validEnrichedNodes =
    enriched?.nodes.filter((n) => n.domain.trim() !== "" && n.nodeId.trim() !== "") ?? [];
  const validEnrichedPulls =
    enriched?.pulls.filter((p) => canonicalGitHubPullUrl(p.repository, p.number) !== null) ?? [];

  // Preserve the exact pre-enrichment order when no enriched facts are present.
  if (enriched == null || (validEnrichedNodes.length === 0 && validEnrichedPulls.length === 0)) {
    const links: PlaceLink[] = [];
    if (saved?.kind === "node") {
      const server = normServer(saved.server);
      links.push({
        id: "saved",
        verb: "Saved in",
        title: plain(saved.title.trim() || titleOf(row)),
        icon: "file",
        drive: server !== undefined ? { domain: saved.domain, server } : { domain: saved.domain },
        target: { to: "node", link: saved.link },
      });
    }
    for (const one of session?.sessions ?? []) {
      const link = sessionLink(one);
      const server = normServer(one.server);
      links.push({
        ...link,
        title: plain(link.title),
        detail: link.detail && plain(link.detail),
        drive: server !== undefined ? { domain: one.domain, server } : link.drive,
      });
    }
    for (const person of session?.people ?? []) {
      if (person.state !== "here" || person.link === null) continue;
      const server = normServer(person.session.server);
      links.push({
        id: `person:${person.link}`,
        verb: "Person",
        title: plain(person.name),
        icon: "person",
        drive:
          server !== undefined
            ? { domain: person.session.domain, server }
            : { domain: person.session.domain },
        target: { to: "node", link: person.link },
      });
    }
    return [...new Map(links.map((link) => [link.id, link])).values()];
  }

  const confirm = confirmPull ?? requestPullConfirm;
  const byDomainNode = new Map<string, ResolvedNode[]>();
  const buckets: Record<NodeBucketKind, ResolvedNode[]> = {
    saved: [],
    person: [],
    changed: [],
    note: [],
    session: [],
  };
  const fallbackPeople: PlaceLink[] = [];
  const fallbackSessions: PlaceLink[] = [];

  const registerNode = (candidate: Omit<ResolvedNode, "also">) => {
    const key = `${candidate.domain}\0${candidate.nodeId}`;
    const group = byDomainNode.get(key);
    const existing = group?.find(
      (one) =>
        one.server === undefined ||
        candidate.server === undefined ||
        one.server === candidate.server,
    );
    if (existing !== undefined) {
      if (existing.server === undefined && candidate.server !== undefined) {
        existing.server = candidate.server;
      }
      if (existing.title === "" && candidate.title !== "") {
        existing.title = candidate.title;
      }
      if (candidate.kind !== existing.kind && !existing.also.includes(candidate.kind)) {
        existing.also.push(candidate.kind);
      }
      return;
    }
    const entry: ResolvedNode = { ...candidate, also: [] };
    if (group !== undefined) group.push(entry);
    else byDomainNode.set(key, [entry]);
    buckets[entry.kind].push(entry);
  };

  // Insert nodes in strict collision-priority order: Saved > Person > Changed > Names > Works in.
  if (saved?.kind === "node") {
    registerNode({
      kind: "saved",
      server: normServer(saved.server),
      domain: saved.domain,
      nodeId: saved.nodeId,
      link: saved.link,
      baseId: "saved",
      verb: "Saved in",
      title: saved.title.trim() || titleOf(row),
      detail: null,
      icon: "file",
    });
  }

  for (const one of validEnrichedNodes) {
    if (one.kind !== "person") continue;
    const link = nodeLink(one.domain, one.nodeId);
    registerNode({
      kind: "person",
      server: normServer(one.server),
      domain: one.domain,
      nodeId: one.nodeId,
      link,
      baseId: `person:${link}`,
      verb: "Person",
      title: one.title.trim(),
      detail: null,
      icon: "person",
    });
  }
  for (const person of session?.people ?? []) {
    if (person.state !== "here" || person.link === null) continue;
    const server = normServer(person.session.server);
    const parsed = parseNodeTarget(person.link);
    if (parsed !== null) {
      registerNode({
        kind: "person",
        server,
        domain: parsed.domain,
        nodeId: parsed.nodeId,
        link: person.link,
        baseId: `person:${person.link}`,
        verb: "Person",
        title: person.name.trim(),
        detail: null,
        icon: "person",
      });
    } else {
      fallbackPeople.push({
        id: `person:${person.link}`,
        verb: "Person",
        title: plain(person.name),
        icon: "person",
        drive:
          server !== undefined
            ? { domain: person.session.domain, server }
            : { domain: person.session.domain },
        target: { to: "node", link: person.link },
      });
    }
  }

  for (const one of validEnrichedNodes) {
    if (one.kind !== "changed") continue;
    registerNode({
      kind: "changed",
      server: normServer(one.server),
      domain: one.domain,
      nodeId: one.nodeId,
      link: nodeLink(one.domain, one.nodeId),
      baseId: `changed:${one.domain}:${one.nodeId}`,
      verb: "Changed",
      title: one.title.trim(),
      detail: null,
      icon: "file",
    });
  }

  for (const one of validEnrichedNodes) {
    if (one.kind !== "note") continue;
    registerNode({
      kind: "note",
      server: normServer(one.server),
      domain: one.domain,
      nodeId: one.nodeId,
      link: nodeLink(one.domain, one.nodeId),
      baseId: `note:${one.domain}:${one.nodeId}`,
      verb: "Names",
      title: one.title.trim(),
      detail: null,
      icon: "file",
    });
  }

  for (const one of session?.sessions ?? []) {
    const link = sessionLink(one);
    const server = normServer(one.server);
    const parsed = parseNodeTarget(one.stone);
    if (parsed !== null) {
      registerNode({
        kind: "session",
        server,
        domain: parsed.domain,
        nodeId: parsed.nodeId,
        link: one.stone,
        baseId: link.id,
        verb: link.verb,
        title: link.title,
        detail: link.detail ?? null,
        icon: link.icon,
      });
    } else {
      fallbackSessions.push({
        ...link,
        title: plain(link.title),
        detail: link.detail && plain(link.detail),
        drive: server !== undefined ? { domain: one.domain, server } : link.drive,
      });
    }
  }

  const usedIds = new Set<string>();
  const uniqueId = (baseId: string, server: string | undefined): string => {
    if (!usedIds.has(baseId)) {
      usedIds.add(baseId);
      return baseId;
    }
    const disambiguated = `${baseId}@${server ?? "other"}`;
    if (!usedIds.has(disambiguated)) {
      usedIds.add(disambiguated);
      return disambiguated;
    }
    let n = 2;
    while (usedIds.has(`${disambiguated}#${n}`)) n += 1;
    const numbered = `${disambiguated}#${n}`;
    usedIds.add(numbered);
    return numbered;
  };

  const toPlaceLink = (node: ResolvedNode): PlaceLink => {
    const detailParts = [node.detail, ...node.also.map((k) => PROVENANCE_LABEL[k])].filter(
      (part): part is string => part !== null && part !== "",
    );
    const detail = detailParts.length > 0 ? plain(detailParts.join(" · ")) : null;
    const drive =
      node.server !== undefined
        ? { domain: node.domain, server: node.server }
        : { domain: node.domain };
    return {
      id: uniqueId(node.baseId, node.server),
      verb: node.verb,
      title: plain(node.title || node.nodeId),
      ...(detail !== null ? { detail } : {}),
      icon: node.icon,
      drive,
      target: { to: "node", link: node.link },
    };
  };

  const pullBucket: PlaceLink[] = [];
  const seenPulls = new Set<string>();
  for (const pull of validEnrichedPulls) {
    const id = pullLinkId(pull.repository, pull.number);
    if (seenPulls.has(id)) continue;
    seenPulls.add(id);
    usedIds.add(id);
    pullBucket.push({
      id,
      verb: "Pull request",
      title: plain(`${pull.repository} #${pull.number}`),
      detail: "Opens github.com",
      icon: "arrow",
      target: { to: "elsewhere", run: () => confirm(id) },
    });
  }

  const orderedBuckets: readonly PlaceLink[][] = [
    buckets.saved.map(toPlaceLink),
    buckets.changed.map(toPlaceLink),
    pullBucket,
    buckets.note.map(toPlaceLink),
    [...buckets.person.map(toPlaceLink), ...fallbackPeople],
    [...buckets.session.map(toPlaceLink), ...fallbackSessions],
  ];

  // Emit one of each nonempty kind in table order, then round-robin the rest.
  const out: PlaceLink[] = [];
  let index = 0;
  let more = true;
  while (more) {
    more = false;
    for (const bucket of orderedBuckets) {
      const item = bucket[index];
      if (item !== undefined) {
        out.push(item);
        if (index + 1 < bucket.length) more = true;
      }
    }
    index += 1;
  }
  return out;
}

type Inside = Pick<CompanionInsideStore, "vm" | "opening" | "refusal">;

/** The conversation's name, as plain text; without a row only that it is one. */
function nameOf({ vm, opening }: Inside, row: ThreadRowVm | null): string {
  if (row !== null) return plain(titleOf(row));
  const fresh = vm.threadId === null || opening?.prompt !== undefined;
  return fresh && opening?.threadId === undefined && opening?.prompt !== undefined
    ? "New conversation"
    : "Conversation";
}

/** The place now; `null` while nothing of the conversation is inside keeper's window. */
export function conversationVm(
  inside: Inside & { access: boolean },
  row: ThreadRowVm | null,
  links: readonly PlaceLink[],
  note: string | null = null,
): PlaceVm | null {
  const { vm, opening, refusal, access } = inside;
  const lives = vm.place === "inside" && vm.state !== "none";
  // In its own window it is not on the map, whatever was refused here before.
  const away = vm.place === "window" && vm.state !== "none" && opening === null;
  if (!access || away || (!lives && opening === null && refusal === null)) return null;
  return {
    id: CONVERSATION_PLACE_ID,
    title: nameOf(inside, row),
    icon: "agent",
    cloth: "jade",
    folders: [],
    reading: { tone: "quiet", text: "Open", icon: "agent" },
    face: { draw: drawFace, acts: [], rows: [], empty: "", links: [...links], note },
    ties: [],
  };
}

/** The river's own box, which its layout is made of. */
const RIVER = ".journey-plane";

/** Says how large the map is, for as long as it is drawn: whether its stone has room for a conversation. */
function useRiverMeasured(): void {
  useEffect(() => {
    let river: Element | null = null;
    let around: Node | null = null;
    const measure = () => {
      const { clientWidth: width = 0, clientHeight: height = 0 } = river ?? {};
      if (width > 0 && height > 0) riverMeasured({ width, height });
    };
    const size = new ResizeObserver(measure);
    // The map may be drawn after this, whose code is there already when it is opened again. Once it is there
    // what holds it says whether it is made anew: the whole page changes with every word that is written.
    const look = () => {
      const now = document.querySelector(RIVER);
      if (now !== river) {
        size.disconnect();
        river = now;
        if (now !== null) size.observe(now);
        measure();
      }
      const holds = now?.parentNode ?? document.body;
      if (holds === around) return;
      around = holds;
      page.disconnect();
      page.observe(holds, { childList: true, subtree: now === null });
    };
    const page = new MutationObserver(look);
    look();
    return () => {
      page.disconnect();
      size.disconnect();
    };
  }, []);
}

/** The file `row` is saved in, read when it is another one or was saved since. */
function useSaved(row: ThreadRowVm | null, seen: boolean): SavedNodeResolution | null {
  const [found, setFound] = useState<{ of: string; is: SavedNodeResolution } | null>(null);
  const of = row?.saved == null ? null : `${row.id}\0${row.saved}`;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a row that only works on is the same file.
  useEffect(() => {
    if (row === null || of === null || !seen) return;
    let live = true;
    readSavedConversationNodes([row]).then((index) => {
      if (live) setFound({ of, is: resolveSavedNode(row, index) });
    }, logFailure("places.conversation.saved"));
    return () => {
      live = false;
    };
  }, [of, seen]);
  return of !== null && found?.of === of ? found.is : null;
}

export function ConversationPlace() {
  useRiverMeasured();
  const vm = useCompanionInside((s) => s.vm);
  const opening = useCompanionInside((s) => s.opening);
  const refusal = useCompanionInside((s) => s.refusal);
  const on = useCompanion((s) => s.on);
  const reason = useCompanion((s) => s.status?.reason ?? null);
  const connected = useCompanion((s) => s.status?.connected ?? null);
  const active = useCompanion((s) => s.active);
  const other = useCompanion((s) => s.other?.page ?? null);
  // Signed out nothing of it stands on the map. T3 Code that only stopped says so itself, on its stone.
  const access =
    on !== false && reason !== "off" && reason !== "not_connected" && reason !== "revoked";
  const seen = useSeen(CONVERSATION_PLACE_ID);

  const { threadId, environmentId } = vm;
  const row = useMemo(
    () => matchConversationRow(threadId, environmentId, active?.rows, other?.rows),
    [threadId, environmentId, active, other],
  );

  const saved = useSaved(row, seen);
  const project = row?.project.key ?? null;
  const read = useMemo(
    () => (seen && project !== null ? () => projectLinks([project]) : null),
    [seen, project],
  );
  const { found } = useSessionsRead(read, access);
  const session = project === null ? undefined : found?.of[project];

  const ready = vm.place === "inside" && vm.state !== "none";
  const neighbours = useConversationNeighbours({
    row,
    seen,
    ready,
    access,
    connected: connected !== false,
  });

  const links = useMemo(
    () => (row === null ? [] : neighboursOf(row, saved, session, neighbours.enriched)),
    [row, saved, session, neighbours.enriched],
  );
  const note = neighbours.partial ? PARTIAL_NEIGHBOURS_NOTE : null;
  const place = useMemo(
    () => conversationVm({ vm, opening, refusal, access }, row, links, note),
    [vm, opening, refusal, access, row, links, note],
  );
  useEffect(() => publishPlace(CONVERSATION_PLACE_ID, place), [place]);
  useEffect(() => () => publishPlace(CONVERSATION_PLACE_ID, null), []);
  return null;
}
