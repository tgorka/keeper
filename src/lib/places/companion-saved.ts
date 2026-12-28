/**
 * Finding each kept conversation's saved file node on the map (story 2.6, CV/AD-2, C2-REQ-17,
 * C2-REQ-18).
 *
 * The link rests solely on `(t3_environment, t3_project, t3_thread)` in each file node's
 * `okf:extra`, never on a title. An unkept conversation is never queried by id, title, or folder
 * and never reaches any graph, drive, log, or synced setting.
 *
 * Edge cases handled explicitly:
 * - Renamed or moved saved file: still matched by `(t3_environment, t3_project, t3_thread)`.
 * - Multi-part conversation (`part: 1, 2, …` in one drive): leads to part 1.
 * - Duplicated saved files: follows the exact recorded path when uniquely matched; otherwise
 *   refuses to guess and never leads to a wrong node.
 * - Deleted saved file: says plainly that the saved file is gone from its drive.
 * - Drive not on this device: says plainly that the drive is not on this device.
 */
import { askGraph } from "@/lib/ask-graph";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import { accountsStore } from "@/lib/stores/accounts";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { environmentOfProject } from "./conversation-ref";

export interface SavedNodeCandidate {
  server: string;
  domain: string;
  nodeId: string;
  title: string;
  environmentId: string;
  projectId: string;
  threadId: string;
  part: number | null;
  entryId: string | null;
}

export interface RecordedEntryCheck {
  exists: boolean;
  nodeId: string | null;
}

export interface SavedNodesIndex {
  /** Graph nodes carrying `(t3_environment, t3_project, t3_thread)` keyed by {@link threadSavedKey}. */
  byThread: ReadonlyMap<string, readonly SavedNodeCandidate[]>;
  /** Domains currently held on this device (`app.domains`). */
  presentDomains: ReadonlySet<string>;
  /** Domains whose graph could not be read on this pass. */
  unread: readonly string[];
  /**
   * Drive-level checks for recorded `keeper://d/<domain>/path/<path>` links, keyed by
   * {@link recordedEntryKey}. Used only to disambiguate duplicated files or distinguish a newly
   * written file waiting for graph indexing from a deleted file.
   */
  entryAt?: ReadonlyMap<string, RecordedEntryCheck>;
}

export type SavedNodeResolution =
  | { kind: "unkept" }
  | {
      kind: "node";
      server?: string;
      link: string;
      domain: string;
      nodeId: string;
      title: string;
    }
  | { kind: "gone"; domain: string; sentence: string }
  | { kind: "duplicate"; count: number; domains: readonly string[]; sentence: string }
  | { kind: "away"; domain: string; sentence: string }
  | { kind: "unread"; domain: string; sentence: string }
  | { kind: "indexing"; domain: string; sentence: string };

export const threadSavedKey = (environmentId: string, projectId: string, threadId: string) =>
  `${environmentId}\0${projectId}\0${threadId}`;

export const recordedEntryKey = (domain: string, path: string) => `${domain}\0${path}`;

/** Parse a `keeper://d/<domain>/path/<path>` saved link from `ThreadRowVm.saved`. */
export function parseSavedPathLink(
  link: string | null | undefined,
): { domain: string; path: string } | null {
  if (!link) return null;
  const parsed = parseKeeperLink(link);
  if (parsed === null || parsed.kind !== "path" || !parsed.domain || !parsed.path) return null;
  return { domain: parsed.domain, path: parsed.path };
}

const isPositiveInt = (value: number | null): value is number =>
  value !== null && Number.isInteger(value) && value >= 1;

/**
 * Whether `candidates` are strictly distinct sequential parts (`part: 1`, `part: 2`, …) of one
 * conversation in a single drive (as opposed to duplicated copies).
 */
