/**
 * Drop & paste target resolution for Story 4.1 (loaded lazily with `inbox-drop-dialog.tsx` so
 * `river-view.tsx`'s initial chunk stays within `check:journey-chunks`).
 */
import type { DomainVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { classifyAddress, firstDroppedAddress } from "@/lib/sources/classify-address";
import { type Atlas, driveKey, type Place } from "./atlas";
import type { PlaceVm } from "./places/contract";
import type { InboxDropPlace, InboxDropRequest } from "./use-inbox-drop";

export type DropHit =
  | { kind: "inbox"; stoneId?: string; element: Element }
  | { kind: "stone"; stoneId: string; title: string; element: Element };

/** Pure hit-test: determine whether `element` lies on the inbox place/flag/stone or another stone. */
export function hitDropTarget(
  element: Element | null,
  ctx: {
    stones: readonly GraphRiverStoneVm[];
    placeHereId: string | null;
    inFolderId: string | null;
    viewEl: Element | null;
  },
): DropHit | null {
  if (element === null) return null;
  const placeStone = element.closest('[data-place-stone="inbox"]');
  if (placeStone !== null) return { kind: "inbox", element: placeStone };
  const placeStrip = element.closest('[data-place-strip="inbox"]');
  if (placeStrip !== null) return { kind: "inbox", element: placeStrip };
  const placePin = element.closest('[data-place-pin="inbox"]');
  if (placePin !== null) return { kind: "inbox", element: placePin };

  const stoneEl = element.closest<HTMLElement>("[data-stone]");
  const stoneId = stoneEl?.dataset.stone;
  if (
    stoneEl !== null &&
    stoneId !== undefined &&
    stoneId !== "journey-search" &&
    stoneId !== "journey-came-from"
  ) {
    const stone = ctx.stones.find(({ node }) => node.id === stoneId);
    if (stone !== undefined) {
      if (
        stone.node.module === "inbox" ||
        (ctx.inFolderId === "inbox" && stoneEl.dataset.place === "river")
      ) {
        return { kind: "inbox", stoneId, element: stoneEl };
      }
      return { kind: "stone", stoneId, title: stone.node.title, element: stoneEl };
    }
  }

  if (ctx.placeHereId === "inbox" && ctx.viewEl !== null && ctx.viewEl.contains(element)) {
    const box = ctx.viewEl.querySelector('[data-place-stone="inbox"]') ?? ctx.viewEl;
    return { kind: "inbox", element: box };
  }
  return null;
}

/** Domains named by the Inbox place's `folders` (`keeper://d/<domain>/node/...`). */
function inboxDomainsOf(inboxPlace: PlaceVm | undefined): Set<string> {
  const domains = new Set<string>();
  for (const link of inboxPlace?.folders ?? []) {
    const match = /^keeper:\/\/d\/([^/]+)\//i.exec(link);
    if (match?.[1] !== undefined) domains.add(decodeURIComponent(match[1]));
  }
  return domains;
}

/** Resolve candidate `(drive, targetNodeId)` pairs for `hit` across visible drives on the map. */
export function resolveDropPlaces(
  hit: DropHit,
  atlas: Atlas | null,
  hiddenDrives: readonly string[],
  inboxPlace: PlaceVm | undefined,
): InboxDropPlace[] {
  if (atlas === null) return [];
  const visible = (place: Place) => !hiddenDrives.includes(driveKey(place.drive));
  if (hit.kind === "stone") {
    return atlas
      .foldersOf(hit.stoneId)
      .filter(visible)
      .map(({ drive, id }) => ({ drive, id }));
  }
  if (hit.stoneId !== undefined) {
    const ofStone = atlas.foldersOf(hit.stoneId).filter(visible);
    if (ofStone.length > 0) return ofStone.map(({ drive }) => ({ drive, id: null }));
  }
  const visibleDrives: DomainVm[] = atlas.drives.filter(
    (drive) => !hiddenDrives.includes(driveKey(drive)),
  );
  const known = inboxDomainsOf(inboxPlace);
  const matching =
    known.size > 0 ? visibleDrives.filter(({ domain }) => known.has(domain)) : visibleDrives;
  return matching.map((drive) => ({ drive, id: null }));
}

export type DropResolution =
  | { kind: "request"; request: InboxDropRequest }
  | { kind: "refuse"; sentence: string }
  | { kind: "none" };

/** Build an `InboxDropRequest` (or refusal) from a hit target and raw dropped/pasted payload. */
export function buildDropRequest(
  hit: DropHit | null,
  payload:
    | { kind: "paths"; sources: string[] }
    | { kind: "files"; files: File[] }
    | { kind: "text"; uriList: string; plainText: string },
  ctx: {
    atlas: Atlas | null;
    hiddenDrives: readonly string[];
    inboxPlace: PlaceVm | undefined;
  },
): DropResolution {
  if (hit === null) return { kind: "none" };
  let resolved:
    | { kind: "paths"; sources: string[] }
    | { kind: "files"; files: File[] }
    | { kind: "address"; address: string; defaultTitle: string };
  if (payload.kind === "text") {
    const raw = firstDroppedAddress(payload.uriList, payload.plainText);
    const classified = raw === null ? null : classifyAddress(raw);
    if (classified === null) return { kind: "none" };
    resolved = {
      kind: "address",
      address: classified.address,
      defaultTitle: classified.defaultTitle,
    };
  } else {
    resolved = payload;
  }
  const places = resolveDropPlaces(hit, ctx.atlas, ctx.hiddenDrives, ctx.inboxPlace);
  if (places.length === 0) {
    return {
      kind: "refuse",
      sentence:
        hit.kind === "inbox"
          ? "No drive on the map has an inbox."
          : `“${hit.title}” has no folder on a drive to receive items.`,
    };
  }
  return {
    kind: "request",
    request: {
      ...resolved,
      targetTitle: hit.kind === "stone" ? hit.title : null,
      places,
    },
  };
}
