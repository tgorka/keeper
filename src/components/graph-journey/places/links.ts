/**
 * What a `keeper://` node link of a pin, a row or a tie is on this map (epic-journey-places): its
 * drive and its place there, found through `link.resolve` and one `graph.river` frame, as every link
 * keeper follows is. A link is kept as it was written and read again, never taken apart here.
 *
 * Kept by link until the drives' rows move: a title may have changed, and the thing may be gone.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import { type Atlas, type FinderHit, isGone } from "../atlas";
import type { RiverTick } from "../use-river";

/** A link's node, with this map's ids. */
export interface Located {
  drive: DomainVm;
  /** As a pick travels by it. */
  hit: FinderHit;
  /** What the node's own stone counts; `null` for a file, which has none. */
  stone: GraphRiverStoneVm | null;
  /** True when a subsequent refresh failed and this entry is retained from an earlier round. */
  readonly stale?: boolean;
}

/** Where a link leads: `gone` its node is not there any more, `away` its drive is not here. */
export type LinkState = Located | "gone" | "away" | "failed";

/** The links of everything `id` stands for: a merged stone has one in each of its drives. */
export const linksOf = (atlas: Atlas, id: string): string[] =>
  atlas.foldersOf(id).map((place) => nodeLink(place.drive.domain, place.id));

const logLink = logFailure("journey.placeLink");

export interface ReadLinkOptions {
  /** Bypass any cached prior positive link hit and resolve live against the current graph. */
  fresh?: boolean;
  /** Require resolution against this exact server when matching a domain. */
  server?: string;
  /** Log only a fixed allowlisted error code on failure (never raw error messages or paths). */
  codeOnlyLog?: boolean;
}

export async function locateLink(
  client: Pick<CoreClient, "call">,
  atlas: Atlas,
  link: string,
  options?: ReadLinkOptions,
): Promise<LinkState> {
  try {
    const target = await client.call("link.resolve", { link });
    if (target.kind !== "node" || target.domain === undefined || target.node === undefined) {
      return "gone";
    }
    if (
      options?.server !== undefined &&
      target.server !== undefined &&
      target.server !== options.server
    ) {
      return "gone";
    }
    const requiredServer = options?.server ?? target.server;
    const drive = atlas.drives.find(
      (one) =>
        one.domain === target.domain &&
        (requiredServer === undefined || one.server === requiredServer),
    );
    if (drive === undefined || atlas.missing.includes(drive)) return "away";
    const frame = await client.call("graph.river", {
      target: { server: drive.server, domain: drive.domain },
      focus: target.node,
      selected: target.node,
      layout: "journey",
      budget: 1,
    });
    const own =
      frame.selected?.id === target.node
        ? frame.selected
        : frame.path.find((step) => step.id === target.node);
    if (own === undefined) return "gone";
    const above = atlas.pathOf(
      drive,
      frame.path.filter((step) => step.id !== target.node),
    );
    const collection = own.kind === "Collection" ? null : (above[above.length - 1] ?? null);
    return {
      drive,
      hit: {
        node: { ...own, id: atlas.idOf(drive, own.id) },
        incoming: 0,
        collection,
        path: above,
      },
      stone:
        own.kind === "Collection"
          ? (frame.stones.find((stone) => stone.node.id === target.node) ?? null)
          : null,
    };
  } catch (error) {
    if (isGone(error)) return "gone";
    if (options?.codeOnlyLog) {
      logLink(Object.assign(new Error("link_read_failed"), { stack: undefined }));
    } else {
      logLink(error);
    }
    return "failed";
  }
}

/** How long a burst of changed rows waits before the links are read again. */
const SETTLE_MS = 1_500;

export interface Links {
  /** `undefined` until it was read once. */
  get(link: string): LinkState | undefined;
  /** Read it now, or as it was read last unless `options.fresh` is set. */
  read(link: string, options?: ReadLinkOptions): Promise<LinkState>;
}

/** The state of every link of `wanted`, read in the background and again as the drives move. */
export function useLinks(
  client: Pick<CoreClient, "call">,
  atlas: Atlas | null,
  wanted: readonly string[],
  tick: RiverTick,
): Links {
  const [known, setKnown] = useState<ReadonlyMap<string, LinkState>>(new Map());
  const [round, setRound] = useState(0);
  const latest = useRef(known);
  latest.current = known;
  const { seq } = tick;
  const heard = useRef(seq);
  useEffect(() => {
    if (heard.current === seq) return;
    const timer = setTimeout(() => {
      heard.current = seq;
      setRound((n) => n + 1);
    }, SETTLE_MS);
    return () => clearTimeout(timer);
  }, [seq]);

  const key = [...new Set(wanted)].sort().join("\n");
  // A drive that has come says nothing of itself: what was away in it is looked for again.
  const missing = atlas?.missing.map((one) => one.domain).join() ?? "";
  /** What was asked for in this round: another list of links reads only what is new in it. */
  // biome-ignore lint/correctness/useExhaustiveDependencies: each round reads what is known again.
  const asked = useMemo(() => new Set<string>(), [client, atlas, round, missing]);
  const current = useRef(asked);
  current.current = asked;
  useEffect(() => {
    const unread = key.split("\n").filter((link) => link !== "" && !asked.has(link));
    if (atlas === null || unread.length === 0) return;
    for (const link of unread) asked.add(link);
    void Promise.all(
      unread.map(async (link) => [link, await locateLink(client, atlas, link)] as const),
    ).then((read) => {
      for (const [link, state] of read) if (state === "failed") asked.delete(link);
      if (current.current !== asked) return;
      setKnown((held) => {
        const next = new Map(held);
        // What could not be read now keeps what it said before, marked stale until a fresh read succeeds.
        for (const [link, state] of read) {
          if (state !== "failed") {
            next.set(link, state);
          } else {
            const prev = next.get(link);
            if (prev === undefined) next.set(link, state);
            else if (typeof prev !== "string") next.set(link, { ...prev, stale: true });
          }
        }
        return next;
      });
    });
  }, [client, atlas, key, asked]);

  return useMemo(
    () => ({
      get: (link) => known.get(link),
      read: async (link, options) => {
        if (options?.fresh !== true && options?.server === undefined) {
          const held = latest.current.get(link);
          if (held !== undefined && typeof held !== "string" && held.stale !== true) return held;
        }
        return atlas === null ? "away" : locateLink(client, atlas, link, options);
      },
    }),
    [known, client, atlas],
  );
}
