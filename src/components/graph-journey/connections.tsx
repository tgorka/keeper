import {
  ArrowDownLeft,
  ArrowLeft,
  ArrowUpRight,
  ChevronLeft,
  ChevronRight,
  FileText,
} from "lucide-react";
import { type MouseEvent, type ReactNode, useEffect, useId, useRef, useState } from "react";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { Atlas, FinderHit } from "./atlas";
import { connectionFilter, readLinks } from "./connection-read";
import { NodeDrives } from "./drive-marks";
import { edgePath } from "./layout";
import { LocationFlag } from "./stone";
import { Boulder } from "./stone-face";
import type { WritingLayout } from "./writing-layout";
import "./connections.css";

const failed = logFailure("journey.connections");
const words = new Map([
  ["links_to", "Links to"],
  ["sources", "Sources"],
  ["superseded_by", "Replaced by"],
  ["variant_of", "Variant of"],
  ["about", "About"],
]);
interface Member {
  id: string;
  hit: FinderHit;
}
interface Group {
  key: string;
  incoming: boolean;
  title: string;
  members: Member[];
}

export async function connectionsOf(atlas: Atlas, file: string, signal: AbortSignal) {
  const place = atlas.placesOf(file)[0];
  if (!place) throw new Error("File unavailable");
  const { drive, id } = place;
  const groups = new Map<string, Group>();
  let revision: string | undefined;
  let offset = 0;
  const seen = new Set<string>();
  // The reply can stop at a byte limit as well as a row limit. Continue
  // in edge order, never joining two revisions into one supposed total.
  for (;;) {
    const result = await readLinks(
      atlas,
      drive,
      `MATCH (n {id: $file})-[r]-(other) WHERE ${connectionFilter}
       RETURN DISTINCT r.id AS edge, r, other ORDER BY edge SKIP ${offset}`,
      { file: id },
    );
    signal.throwIfAborted();
    if (revision !== undefined && revision !== result.revision) throw new Error("Links changed");
    revision = result.revision;
    const before = seen.size;
    for (const [, relation, other] of result.rows) {
      const edge = relation.relations[0];
      const node = other.nodes[0];
      if (
        !edge ||
        !node ||
        !(
          (edge.from === id && edge.to === node.node.id) ||
          (edge.to === id && edge.from === node.node.id)
        )
      )
        throw new Error("Missing link endpoint");
      if (seen.has(edge.id)) continue;
      seen.add(edge.id);
      const hit = atlas.hitOf(drive, node).placed;
      if (!hit) throw new Error("Unknown destination");
      const incoming = edge.from !== id;
      const key = (incoming ? "in:" : "out:") + edge.relation;
      let group = groups.get(key);
      if (!group) {
        const title = words.get(edge.relation.replace(/^(okf|keeper):/, "")) ?? edge.relation;
        group = { key, incoming, title, members: [] };
        groups.set(key, group);
      }
      group.members.push({ id: edge.id, hit });
    }
    if (!result.truncated) break;
    if (before === seen.size) throw new Error("Missing links");
    offset += result.rows.length;
  }
  return [...groups.values()].sort(
    (a, b) => Number(b.incoming) - Number(a.incoming) || a.title.localeCompare(b.title),
  );
}

export interface LinkPosition {
  group?: string;
  offset: number;
}
export interface LinkDrawing {
  face: ReactNode;
  side: ReactNode;
  edges: ReactNode;
}
interface Props {
  atlas: Atlas;
  file: GraphRiverNodeVm;
  revision: string;
  cutout: string;
  layout: WritingLayout;
  talking: boolean;
  position: LinkPosition;
  onPosition(position: LinkPosition): void;
  onBack(): void;
  onOpen?(): void;
  onVisit(hit: FinderHit): void;
  onMenu(event: MouseEvent<HTMLElement>): void;
  children(drawing: LinkDrawing): ReactNode;
}

