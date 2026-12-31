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
import type { PlaceLink, PlaceNodeRef, PlaceVm } from "@/components/graph-journey/places/contract";
import { useWindowInFront } from "@/hooks/use-in-front";
import { asOf, titleOf } from "@/lib/companion-rows";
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
  isNeighboursEligible,
  matchConversationRow,
  pullLinkId,
  requestPullConfirm,
  useConversationNeighbours,
  useNeighboursEnvVersion,
} from "./conversation-neighbours";

export { matchConversationRow };

import { publishPlace } from "./published";
import { CONVERSATION_PLACE_ID } from "./requested-place";
import { sessionLink } from "./session-link";
import { useOnMap } from "./views-here";

const drawFace = () =>
  import("@/components/agents-inside/stone-face").then((module) => module.StoneFace);

/** Quiet note shown on the conversation stone when a neighbour read was cut short or failed. */
export const PARTIAL_NEIGHBOURS_NOTE = "Some links could not be checked.";

/** Fallback quiet note shown when a linked machine's row is stale (`machine.oldMs !== null`). */
export const REMOTE_STALE_NOTE = "Last heard from this machine earlier; links may be out of date.";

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

interface UnresolvedEntry {
  key: string;
  baseId: string;
  server: string | undefined;
  link: PlaceLink;
}

const normServer = (value: string | null | undefined): string | undefined => {
  if (value === null || value === undefined) return undefined;
  const trimmed = value.trim();
  return trimmed === "" ? undefined : trimmed;
};

const safeTitle = (raw: string): string => plain(raw).trim() || "Untitled";

function parseNodeTarget(link: string): { domain: string; nodeId: string } | null {
  const parsed = parseKeeperLink(link);
  if (parsed === null || parsed.kind !== "node" || !parsed.domain || !parsed.node) return null;
  return { domain: parsed.domain, nodeId: parsed.node };
}

function buildNodeRef(
  server: string | undefined,
  domain: string,
  nodeId: string,
  title: string,
): PlaceNodeRef | undefined {
  if (server === undefined || domain.trim() === "" || nodeId.trim() === "") return undefined;
  return { server, domain, nodeId, title };
}

/**
 * Derive an order-independent, collision-safe link ID from `(baseId, server)`. When only one
 * distinct target uses `baseId`, it keeps the bare `baseId`; when multiple targets share `baseId`
 * across servers, every colliding target carries its `@server` suffix so encounter order never
 * swaps IDs.
 */
function deterministicId(
  baseId: string,
  server: string | undefined,
  counts: ReadonlyMap<string, number>,
): string {
  if ((counts.get(baseId) ?? 0) <= 1) return baseId;
  return `${baseId}@${server ?? "other"}`;
}