function distinctPartsInOneDrive(candidates: readonly SavedNodeCandidate[]): boolean {
  if (candidates.length <= 1) return false;
  const domain = candidates[0].domain;
  const seen = new Set<number>();
  for (const one of candidates) {
    if (one.domain !== domain || !isPositiveInt(one.part) || seen.has(one.part)) return false;
    seen.add(one.part);
  }
  return true;
}

/** Resolve one conversation row against the drives' saved-conversation graph index. */
export function resolveSavedNode(
  row: Pick<ThreadRowVm, "id" | "project" | "saved">,
  index: SavedNodesIndex,
): SavedNodeResolution {
  const env = environmentOfProject(row.project);
  const candidates =
    env === null ? [] : (index.byThread.get(threadSavedKey(env, row.project.id, row.id)) ?? []);
  const recorded = parseSavedPathLink(row.saved);

  if (candidates.length === 0) {
    if (recorded === null) return { kind: "unkept" };
    if (!index.presentDomains.has(recorded.domain)) {
      return {
        kind: "away",
        domain: recorded.domain,
        sentence: `The drive ${recorded.domain} is not on this device.`,
      };
    }
    if (index.unread.includes(recorded.domain)) {
      return {
        kind: "unread",
        domain: recorded.domain,
        sentence: `keeper could not look in ${recorded.domain} just now.`,
      };
    }
    const check = index.entryAt?.get(recordedEntryKey(recorded.domain, recorded.path));
    if (check?.exists && check.nodeId === null) {
      return {
        kind: "indexing",
        domain: recorded.domain,
        sentence: `The saved file in ${recorded.domain} is not on the map yet.`,
      };
    }
    return {
      kind: "gone",
      domain: recorded.domain,
      sentence: `The saved file is gone from ${recorded.domain}.`,
    };
  }

  if (candidates.length === 1) {
    const [only] = candidates;
    return {
      kind: "node",
      server: only.server,
      link: nodeLink(only.domain, only.nodeId),
      domain: only.domain,
      nodeId: only.nodeId,
      title: only.title,
    };
  }

  if (distinctPartsInOneDrive(candidates)) {
    const first = [...candidates].sort((a, b) => (a.part ?? 0) - (b.part ?? 0))[0];
    return {
      kind: "node",
      server: first.server,
      link: nodeLink(first.domain, first.nodeId),
      domain: first.domain,
      nodeId: first.nodeId,
      title: first.title,
    };
  }

  // Duplicated files carrying the same `(t3_environment, t3_project, t3_thread)`: only follow if
  // the exact recorded `(domain, path)` uniquely identifies one of the candidates.
  if (recorded !== null) {
    const check = index.entryAt?.get(recordedEntryKey(recorded.domain, recorded.path));
    if (check?.exists && check.nodeId !== null) {
      const exact = candidates.filter(
        (candidate) => candidate.domain === recorded.domain && candidate.nodeId === check.nodeId,
      );
      if (exact.length === 1) {
        const [matched] = exact;
        return {
          kind: "node",
          server: matched.server,
          link: nodeLink(matched.domain, matched.nodeId),
          domain: matched.domain,
          nodeId: matched.nodeId,
          title: matched.title,
        };
      }
    }
  }

  const domains = [...new Set(candidates.map((candidate) => candidate.domain))];
  return {
    kind: "duplicate",
    count: candidates.length,
    domains,
    sentence:
      "More than one saved file matches this conversation; keeper will not open an ambiguous node.",
  };
}

// ── Graph reader (cached per drive revision) ─────────────────────────────────────────────────

const PAGE = 1_000;
const MOST_FILES = 10 * PAGE;

const savedQuery = (skip: number) =>
  [
    "MATCH (file:File)",
    "WHERE file.`okf:extra`.t3_thread IS NOT NULL",
    "  AND file.`okf:extra`.t3_environment IS NOT NULL",
    "  AND file.`okf:extra`.t3_project IS NOT NULL",
    "RETURN file.id, file.title, file.`okf:extra`.t3_environment, file.`okf:extra`.t3_project, file.`okf:extra`.t3_thread, file.`okf:extra`.part, file.`$locator`.locator",
    `ORDER BY file.id SKIP ${skip}`,
  ].join("\n");

