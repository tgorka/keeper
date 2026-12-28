/**
 * Shared synchronous graph-node target resolver for Ask about this (story 3.4).
 *
 * Resolves `{ server, domain, nodeId, title, link }` from the current River model before any
 * asynchronous work begins. Scope equality is `(server, domain, nodeId)`. Validates canonical
 * `nodeLink(domain, nodeId)` round-trip via `parseKeeperLink`, enforces the 1,024-byte link limit
 * and forbidden-escape rules, excludes synthetic roots/places and stale models, and refuses when
 * two held servers share the same domain (even if one is hidden from the map).
 */
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { knownLeaf } from "@/lib/leaf-key";
import { nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import {
  ALL_DRIVES,
  type Atlas,
  type AtlasFrame,
  driveKey,
  type FinderHit,
  type Place,
  type SearchHit,
} from "./atlas";
import { rowOf } from "./layout";
import type { OpenLeaf } from "./open-file/use-open-file";
import type { PlaceLink, PlaceNodeRef, PlaceRow, PlaceVm } from "./places/contract";
import type { LinkState } from "./places/links";
import { SEARCH_STONE } from "./search-found";
import type { Inspector } from "./use-inspector";

/** Refusal when two held servers share the same domain (even if one is hidden from the map). */
export const DUPLICATE_DOMAIN_REFUSAL = "This link could lead to more than one drive.";

const MAX_LINK_BYTES = 1_024;
const FORBIDDEN_LINK_ESCAPE = /%(?:2f|5c|2e|25|00)/i;
const BAD_NODE_CHAR =
  // biome-ignore lint/suspicious/noControlCharactersInRegex: explicitly rejects control characters in node IDs.
  /[\u0000-\u001f\u007f-\u009f\ud800-\udfff\u2028\u2029\u202a-\u202e\u2066-\u2069\ufeff\ufffd/\\]/;
const UTF8_ENCODER = new TextEncoder();
const NONE: AskNodeResolution = { kind: "none" };
const SYNTHETIC_IDS = new Set(["", SEARCH_STONE, "journey-place", "journey-came-from"]);

/** Verified synchronous Ask target scoped by server, domain, and local graph node ID. */
export interface AskNodeTarget {
  server: string;
  domain: string;
  nodeId: string;
  title: string;
  link: string;
  /** True when the resolved stone exists across multiple visible drives on the map. */
  merged?: boolean;
}

export type AskNodeResolution =
  | { kind: "target"; target: AskNodeTarget }
  | { kind: "refuse"; sentence: string }
  | { kind: "none" };

/** Scope equality by `(server, domain, nodeId)` alone. */
export const sameAskTarget = (
  a: Pick<AskNodeTarget, "server" | "domain" | "nodeId"> | null | undefined,
  b: Pick<AskNodeTarget, "server" | "domain" | "nodeId"> | null | undefined,
): boolean =>
  a != null && b != null && a.server === b.server && a.domain === b.domain && a.nodeId === b.nodeId;

/** Whether two distinct held servers in `drives` (including hidden ones) share `domain`. */
export function hasDuplicateDomain(drives: readonly DomainVm[], domain: string): boolean {
  let seen: string | null = null;
  for (const d of drives) {
    if (d.domain !== domain) continue;
    if (seen !== null && seen !== d.server) return true;
    seen = d.server;
  }
  return false;
}

/** Validate a candidate `{ server, domain, nodeId, title }` against held drives and canonical link rules. */
export function validateAskTarget(
  candidate: { server: string; domain: string; nodeId: string; title: string; merged?: boolean },
  drives: readonly DomainVm[] | null | undefined,
): AskNodeResolution {
  const { server, domain, nodeId, title, merged } = candidate;
  if (
    !server ||
    !domain ||
    !nodeId ||
    nodeId === "." ||
    nodeId === ".." ||
    BAD_NODE_CHAR.test(nodeId)
  ) {
    return NONE;
  }
  if (drives != null) {
    if (hasDuplicateDomain(drives, domain))
      return { kind: "refuse", sentence: DUPLICATE_DOMAIN_REFUSAL };
    if (!drives.some((d) => d.server === server && d.domain === domain)) return NONE;
  }
  const link = nodeLink(domain, nodeId);
  if (UTF8_ENCODER.encode(link).length > MAX_LINK_BYTES || FORBIDDEN_LINK_ESCAPE.test(link))
    return NONE;
  const parsed = parseKeeperLink(link);
  if (
    parsed?.kind !== "node" ||
    parsed.domain !== domain ||
    parsed.node !== nodeId ||
    nodeLink(parsed.domain, parsed.node) !== link
  ) {
    return NONE;
  }
  return {
    kind: "target",
    target: { server, domain, nodeId, title, link, ...(merged ? { merged: true } : {}) },
  };
}

export interface ResolveAtlasNodeOptions {
  atlas: Atlas | null;
  hidden: readonly string[];
  explicitDrive?: DomainVm | null;
  inspectorChoice?: { nodeId: string | null; at: Place | null; open: boolean } | null;
}

/** Resolve an Atlas node/stone id: explicit drive -> matching Inspector choice -> first visible place. */
export function resolveAtlasNode(
  id: string,
  title: string,
  { atlas, hidden, explicitDrive = null, inspectorChoice = null }: ResolveAtlasNodeOptions,
): AskNodeResolution {
  if (atlas === null || SYNTHETIC_IDS.has(id)) return NONE;
  const raw = atlas.placesOf(id);
  if (raw.length === 0) return NONE;
  const root = atlas.isRoot(id);
  if (root && (raw.length > 1 || title === ALL_DRIVES)) return NONE;
  const places = root ? atlas.foldersOf(id) : raw;
  const visible = places.filter(({ drive }) => !hidden.includes(driveKey(drive)));
  let chosen: Place | undefined;
  if (explicitDrive !== null) {
    const key = driveKey(explicitDrive);
    chosen = places.find(({ drive }) => driveKey(drive) === key);
  } else {
    if (inspectorChoice?.open && inspectorChoice.nodeId === id && inspectorChoice.at !== null) {
      const key = driveKey(inspectorChoice.at.drive);
      chosen = visible.find(({ drive }) => driveKey(drive) === key);
    }
    chosen ??= visible[0];
  }
  if (chosen === undefined) return NONE;
  return validateAskTarget(
    {
      server: chosen.drive.server,
      domain: chosen.drive.domain,
      nodeId: chosen.id,
      title,
      merged: explicitDrive === null && visible.length > 1,
    },
    atlas.drives,
  );
}

/** Resolve a search hit using its `placed.node` and explicit `hit.drive` (never raw `hit.file`). */
export const resolveSearchHit = (
  hit: SearchHit | null | undefined,
  atlas: Atlas | null,
  hidden: readonly string[],
): AskNodeResolution =>
  hit?.placed == null || atlas === null
    ? NONE
    : resolveAtlasNode(hit.placed.node.id, hit.placed.node.title, {
        atlas,
        hidden,
        explicitDrive: hit.drive,
      });

export interface PlaceNodeResolverContext {
  atlas?: Atlas | null;
  /** Currently rendered River frame: provides fresh live place proof without relying on forgotten Atlas history. */
  frame?: AtlasFrame | null;
  /** Currently resolved live link proof (e.g. `places.links.proof`); never accepts gone, failed, or stale links. */
  getLink?: (link: string) => LinkState | undefined;
  /**
   * Whether the currently displayed `frame` holds fresh (non-invalidated) evidence for a drive
   * (`driveKey(drive)`). When returning `false`, untyped links cannot qualify from the retained frame.
   */
  isFrameDriveFresh?: (driveKey: string) => boolean;
}

function frameHasLivePlace(
  frame: AtlasFrame,
  atlas: Atlas,
  server: string,
  domain: string,
  nodeId: string,
): boolean {
  const matches = (id: string) =>
    atlas
      .placesOf(id)
      .some(
        (place) =>
          place.drive.server === server && place.drive.domain === domain && place.id === nodeId,
      );
  for (const step of frame.path) {
    if (matches(step.id)) return true;
  }
  for (const stone of frame.stones) {
    if (matches(stone.node.id)) return true;
    for (const row of stone.rows) {
      const rowNode = "node" in row ? row.node : (row as unknown as GraphRiverNodeVm);
      if (rowNode !== undefined && matches(rowNode.id)) return true;
    }
  }
  return false;
}

/**
 * Resolve a typed `PlaceNodeRef` or a freshly proved live node-link target on a feature row
 * or bank neighbour. Never accepts an arbitrary parsable `keeper://` string whose node is gone,
 * stale after refresh failure, or only present in forgotten Atlas history (story 3.4).
 */
export function resolvePlaceNode(
  source:
    | Pick<PlaceRow, "title" | "drive" | "nodeRef" | "target">
    | Pick<PlaceLink, "title" | "drive" | "nodeRef" | "target">,
  drives: readonly DomainVm[],
  context?: PlaceNodeResolverContext,
): AskNodeResolution {
  const t = source.target;
  const targetLink = t !== undefined && (t.to === "node" || t.to === "file") ? t.link : null;
  const linkState = targetLink === null ? undefined : context?.getLink?.(targetLink);
  if (typeof linkState === "string" || linkState?.stale === true) return NONE;

  if (source.nodeRef !== undefined) return validateAskTarget(source.nodeRef, drives);

  if (targetLink === null) return NONE;
  const parsed = parseKeeperLink(targetLink);
  if (
    parsed?.kind !== "node" ||
    typeof parsed.domain !== "string" ||
    typeof parsed.node !== "string" ||
    nodeLink(parsed.domain, parsed.node) !== targetLink
  ) {
    return NONE;
  }
  if (hasDuplicateDomain(drives, parsed.domain))
    return { kind: "refuse", sentence: DUPLICATE_DOMAIN_REFUSAL };

  const expectedServer =
    typeof source.drive?.server === "string" && source.drive.server !== ""
      ? source.drive.server
      : null;

  // 1. Fresh non-stale live entry from `places.links.proof(link)` with exact verified drive and node.
  if (linkState !== undefined) {
    if (linkState.drive.domain !== parsed.domain) return NONE;
    if (expectedServer !== null && linkState.drive.server !== expectedServer) return NONE;
    if (linkState.nodeId !== undefined) {
      if (linkState.nodeId !== parsed.node) return NONE;
    } else if (context?.atlas != null) {
      const hasExactPlace = context.atlas
        .placesOf(linkState.hit.node.id)
        .some(
          (place) =>
            place.drive.server === linkState.drive.server &&
            place.drive.domain === parsed.domain &&
            place.id === parsed.node,
        );
      if (!hasExactPlace) return NONE;
    }
    return validateAskTarget(
      {
        server: linkState.drive.server,
        domain: linkState.drive.domain,
        nodeId: parsed.node,
        title: linkState.hit.node.title || source.title,
      },
      drives,
    );
  }

  // 2. Active live place currently rendered in `frame` (never historical `atlas.placesOf` across
  //    `forget()`, and never a retained display frame invalidated by a tick, overflow, or watch loss).
  if (context?.atlas != null && context.frame != null) {
    const drive = drives.find(
      (d) => d.domain === parsed.domain && (expectedServer === null || d.server === expectedServer),
    );
    if (drive === undefined) return NONE;
    if (context.isFrameDriveFresh?.(driveKey(drive)) === false) return NONE;
    if (frameHasLivePlace(context.frame, context.atlas, drive.server, drive.domain, parsed.node)) {
      return validateAskTarget(
        { server: drive.server, domain: drive.domain, nodeId: parsed.node, title: source.title },
        drives,
      );
    }
  }

  return NONE;
}

/** Resolve a loaded, non-editing Inspector model matching `inspectedAt`. */
export function resolveInspectorTarget(
  inspector: Inspector | null,
  inspectedAt: Place | null,
  drives: readonly DomainVm[] | null | undefined,
): AskNodeResolution {
  if (
    inspector === null ||
    inspectedAt === null ||
    inspector.status !== "ready" ||
    inspector.error !== null ||
    inspector.editing ||
    inspector.model === null ||
    inspector.model.node.id !== inspectedAt.id ||
    inspector.driveKey !== driveKey(inspectedAt.drive)
  ) {
    return NONE;
  }
  return validateAskTarget(
    {
      server: inspectedAt.drive.server,
      domain: inspectedAt.drive.domain,
      nodeId: inspector.model.node.id,
      title: inspector.model.node.title,
    },
    drives,
  );
}

/** Resolve a currently shown open file from `openLeaf.place` and matching leaf title. */
export const resolveOpenFileTarget = (
  leaf: OpenLeaf | null,
  drives: readonly DomainVm[] | null | undefined,
): AskNodeResolution => {
  // One the map has no node for is no target.
  const known = leaf && knownLeaf(leaf);
  return known === null
    ? NONE
    : validateAskTarget(
        {
          server: known.place.drive.server,
          domain: known.place.drive.domain,
          nodeId: known.place.id,
          title: known.node.title,
        },
        drives,
      );
};

/** Resolve a typed `PlaceNodeRef` directly (e.g. a chosen Person face). */
export const resolveNodeRef = (
  ref: PlaceNodeRef | undefined,
  drives: readonly DomainVm[],
): AskNodeResolution => (ref === undefined ? NONE : validateAskTarget(ref, drives));

export interface RiverFocusContext {
  activeElement: Element | null;
  viewEl: HTMLElement | null;
  mapEl: HTMLElement | null;
  atlas: Atlas | null;
  frame: AtlasFrame | null;
  hidden: readonly string[];
  current: GraphRiverStoneVm | null;
  finderHits: readonly FinderHit[];
  selection: { id: string; node: GraphRiverNodeVm | null; connections?: unknown } | null;
  crumbs: readonly GraphRiverNodeVm[];
  lastCrumb: GraphRiverNodeVm | null;
  found: { hits: readonly SearchHit[] } | null;
  picked: SearchHit | null;
  placeHere: PlaceVm | null;
  inFolder: PlaceVm | null;
  inspectorOpen: boolean;
  inspected: string | null;
  inspectedAt: Place | null;
  inspector: Inspector | null;
  ofNode: boolean;
  filed: boolean;
  openLeaf: OpenLeaf | null;
  fileOwnsEvent: boolean;
  getLink?: (link: string) => LinkState | undefined;
  isFrameDriveFresh?: (driveKey: string) => boolean;
}

const rowAtEl = (el: Element | null): HTMLElement | null =>
  el?.closest<HTMLElement>("[data-row]") ??
  el?.closest(".journey-face-row, td")?.querySelector<HTMLElement>("[data-row]") ??
  null;

function titleFor(id: string, ctx: RiverFocusContext): string | null {
  return (
    ctx.finderHits.find((h) => h.node.id === id)?.node.title ??
    (ctx.selection?.id === id ? ctx.selection.node?.title : undefined) ??
    (ctx.frame === null ? undefined : rowOf(ctx.frame, id)?.title) ??
    ctx.frame?.stones.find((s) => s.node.id === id)?.node.title ??
    (ctx.lastCrumb?.id === id ? ctx.lastCrumb.title : undefined) ??
    ctx.crumbs.find((c) => c.id === id)?.title ??
    ctx.found?.hits.find((h) => h.placed?.node.id === id)?.placed?.node.title ??
    null
  );
}

/**
 * Resolve the single Ask target for River keyboard activation (`Alt+A`):
 * 1. Focused rendered graph target wins over selection, with no fallback from unresolved focus.
 * 2. Unoccupied ground / body resolves to the foremost surface's default; map beneath never supplies one.
 */
export function resolveRiverFocusTarget(ctx: RiverFocusContext): AskNodeResolution {
  const { atlas, hidden, activeElement: active } = ctx;
  if (atlas === null) return NONE;
  const drives = atlas.drives;
  const opts: ResolveAtlasNodeOptions = {
    atlas,
    hidden,
    inspectorChoice: { nodeId: ctx.inspected, at: ctx.inspectedAt, open: ctx.inspectorOpen },
  };
  const byId = (id: string, explicit?: string): AskNodeResolution => {
    const title = explicit ?? titleFor(id, ctx);
    return title === null ? NONE : resolveAtlasNode(id, title, opts);
  };

  if (
    ctx.filed &&
    ctx.openLeaf !== null &&
    (ctx.fileOwnsEvent || active?.closest("[data-file-box]") != null)
  ) {
    return resolveOpenFileTarget(ctx.openLeaf, drives);
  }
  if (active?.closest(".journey-water-inspector") != null) {
    return ctx.inspectorOpen && ctx.ofNode
      ? resolveInspectorTarget(ctx.inspector, ctx.inspectedAt, drives)
      : NONE;
  }
  if (ctx.placeHere?.face.draw !== undefined && ctx.found === null) {
    const pLink = active?.closest<HTMLElement>("[data-place-link]") ?? null;
    if (pLink === null) return NONE;
    const link = ctx.placeHere.face.links.find((l) => l.id === pLink.dataset.placeLink);
    return link === undefined
      ? NONE
      : resolvePlaceNode(link, drives, {
          atlas,
          frame: ctx.frame,
          getLink: ctx.getLink,
          isFrameDriveFresh: ctx.isFrameDriveFresh,
        });
  }

  const ground =
    active === null ||
    active === document.body ||
    active === document.documentElement ||
    active === ctx.viewEl ||
    active === ctx.mapEl ||
    active.matches("[data-search-answer], [data-focus-home]");

  if (!ground && active !== null) {
    if (active.closest("[data-ask-none]") !== null) return NONE;
    const explicit = active.closest<HTMLElement>("[data-ask-node]");
    if (explicit !== null) return byId(explicit.dataset.askNode ?? "", explicit.dataset.askTitle);
    if (active.closest(".journey-breadcrumb") !== null) {
      const c = active.closest<HTMLElement>("[data-crumb-node]");
      return c === null ? NONE : byId(c.dataset.crumbNode ?? "", c.dataset.crumbTitle);
    }
    const pRow =
      active.closest<HTMLElement>("[data-place-row]") ??
      active.closest(".place-row")?.querySelector<HTMLElement>("[data-place-row]") ??
      null;
    if (pRow !== null) {
      const row = (ctx.placeHere ?? ctx.inFolder)?.face.rows.find(
        (r) => r.id === pRow.dataset.placeRow,
      );
      return row === undefined
        ? NONE
        : resolvePlaceNode(row, drives, {
            atlas,
            frame: ctx.frame,
            getLink: ctx.getLink,
            isFrameDriveFresh: ctx.isFrameDriveFresh,
          });
    }
    const pLink = active.closest<HTMLElement>("[data-place-link]");
    if (pLink !== null) {
      const link = (ctx.placeHere ?? ctx.inFolder)?.face.links.find(
        (l) => l.id === pLink.dataset.placeLink,
      );
      return link === undefined
        ? NONE
        : resolvePlaceNode(link, drives, {
            atlas,
            frame: ctx.frame,
            getLink: ctx.getLink,
            isFrameDriveFresh: ctx.isFrameDriveFresh,
          });
    }
    if (active.closest("[data-place-strip]") !== null) return NONE;
    const preview = active.closest<HTMLElement>("[data-preview]");
    if (preview !== null) return byId(preview.dataset.preview ?? "", preview.dataset.previewTitle);
    const rowEl = rowAtEl(active);
    if (rowEl !== null) {
      const rowId = rowEl.dataset.row ?? "";
      return rowEl.dataset.rowOf === SEARCH_STONE || ctx.found !== null
        ? resolveSearchHit(
            ctx.found?.hits.find((h) => h.id === rowId),
            atlas,
            hidden,
          )
        : byId(rowId);
    }
    const stoneBtn = active.closest<HTMLElement>("[data-stone-button]");
    if (stoneBtn !== null)
      return byId(stoneBtn.dataset.stoneButton ?? "", stoneBtn.dataset.stoneTitle);
    const owning = active.closest<HTMLElement>("[data-stone]");
    if (
      owning !== null &&
      owning.dataset.stone !== SEARCH_STONE &&
      active.closest(".journey-all-button") !== null
    ) {
      return byId(owning.dataset.stone ?? "", owning.dataset.stoneTitle);
    }
    return NONE;
  }

  if (ctx.filed && ctx.openLeaf !== null) return resolveOpenFileTarget(ctx.openLeaf, drives);
  if (ctx.found !== null) return resolveSearchHit(ctx.picked, atlas, hidden);
  if (ctx.placeHere !== null) return resolveNodeRef(ctx.placeHere.face.nodeRef, drives);
  if (ctx.frame === null) return NONE;
  if (ctx.selection !== null) {
    const resolved = byId(ctx.selection.id);
    if (resolved.kind !== "none") return resolved;
    if (ctx.selection.connections !== undefined) return NONE;
  }
  return ctx.current === null
    ? NONE
    : resolveAtlasNode(ctx.current.node.id, ctx.current.node.title, opts);
}