function remoteFreshnessNote(
  machine: Pick<ThreadRowVm["machine"], "here" | "oldMs">,
  nowMs: number,
): string | null {
  if (machine.here || machine.oldMs === null) return null;
  const formatted = asOf({ machine: { ...machine, environmentId: "", label: "" } }, nowMs)?.trim();
  if (formatted !== undefined && formatted.length > "as of".length) {
    return `Last heard from this machine (${formatted}); links may be out of date.`;
  }
  return REMOTE_STALE_NOTE;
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

  // Preserve the exact pre-enrichment order when no enriched facts are present, while keeping
  // multi-server identities distinct and order-independent.
  if (enriched == null || (validEnrichedNodes.length === 0 && validEnrichedPulls.length === 0)) {
    const entries: UnresolvedEntry[] = [];
    const seenKeys = new Set<string>();
    const addEntry = (entry: UnresolvedEntry) => {
      if (seenKeys.has(entry.key)) return;
      seenKeys.add(entry.key);
      entries.push(entry);
    };

    if (saved?.kind === "node") {
      const server = normServer(saved.server);
      const title = safeTitle(saved.title.trim() || titleOf(row));
      const nodeRef = buildNodeRef(server, saved.domain, saved.nodeId, title);
      addEntry({
        key: `saved\0${server ?? ""}\0${saved.domain}\0${saved.nodeId}`,
        baseId: "saved",
        server,
        link: {
          id: "saved",
          verb: "Saved in",
          title,
          icon: "file",
          drive: server !== undefined ? { domain: saved.domain, server } : { domain: saved.domain },
          target: { to: "node", link: saved.link },
          ...(nodeRef !== undefined ? { nodeRef } : {}),
        },
      });
    }
    for (const one of session?.sessions ?? []) {
      const link = sessionLink(one);
      const server = normServer(one.server);
      const title = safeTitle(link.title);
      const parsed = parseNodeTarget(one.stone);
      const nodeRef =
        parsed !== null ? buildNodeRef(server, parsed.domain, parsed.nodeId, title) : undefined;
      addEntry({
        key: `session\0${server ?? ""}\0${one.domain}\0${one.node}\0${link.id}`,
        baseId: link.id,
        server,
        link: {
          ...link,
          title,
          detail: link.detail && plain(link.detail),
          drive: server !== undefined ? { domain: one.domain, server } : link.drive,
          ...(nodeRef !== undefined ? { nodeRef } : {}),
        },
      });
    }
    for (const person of session?.people ?? []) {
      if (person.state !== "here" || person.link === null) continue;
      const server = normServer(person.session.server);
      const title = safeTitle(person.name);
      const parsed = parseNodeTarget(person.link);
      const nodeRef =
        parsed !== null ? buildNodeRef(server, parsed.domain, parsed.nodeId, title) : undefined;
      const baseId = `person:${person.link}`;
      addEntry({
        key: `person\0${server ?? ""}\0${person.session.domain}\0${person.link}`,
        baseId,
        server,
        link: {
          id: baseId,
          verb: "Person",
          title,
          icon: "person",
          drive:
            server !== undefined
              ? { domain: person.session.domain, server }
              : { domain: person.session.domain },
          target: { to: "node", link: person.link },
          ...(nodeRef !== undefined ? { nodeRef } : {}),
        },
      });
    }

    const baseIdCounts = new Map<string, number>();
    for (const entry of entries) {
      baseIdCounts.set(entry.baseId, (baseIdCounts.get(entry.baseId) ?? 0) + 1);
    }
    const out: PlaceLink[] = [];
    const seenIds = new Set<string>();
    for (const entry of entries) {
      const id = deterministicId(entry.baseId, entry.server, baseIdCounts);
      if (seenIds.has(id)) continue;
      seenIds.add(id);
      out.push(id === entry.link.id ? entry.link : { ...entry.link, id });
    }
    return out;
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
  const fallbackPeople: UnresolvedEntry[] = [];
  const fallbackSessions: UnresolvedEntry[] = [];
  const seenFallbacks = new Set<string>();

  // Count distinct known servers per `(domain, nodeId)` across all sources so an unknown-server
  // entry only merges when at most one known server exists for that target (order-independent).
  const knownServersByDomainNode = new Map<string, Set<string>>();
  const recordKnownServer = (domain: string, nodeId: string, server: string | undefined) => {
    if (server === undefined) return;
    const key = `${domain}\0${nodeId}`;
    let servers = knownServersByDomainNode.get(key);
    if (servers === undefined) {
      servers = new Set();
      knownServersByDomainNode.set(key, servers);
    }
    servers.add(server);
  };
  if (saved?.kind === "node") {
    recordKnownServer(saved.domain, saved.nodeId, normServer(saved.server));
  }
  for (const one of validEnrichedNodes) {
    recordKnownServer(one.domain, one.nodeId, normServer(one.server));
  }
  for (const person of session?.people ?? []) {
    if (person.state !== "here" || person.link === null) continue;
    const parsed = parseNodeTarget(person.link);
    if (parsed !== null) {
      recordKnownServer(parsed.domain, parsed.nodeId, normServer(person.session.server));
    }
  }
  for (const one of session?.sessions ?? []) {
    const parsed = parseNodeTarget(one.stone);
    if (parsed !== null) {
      recordKnownServer(parsed.domain, parsed.nodeId, normServer(one.server));
    }
  }

  const registerNode = (candidate: Omit<ResolvedNode, "also">) => {
    const key = `${candidate.domain}\0${candidate.nodeId}`;
    const group = byDomainNode.get(key);
    const allowUnknownMerge = (knownServersByDomainNode.get(key)?.size ?? 0) <= 1;
    const existing = group?.find((one) => {
      if (one.server === candidate.server) return true;
      return allowUnknownMerge && (one.server === undefined || candidate.server === undefined);
    });
    if (existing !== undefined) {
      if (existing.server === undefined && candidate.server !== undefined) {
        existing.server = candidate.server;
      }
      if (plain(existing.title).trim() === "" && plain(candidate.title).trim() !== "") {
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
      const baseId = `person:${person.link}`;
      const key = `fallback-person\0${baseId}\0${server ?? ""}`;
      if (!seenFallbacks.has(key)) {
        seenFallbacks.add(key);
        fallbackPeople.push({
          key,
          baseId,
          server,
          link: {
            id: baseId,
            verb: "Person",
            title: safeTitle(person.name),
            icon: "person",
            drive:
              server !== undefined
                ? { domain: person.session.domain, server }
                : { domain: person.session.domain },
            target: { to: "node", link: person.link },
          },
        });
      }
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
      const key = `fallback-session\0${link.id}\0${server ?? ""}`;
      if (!seenFallbacks.has(key)) {
        seenFallbacks.add(key);
        fallbackSessions.push({
          key,
          baseId: link.id,
          server,
          link: {
            ...link,
            title: safeTitle(link.title),
            detail: link.detail && plain(link.detail),
            drive: server !== undefined ? { domain: one.domain, server } : link.drive,
          },
        });
      }
    }
  }

  const baseIdCounts = new Map<string, number>();
  for (const bucket of [
    buckets.saved,
    buckets.person,
    buckets.changed,
    buckets.note,
    buckets.session,
  ]) {
    for (const node of bucket) {
      baseIdCounts.set(node.baseId, (baseIdCounts.get(node.baseId) ?? 0) + 1);
    }
  }
  for (const entry of [...fallbackPeople, ...fallbackSessions]) {
    baseIdCounts.set(entry.baseId, (baseIdCounts.get(entry.baseId) ?? 0) + 1);
  }

  const toPlaceLink = (node: ResolvedNode): PlaceLink => {
    const detailParts = [node.detail, ...node.also.map((k) => PROVENANCE_LABEL[k])].filter(
      (part): part is string => part !== null && part !== "",
    );
    const detail = detailParts.length > 0 ? plain(detailParts.join(" · ")) : null;
    const drive =
      node.server !== undefined
        ? { domain: node.domain, server: node.server }
        : { domain: node.domain };
    const title = safeTitle(node.title);
    const nodeRef = buildNodeRef(node.server, node.domain, node.nodeId, title);
    return {
      id: deterministicId(node.baseId, node.server, baseIdCounts),
      verb: node.verb,
      title,
      ...(detail !== null ? { detail } : {}),
      icon: node.icon,
      drive,
      target: { to: "node", link: node.link },
      ...(nodeRef !== undefined ? { nodeRef } : {}),
    };
  };

  const resolveFallbacks = (entries: readonly UnresolvedEntry[]): PlaceLink[] => {
    const seenIds = new Set<string>();
    const out: PlaceLink[] = [];
    for (const entry of entries) {
      const id = deterministicId(entry.baseId, entry.server, baseIdCounts);
      if (seenIds.has(id)) continue;
      seenIds.add(id);
      out.push(id === entry.link.id ? entry.link : { ...entry.link, id });
    }
    return out;
  };

  const pullBucket: PlaceLink[] = [];
  const seenPulls = new Set<string>();
  for (const pull of validEnrichedPulls) {
    const id = pullLinkId(pull.repository, pull.number);
    if (seenPulls.has(id)) continue;
    seenPulls.add(id);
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
    [...buckets.person.map(toPlaceLink), ...resolveFallbacks(fallbackPeople)],
    [...buckets.session.map(toPlaceLink), ...resolveFallbacks(fallbackSessions)],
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

/** The file `row` is saved in, read when it is another one, was saved since, or drives/accounts changed. */
function useSaved(row: ThreadRowVm | null, seen: boolean): SavedNodeResolution | null {
  const envVersion = useNeighboursEnvVersion();
  const [found, setFound] = useState<{ of: string; is: SavedNodeResolution } | null>(null);
  const of =
    row?.saved == null
      ? null
      : `${row.machine.environmentId}\0${row.project.key}\0${row.id}\0${row.saved}\0${envVersion}`;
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
  const status = useCompanion((s) => s.status);
  const reason = status?.reason ?? null;
  const active = useCompanion((s) => s.active);
  const other = useCompanion((s) => s.other?.page ?? null);
  // Signed out nothing of it stands on the map. T3 Code that only stopped says so itself, on its stone.
  const access =
    on !== false && reason !== "off" && reason !== "not_connected" && reason !== "revoked";
  // Map presence stays intact across window blur so displayed links and any open PR confirmation
  // are never dismissed while background polling is paused inside the neighbour coordinator.
  const seen = useOnMap(CONVERSATION_PLACE_ID);
  const inFront = useWindowInFront();

  const { threadId, environmentId } = vm;
  const row = useMemo(
    () => matchConversationRow(threadId, environmentId, active?.rows, other?.rows),
    [threadId, environmentId, active, other],
  );

  const saved = useSaved(row, seen && inFront);
  const project = row?.project.key ?? null;
  const read = useMemo(
    () => (seen && inFront && project !== null ? () => projectLinks([project]) : null),
    [seen, inFront, project],
  );
  const { found } = useSessionsRead(read, access);
  const session = project === null ? undefined : found?.of[project];

  const listingLive =
    active?.live === true && (row === null || active.rows.includes(row) || other?.live === true);
  const eligible = isNeighboursEligible({ seen, vm, opening, on, status, row, listingLive });
  const neighbours = useConversationNeighbours({
    row,
    seen,
    vm,
    opening,
    on,
    status,
    listingLive,
  });

  const links = useMemo(
    () =>
      row === null ? [] : neighboursOf(row, saved, session, eligible ? neighbours.enriched : null),
    [row, saved, session, eligible, neighbours.enriched],
  );
  const remoteHere = row?.machine.here ?? true;
  const remoteOldMs = row?.machine.oldMs ?? null;
  const remoteNote = useMemo(
    () =>
      !remoteHere && remoteOldMs !== null
        ? remoteFreshnessNote({ here: false, oldMs: remoteOldMs }, Date.now())
        : null,
    [remoteHere, remoteOldMs],
  );
  const note = eligible && neighbours.partial ? PARTIAL_NEIGHBOURS_NOTE : remoteNote;
  const place = useMemo(
    () => conversationVm({ vm, opening, refusal, access }, row, links, note),
    [vm, opening, refusal, access, row, links, note],
  );
  useEffect(() => publishPlace(CONVERSATION_PLACE_ID, place), [place]);
  useEffect(() => () => publishPlace(CONVERSATION_PLACE_ID, null), []);
  return null;
}