const nonEmpty = (value: unknown): string | null => {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
};

const partOf = (value: unknown): number | null => {
  if (typeof value === "number" && Number.isInteger(value) && value >= 1) return value;
  if (typeof value === "string" && /^\d+$/.test(value.trim())) {
    const parsed = Number.parseInt(value.trim(), 10);
    return Number.isInteger(parsed) && parsed >= 1 ? parsed : null;
  }
  return null;
};

const entryIdOf = (domain: string, value: unknown): string | null => {
  const prefix = `files:${domain}/`;
  return typeof value === "string" && value.startsWith(prefix) ? value.slice(prefix.length) : null;
};

async function readDomainSaved(
  client: Pick<CoreClient, "call">,
  target: DomainVm,
): Promise<SavedNodeCandidate[]> {
  const found: SavedNodeCandidate[] = [];
  let read = 0;
  let more = true;
  while (more && read < MOST_FILES) {
    const answer = await askGraph(client, {
      target,
      query: savedQuery(read),
      limit: PAGE,
    });
    if (answer.problem != null) throw new Error(answer.problem.message);
    for (const row of answer.rows) {
      const [id, title, env, project, thread, part, locator] = row;
      const nodeId = nonEmpty(id?.value);
      const environmentId = nonEmpty(env?.value);
      const projectId = nonEmpty(project?.value);
      const threadId = nonEmpty(thread?.value);
      if (nodeId === null || environmentId === null || projectId === null || threadId === null) {
        continue;
      }
      found.push({
        server: target.server,
        domain: target.domain,
        nodeId,
        title: typeof title?.value === "string" ? title.value : "",
        environmentId,
        projectId,
        threadId,
        part: partOf(part?.value),
        entryId: entryIdOf(target.domain, locator?.value),
      });
    }
    read += answer.rows.length;
    more = answer.truncated && answer.rows.length > 0;
  }
  return found;
}

const driveCacheKey = ({ server, domain }: DomainVm) => JSON.stringify([server, domain]);
let cached = new Map<string, { revision: string; read: Promise<SavedNodeCandidate[]> }>();
const forget = () => {
  cached = new Map();
};
shellRegistryStore.subscribe(forget);
accountsStore.subscribe((now, before) => {
  if (now.accounts !== before.accounts) forget();
});

export function resetSavedNodesCacheForTest(): void {
  forget();
}

async function revisionOf(client: Pick<CoreClient, "call">, target: DomainVm): Promise<string> {
  const { revision } = await client.call("graph.cypher", {
    target,
    query: "RETURN 1",
    check: true,
  });
  return revision;
}

