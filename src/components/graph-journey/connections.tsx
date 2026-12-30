import {
  ArrowDownLeft,
  ArrowLeft,
  ArrowUpRight,
  ChevronDown,
  ChevronRight,
  FileText,
  MessageCirclePlus,
} from "lucide-react";
import {
  Fragment,
  type MouseEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { flushSync } from "react-dom";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { ASK_ABOUT } from "./ask-gate";
import type { Atlas, FinderHit } from "./atlas";
import { useCame } from "./came";
import { connectionFilter, readLinks } from "./connection-read";
import { NodeDrives } from "./drive-marks";
import { edgePath } from "./layout";
import { ReferenceMark, referenceOf } from "./reference";
import { LocationFlag } from "./stone";
import { Boulder } from "./stone-face";
import type { WritingLayout } from "./writing-layout";
import type { StoneDrawing } from "./writing-stone";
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
  edge?: string;
  top?: number;
  groupsTop?: number;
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
  ask?: {
    title: string;
    shortcut?: string;
    onAsk(options?: { keyboard?: boolean }): void;
  } | null;
  onVisit(hit: FinderHit): void;
  onMenu(event: MouseEvent<HTMLElement>): void;
  children(drawing: StoneDrawing): ReactNode;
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
  ask: askAction = null,
  onVisit,
  onMenu,
  children,
}: Props) {
  const [answer, show] = useState<Group[] | null>();
  const [attempt, retry] = useState(0);
  const back = useRef<HTMLButtonElement>(null);
  const marker = useId();
  const list = useRef<HTMLDivElement>(null);
  const names = useRef<HTMLDivElement>(null);
  const [hover, point] = useState<number>();
  const pointing = useRef(false);
  const activeRow = useRef<HTMLButtonElement>(null);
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
  const faceRef = useRef<HTMLLIElement>(null);
  useCame(faceRef, file.id, active?.key, Boolean(answer), answer === null);
  const members = active?.members ?? [];
  const available = ask.top - 82;
  const size = available >= 375 ? 3 : 2;
  // A link may move after a replica refresh. Follow its identity before its old row number.
  const kept = members.findIndex((member) => member.id === position.edge);
  const row = kept >= 0 ? kept : Math.min(position.offset, members.length - 1);
  const around = hover !== undefined && hover < members.length ? hover : row;
  const start = Math.max(0, Math.floor(around / size) * size);
  // Restore once when the answer arrives. Moving between members must not reset either scroll.
  // biome-ignore lint/correctness/useExhaustiveDependencies: position is the saved visit at the time this group opens.
  useLayoutEffect(() => {
    const pane = names.current;
    if (!pane || !list.current) return;
    list.current.scrollTop = position.groupsTop ?? 0;
    pane.scrollTop = position.top ?? 0;
    if (document.activeElement === back.current) {
      activeRow.current?.focus({ preventScroll: true });
    }
  }, [active]);

  // The Inspector can shorten the list underneath the keyboard cursor. Leave both scrolls
  // alone during a visit, except when changed geometry would hide the focused name.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only the measured box changing matters here.
  useLayoutEffect(() => {
    const focused = activeRow.current;
    if (focused && document.activeElement === focused) {
      focused.scrollIntoView?.({ block: "nearest" });
    }
  }, [river.height, river.width]);

  const rememberTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const clearRememberTimer = () => {
    if (rememberTimer.current !== null) {
      clearTimeout(rememberTimer.current);
      rememberTimer.current = null;
    }
  };
  const activeKey = active?.key;
  useEffect(() => {
    void activeKey;
    return () => {
      if (rememberTimer.current !== null) {
        clearTimeout(rememberTimer.current);
        rememberTimer.current = null;
      }
    };
  }, [activeKey]);
  const remember = (index: number) => {
    clearRememberTimer();
    const edge = members[index]?.id;
    const top = names.current?.scrollTop ?? 0;
    const groupsTop = list.current?.scrollTop ?? 0;
    if (edge === position.edge && top === position.top && groupsTop === position.groupsTop) return;
    onPosition({ group: active.key, offset: index, edge, top, groupsTop });
  };
  const rememberLatest = useRef(remember);
  rememberLatest.current = remember;
  const rowLatest = useRef(row);
  rowLatest.current = row;
  // Defer saving scroll offsets to RiverView until scroll settles so scrolling a long connections
  // list does not re-render the entire RiverView on every scroll pixel.
  const scheduleRemember = () => {
    clearRememberTimer();
    rememberTimer.current = setTimeout(() => {
      rememberTimer.current = null;
      rememberLatest.current(rowLatest.current);
    }, 100);
  };
  const follow = (index: number) => {
    // A bank stone, or a press in WebKit without focus, may skip the row's focus event.
    // Capture its exact place before the walk takes its snapshot.
    flushSync(() => remember(index));
    onVisit(members[index].hit);
  };
  const move = (index: number) => {
    const pane = names.current;
    if (!pane) return;
    if (index < 0) {
      const header = pane.parentElement?.previousElementSibling;
      if (header instanceof HTMLButtonElement) header.focus();
      return;
    }
    const next = pane.children[index];
    if (!(next instanceof HTMLButtonElement)) return;
    // Reveal the entire set on the bank together, including the last, shorter set.
    const first = Math.floor(index / size) * size;
    const last = Math.min(first + size, members.length) - 1;
    next.focus({ preventScroll: true });
    pane.children[first]?.scrollIntoView?.({ block: "nearest" });
    pane.children[last]?.scrollIntoView?.({ block: "nearest" });
  };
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
      ref={faceRef}
      className="journey-stone journey-stone-expanded"
      data-placed=""
      data-place="river"
      data-stone={file.id}
      data-stone-title={file.title}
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
          <button
            ref={back}
            type="button"
            data-ask-none=""
            onClick={() => {
              clearRememberTimer();
              onBack();
            }}
          >
            <ArrowLeft size={15} aria-hidden />
            Files
          </button>
          <span className="journey-face-kicker">Connections</span>
          {askAction !== null && (
            <button
              type="button"
              className="journey-face-minor journey-ask-icon"
              data-testid="connections-ask-about"
              data-ask-node={file.id}
              data-ask-title={file.title}
              aria-label={ASK_ABOUT}
              title={askAction.title}
              aria-keyshortcuts={askAction.shortcut}
              onClick={(event) => {
                event.stopPropagation();
                askAction.onAsk({ keyboard: event.detail === 0 });
              }}
            >
              <MessageCirclePlus className="size-4" aria-hidden />
            </button>
          )}
          {onOpen && (
            <button
              type="button"
              data-ask-node={file.id}
              data-ask-title={file.title}
              onClick={onOpen}
            >
              Open file <ArrowUpRight size={15} aria-hidden />
            </button>
          )}
        </div>
        <div className="connections-title">
          {referenceOf(file) ? (
            <ReferenceMark sole node={file} />
          ) : (
            <FileText size={21} aria-hidden />
          )}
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
          <div
            className="connections-list"
            ref={list}
            onScroll={scheduleRemember}
            onScrollEnd={() => remember(row)}
          >
            {[true, false].map((incoming) => {
              const section = groups.filter((g) => g.incoming === incoming);
              const direction = incoming ? "Incoming" : "Outgoing";
              const Arrow = incoming ? ArrowDownLeft : ArrowUpRight;
              return (
                section.length > 0 && (
                  <Fragment key={direction}>
                    <h4>
                      <Arrow size={17} aria-hidden />
                      {direction} <span>{section.reduce((n, g) => n + g.members.length, 0)}</span>
                    </h4>
                    {section.map((group) => {
                      const chosen = group === active;
                      const count = group.members.length;
                      const Chevron = chosen ? ChevronDown : ChevronRight;
                      return (
                        <Fragment key={group.key}>
                          <button
                            type="button"
                            className="connections-group"
                            data-ask-none=""
                            aria-expanded={chosen}
                            aria-label={`${direction} ${group.title}. ${count}`}
                            onClick={() => {
                              clearRememberTimer();
                              point(undefined);
                              if (!chosen)
                                onPosition({
                                  group: group.key,
                                  offset: 0,
                                  groupsTop: list.current?.scrollTop,
                                });
                              else move(row);
                            }}
                            onKeyDown={(event) => {
                              if (chosen && event.key === "ArrowDown") {
                                event.preventDefault();
                                move(row);
                              }
                            }}
                          >
                            <Chevron size={16} aria-hidden />
                            {group.title}
                            <span>{count}</span>
                          </button>
                          {chosen && (
                            <div className="connections-window">
                              <div
                                className="connections-members"
                                ref={names}
                                onWheel={() => {
                                  pointing.current = true;
                                }}
                                onScroll={scheduleRemember}
                                onScrollEnd={() => remember(row)}
                              >
                                {group.members.map(({ hit, id }, i) => (
                                  <button
                                    className="connections-name"
                                    key={id}
                                    type="button"
                                    data-ask-node={hit.node.id}
                                    data-ask-title={hit.node.title}
                                    ref={i === row ? activeRow : undefined}
                                    tabIndex={i === row ? 0 : -1}
                                    data-drawn={
                                      i >= start && i < start + visible.length ? "" : undefined
                                    }
                                    title={hit.node.title}
                                    onPointerMove={() => {
                                      pointing.current = true;
                                      if (!talking && (i < start || i >= start + size)) point(i);
                                    }}
                                    onPointerEnter={() => {
                                      // A wheel can bring another row under a stationary pointer.
                                      if (pointing.current && !talking) point(i);
                                    }}
                                    onFocus={() => {
                                      pointing.current = false;
                                      point(undefined);
                                      remember(i);
                                    }}
                                    onKeyDown={(event) => {
                                      if (event.altKey || event.metaKey || event.ctrlKey) return;
                                      if (event.key !== "ArrowDown" && event.key !== "ArrowUp")
                                        return;
                                      event.preventDefault();
                                      move(event.key === "ArrowDown" ? i + 1 : i - 1);
                                    }}
                                    onClick={() => follow(i)}
                                  >
                                    <span>{hit.node.title}</span>
                                    <span>{hit.collection?.title}</span>
                                  </button>
                                ))}
                              </div>
                            </div>
                          )}
                        </Fragment>
                      );
                    })}
                  </Fragment>
                )
              );
            })}
          </div>
        )}
      </div>
    </li>
  );
  const bank = stones.map(({ id, hit, bounds }, i) => (
    <ConnectionStone
      key={id}
      id={id}
      hit={hit}
      bounds={bounds}
      onFollow={() => follow(start + i)}
    />
  ));
  const edgePaths = stones.map(({ id, bounds }) => {
    const there = { x: bounds.left + bounds.width * 0.1, y: bounds.top + bounds.height / 2 };
    return { id, path: active?.incoming ? edgePath(there, here) : edgePath(here, there) };
  });
  const edges = edgePaths.length > 0 && (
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
      {edgePaths.map(({ id, path }) => (
        <path key={`${id}-shade`} className="connections-line-shade" d={path} />
      ))}
      {edgePaths.map(({ id, path }) => (
        <path key={id} className="connections-line" markerEnd={`url(#${marker})`} d={path} />
      ))}
    </svg>
  );
  return children({ face, side: bank, edges });
}

function ConnectionStone({
  id,
  hit,
  bounds,
  onFollow,
}: {
  id: string;
  hit: FinderHit;
  bounds: { left: number; top: number; width: number; height: number };
  onFollow(): void;
}) {
  const li = useRef<HTMLLIElement>(null);
  useCame(li, id, bounds.left, bounds.top);
  return (
    <li
      ref={li}
      className="journey-stone writing-preview connections-stone"
      data-place="right"
      data-placed=""
      style={bounds}
    >
      <Boulder cutout="rock-lichen" />
      <Boulder cutout="floor-fern" />
      <button
        type="button"
        data-ask-node={hit.node.id}
        data-ask-title={hit.node.title}
        onClick={onFollow}
        title={hit.node.title}
      >
        <span className="writing-caption">
          <span className="writing-kind">{hit.collection?.title}</span>
          <strong>
            {hit.node.title} <NodeDrives id={hit.node.id} />
          </strong>
        </span>
      </button>
    </li>
  );
}