export function Connections({
  atlas,
  file,
  revision,
  cutout,
  layout,
  talking,
  position,
  onPosition,
  onBack,
  onOpen,
  onVisit,
  onMenu,
  children,
}: Props) {
  const [answer, show] = useState<Group[] | null>();
  const [attempt, retry] = useState(0);
  const back = useRef<HTMLButtonElement>(null);
  const marker = useId();
  useEffect(() => {
    back.current?.focus({ preventScroll: true });
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the replica revision and Retry both invalidate the reading.
  useEffect(() => {
    const request = new AbortController();
    show(undefined);
    void connectionsOf(atlas, file.id, request.signal).then(show, (error) => {
      if (request.signal.aborted) return;
      failed(error);
      show(null);
    });
    return () => request.abort();
  }, [atlas, file.id, revision, attempt]);

  const { river, side, ask } = layout;
  const groups = answer ?? [];
  const total = groups.reduce((n, g) => n + g.members.length, 0);
  const active = groups.find((g) => g.key === position.group) ?? groups[0];
  const members = active?.members ?? [];
  const available = ask.top - 82;
  const size = available >= 375 ? 3 : 2;
  const start = position.offset >= members.length ? 0 : Math.floor(position.offset / size) * size;
  const visible = talking ? [] : members.slice(start, start + size);
  const step = Math.min(194, available / Math.max(1, visible.length));
  const width = Math.min(side.width, step * 1.95);
  const stones = visible.map(({ hit, id }, i) => ({
    hit,
    id,
    bounds: {
      left: side.left + (side.width - width) / 2,
      top: 70 + (available - step * visible.length) / 2 + step * i,
      width,
      height: step - 10,
    },
  }));
  // The fixed title is the anchor even when the list of kinds is scrolled.
  const here = { x: river.left + river.width * 0.9, y: river.top + river.height * 0.135 + 54 };
  const face = (
    <li
      className="journey-stone journey-stone-expanded"
      data-placed=""
      data-place="river"
      data-stone={file.id}
      style={river}
      onContextMenu={(event) => {
        event.stopPropagation();
        onMenu(event);
      }}
    >
      <LocationFlag expanded />
      <Boulder cutout={cutout} />
      <div className="journey-face connections" data-stone-no-activate="">
        <div className="connections-bar">
          <button ref={back} type="button" onClick={onBack}>
            <ArrowLeft size={15} aria-hidden />
            Files
          </button>
          <span className="journey-face-kicker">Connections</span>
          {onOpen && (
            <button type="button" onClick={onOpen}>
              Open file <ArrowUpRight size={15} aria-hidden />
            </button>
          )}
        </div>
        <div className="connections-title">
          <FileText size={21} aria-hidden />
          <h3 title={file.title}>{file.title}</h3>
          <NodeDrives id={file.id} />
          {answer && (
            <span>
              {total} {total === 1 ? "link" : "links"}
            </span>
          )}
        </div>
        {answer === null ? (
          <p role="alert">
            Could not read this file’s connections.{" "}
            <button type="button" onClick={() => retry(attempt + 1)}>
              Retry
            </button>
          </p>
        ) : !active ? (
          <p role="status">{answer ? "No connections." : "Reading connections…"}</p>
        ) : (
          <div className="connections-list">
            {[true, false].map((incoming) => {
              const section = groups.filter((g) => g.incoming === incoming);
              const direction = incoming ? "Incoming" : "Outgoing";
              const Arrow = incoming ? ArrowDownLeft : ArrowUpRight;
              return (
                section.length > 0 && (
                  <section key={direction}>
                    <h4>
                      <Arrow size={17} aria-hidden />
                      {direction} <span>{section.reduce((n, g) => n + g.members.length, 0)}</span>
                    </h4>
                    {section.map((group) => {
                      const chosen = group === active;
                      const count = group.members.length;
                      const drawn = `Drawn ${chosen ? visible.length : 0} of ${count}`;
                      return (
                        <div key={group.key}>
                          <button
                            type="button"
                            className="connections-group"
                            aria-pressed={chosen}
                            aria-label={`${direction} ${group.title}. ${drawn}`}
                            onClick={() => onPosition({ group: group.key, offset: 0 })}
                          >
                            {group.title}
                            <span>{drawn}</span>
                            {!talking && <ChevronRight size={16} aria-hidden />}
                          </button>
                          {chosen &&
                            talking &&
                            group.members.map(({ hit, id }) => (
                              <button
                                className="connections-name"
                                key={id}
                                type="button"
                                onClick={() => onVisit(hit)}
                              >
                                {hit.node.title}
                                <span>{hit.collection?.title}</span>
                              </button>
                            ))}
                        </div>
                      );
                    })}
                  </section>
                )
              );
            })}
          </div>
        )}
        {!talking && active && members.length > size && (
          <div className="connections-pager">
            <button
              type="button"
              aria-label="Previous connections"
              disabled={!start}
              onClick={() => onPosition({ group: active.key, offset: start - size })}
            >
              <ChevronLeft size={16} aria-hidden />
            </button>
            <span aria-live="polite">
              {start + 1}–{start + visible.length} of {members.length} · {active.title}
            </span>
            <button
              type="button"
              aria-label="Next connections"
              disabled={start + size >= members.length}
              onClick={() => onPosition({ group: active.key, offset: start + size })}
            >
              <ChevronRight size={16} aria-hidden />
            </button>
          </div>
        )}
      </div>
    </li>
  );
  const bank = stones.map(({ id, hit, bounds }) => (
    <li
      key={id}
      className="journey-stone writing-preview connections-stone"
      data-place="right"
      data-placed=""
      style={bounds}
    >
      <Boulder cutout="rock-lichen" />
      <Boulder cutout="floor-fern" />
      <button type="button" onClick={() => onVisit(hit)} title={hit.node.title}>
        <span className="writing-caption">
          <span className="writing-kind">{hit.collection?.title}</span>
          <strong>
            {hit.node.title} <NodeDrives id={hit.node.id} />
          </strong>
        </span>
      </button>
    </li>
  ));
  const edges = stones.length > 0 && (
    <svg className="connections-lines" aria-hidden="true">
      <defs>
        <marker
          id={marker}
          viewBox="0 0 10 10"
          refX="10"
          refY="5"
          markerWidth="6"
          markerHeight="6"
          orient="auto"
        >
          <path d="M0 0L10 5L0 10Z" fill="currentColor" />
        </marker>
      </defs>
      {stones.map(({ id, bounds }) => {
        const there = { x: bounds.left + bounds.width * 0.1, y: bounds.top + bounds.height / 2 };
        return (
          <path
            key={id}
            className="connections-line"
            markerEnd={`url(#${marker})`}
            d={active?.incoming ? edgePath(there, here) : edgePath(here, there)}
          />
        );
      })}
    </svg>
  );
  return children({ face, side: bank, edges });
}