async function cachedDomainSaved(
  client: Pick<CoreClient, "call">,
  target: DomainVm,
): Promise<SavedNodeCandidate[]> {
  const key = driveCacheKey(target);
  const store = cached;
  try {
    const revision = await revisionOf(client, target);
    const hit = store.get(key);
    if (hit !== undefined && hit.revision === revision) return await hit.read;
    const read = readDomainSaved(client, target);
    store.set(key, { revision, read });
    return await read;
  } catch (error) {
    store.delete(key);
    throw error;
  }
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null;

/** Check whether a specific recorded path exists in a drive, and its graph node id if indexed. */
async function checkRecordedPath(
  client: Pick<CoreClient, "call">,
  target: DomainVm,
  path: string,
): Promise<RecordedEntryCheck> {
  try {
    const drivesAnswer = await client.call("files.drives", { target });
    const slash = path.lastIndexOf("/");
    const folder = slash < 0 ? "" : path.slice(0, slash);
    const drives = Array.isArray(drivesAnswer.drives) ? drivesAnswer.drives : [];
    for (const rawDrive of drives) {
      if (!isRecord(rawDrive) || typeof rawDrive.name !== "string") continue;
      try {
        const listing: unknown = await client.call("files.ls", {
          target,
          drive: rawDrive.name,
          path: folder,
        });
        if (!isRecord(listing) || !Array.isArray(listing.entries)) continue;
        for (const raw of listing.entries) {
          if (!isRecord(raw) || raw.path !== path || raw.kind !== "file") continue;
          const nodeId = isRecord(raw.node) && typeof raw.node.id === "string" ? raw.node.id : null;
          return { exists: true, nodeId };
        }
      } catch (raw) {
        if (!(isCoreError(raw) && (raw.code === "NOT_FOUND" || raw.reason === "not_a_folder"))) {
          logFailure("places.companion.savedList")(raw);
        }
      }
    }
  } catch (raw) {
    logFailure("places.companion.savedDrives")(raw);
  }
  return { exists: false, nodeId: null };
}

/**
 * Read the saved-conversation graph index across all drives on this device.
 *
 * `recordedRows` is inspected ONLY for rows whose `saved` link is already non-null (kept rows),
 * and only when disambiguation (duplicate) or indexing-vs-gone confirmation is needed. Unkept rows
 * are never inspected or queried.
 */
export async function readSavedConversationNodes(
  recordedRows: readonly Pick<ThreadRowVm, "id" | "project" | "saved">[] = [],
  client: Pick<CoreClient, "call"> = coreClient(),
): Promise<SavedNodesIndex> {
  const { domains } = await client.call("app.domains", {});
  const presentDomains = new Set(domains.map((one) => one.domain));
  const domainByName = new Map(domains.map((one) => [one.domain, one]));
  for (const key of cached.keys()) {
    if (!domains.some((one) => driveCacheKey(one) === key)) cached.delete(key);
  }

  const byThread = new Map<string, SavedNodeCandidate[]>();
  const unread: string[] = [];

  await Promise.all(
    domains.map(async (target) => {
      try {
        const rows = await cachedDomainSaved(client, target);
        for (const candidate of rows) {
          const key = threadSavedKey(
            candidate.environmentId,
            candidate.projectId,
            candidate.threadId,
          );
          const list = byThread.get(key);
          if (list !== undefined) list.push(candidate);
          else byThread.set(key, [candidate]);
        }
      } catch {
        unread.push(target.domain);
      }
    }),
  );

  // Only inspect exact recorded paths for rows that have `row.saved !== null` AND either:
  // (a) 0 candidates in a present, read domain (indexing vs gone), or
  // (b) >1 candidates that aren't distinct parts in one drive (duplicate disambiguation).
  const entryAt = new Map<string, RecordedEntryCheck>();
  const toCheck = new Map<string, { target: DomainVm; domain: string; path: string }>();
  for (const row of recordedRows) {
    const recorded = parseSavedPathLink(row.saved);
    if (recorded === null) continue;
    const target = domainByName.get(recorded.domain);
    if (target === undefined || unread.includes(recorded.domain)) continue;
    const env = environmentOfProject(row.project);
    const candidates =
      env === null ? [] : (byThread.get(threadSavedKey(env, row.project.id, row.id)) ?? []);
    const needsCheck =
      candidates.length === 0 || (candidates.length > 1 && !distinctPartsInOneDrive(candidates));
    if (!needsCheck) continue;
    const checkKey = recordedEntryKey(recorded.domain, recorded.path);
    if (!toCheck.has(checkKey)) {
      toCheck.set(checkKey, { target, domain: recorded.domain, path: recorded.path });
    }
  }

  await Promise.all(
    [...toCheck.entries()].map(async ([checkKey, { target, path }]) => {
      entryAt.set(checkKey, await checkRecordedPath(client, target, path));
    }),
  );

  return { byThread, presentDomains, unread, entryAt };
}
