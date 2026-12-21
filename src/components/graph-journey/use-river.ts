/**
 * The river map's data (journey E02 S2; INV-18, RJ/AD-3, KD/AD-9): the domain from `app.domains`,
 * one `graph.river` frame per step and one `graph.watch` per domain, all through `CoreClient` —
 * nothing else. A watch event re-reads the frame on screen in place (or the step in flight, never a
 * failed one); a failed read keeps the last frame and says why (E02-REQ-22). With `window.__KEEPER_JOURNEY_MARKS__` set (by a test or an e2e
 * driver) a step records `journey.step.start` at activation and `journey.step.paint` once its frame's DOM has
 * committed (E02-REQ-21, OKR-5), both with `detail: { step }` so a measure pairs them by step id (a
 * superseded or failed step has a start and no paint).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type {
  DomainVm,
  GraphRiverInput,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverStoneVm,
  GraphWatchOutput,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { chartBudget, pageSizeFor, type ZoomId, zoomStop } from "./layout";

declare global {
  interface Window {
    /** Set by a test or an e2e driver to record the journey's step marks. */
    __KEEPER_JOURNEY_MARKS__?: boolean;
  }
}

export type RiverLayout = "journey" | "chart";

/** What the person asked the map to show. */
export interface RiverRequest {
  /** The collection in the river; `null` is the domain's root. */
  focus: string | null;
  /** The focus's depth as far as the view knows it (root = 1): it picks the page size. */
  depth: number;
  layout: RiverLayout;
  page: number;
  minPriority: GraphRiverPriority;
  /** Chart: the stones drawn unfolded. */
  unfold: string[];
  /** Chart: the semantic zoom stop. */
  zoom: ZoomId;
  /** The row whose incoming links are drawn (Show incoming, E02-REQ-26), or `null`. */
  selected: string | null;
  /** Whether a panel is open beside the map: Chart's budget is 9 then, else 16 (E02-REQ-30). */
  panelsOpen: boolean;
}

export const FIRST_REQUEST: RiverRequest = {
  focus: null,
  depth: 1,
  layout: "journey",
  page: 0,
  minPriority: "normal",
  unfold: [],
  zoom: "groups",
  selected: null,
  panelsOpen: false,
};

/**
 * Journey's frame budget (RJ/AD-2): never more than nine stones — the river, the parent, and the
 * page's children and the selected row's source stones within the seven left (`graph.river`
 * shrinks the child page to make room for sources).
 */
export const JOURNEY_BUDGET = 9;

/** The `graph.river` input for `request` on `domain`. */
export function riverInput(domain: DomainVm, request: RiverRequest): GraphRiverInput {
  const base = {
    target: { server: domain.server, domain: domain.domain },
    focus: request.focus,
    layout: request.layout,
    min_priority: request.minPriority,
    // Only while Show incoming is on: Rust then draws the sources and shrinks the child page.
    ...(request.selected === null ? {} : { selected: request.selected }),
  };
  if (request.layout === "journey") {
    return {
      ...base,
      budget: JOURNEY_BUDGET,
      page: request.page,
      page_size: pageSizeFor(request.depth),
    };
  }
  return {
    ...base,
    budget: chartBudget(request.panelsOpen),
    unfold: request.unfold,
    // The zoom stop sets every stone's mode and rows in Rust, so the frame reads the rows that
    // stop shows (E02-REQ-19); the view draws `stone.view.mode` as answered.
    mode: zoomStop(request.zoom).mode,
    rows_per_stone: zoomStop(request.zoom).rows,
  };
}

/**
 * Whether step marks are recorded: when a test or an e2e driver sets
 * `window.__KEEPER_JOURNEY_MARKS__` (keeper gates nothing on build flags). Never throws.
 */
function marksOn(): boolean {
  try {
    return typeof window !== "undefined" && window.__KEEPER_JOURNEY_MARKS__ === true;
  } catch {
    return false;
  }
}

/** Record `name` for step `step`, when marks are on; a mark is never thrown on. */
export function stepMark(name: "journey.step.start" | "journey.step.paint", step: number): void {
  if (!marksOn()) return;
  try {
    performance.mark(name, { detail: { step } });
  } catch {
    // A performance timeline that refuses a mark costs the measurement, never the step.
  }
}

/** Whether two answers of `app.domains` name one domain. */
export function sameDomain(a: DomainVm, b: DomainVm): boolean {
  return a.domain === b.domain && a.server === b.server;
}

/**
 * A node the map starts at or travels to (journey E02 S4): a detached window's focus, or a
 * `keeper://view/journey?focus=…` link opened in keeper's window — `link.resolve`'s target, so its
 * `server` is the bound pair's when it has one.
 */
export interface RiverFocus {
  domain: string;
  server?: string | null;
  node: string;
}

/** The listed domain `focus` names, if this device lists it. */
export function domainOf(domains: readonly DomainVm[], focus: RiverFocus): DomainVm | undefined {
  return domains.find(
    (d) => d.domain === focus.domain && (focus.server == null || d.server === focus.server),
  );
}

/** The sentence a failed read shows. */
function sentence(error: unknown): string {
  if (isCoreError(error) && error.message.trim() !== "") return error.message;
  return "keeper could not read this part of the river.";
}

/** Why a domain is not on this device, as the Core API answers it. */
function notHere(error: unknown): boolean {
  return (
    isCoreError(error) &&
    (error.reason === "graph_unavailable" || error.reason === "unknown_domain")
  );
}

export type RiverStatus = "loading" | "ready" | "no-domain" | "unavailable" | "failed";

export interface RiverState {
  status: RiverStatus;
  /** The domains `app.domains` answered; empty until it has. */
  domains: DomainVm[];
  /** The domain walked: the first listed until the person picks another. */
  domain: DomainVm | null;
  /** A focus's domain this device does not list: the map says it is not here. */
  absent: string | null;
  /** The frame on screen: the last one read, kept through a failure. */
  frame: GraphRiverOutput | null;
  /** The request the frame on screen answers. */
  shown: RiverRequest;
  /** The last request asked: what Retry asks again. */
  asked: RiverRequest;
  /** The error bar's sentence, or `null`. */
  error: string | null;
  /** The last `graph.watch` event and how many have arrived: the panels re-read on it. */
  tick: RiverTick;
  /** Journey right-bank smooth scroll offset (0-based index of the first visible child stone). */
  bankOffset: number;
  /** Cache key for `bankCache` (`domain|focus|revision|minPriority`) stored in state for purity. */
  bankKey: string;
  /** Cached child stones for the current focus/revision/priority keyed by their bank index. */
  bankCache: ReadonlyMap<number, GraphRiverStoneVm>;
}

/** The watch's last event, numbered: `seq` 0 before any. */
export interface RiverTick {
  seq: number;
  event: GraphWatchOutput | null;
  /**
   * The last {@link TICKS_KEPT} events, oldest first: ticks that land in one render are all here,
   * so a panel that sees only the last still knows what the others named.
   */
  recent: GraphWatchOutput[];
}

/** How many recent watch events a tick keeps. */
export const TICKS_KEPT = 32;

export interface River extends RiverState {
  /** Walk another domain from its root. */
  chooseDomain(domain: DomainVm): void;
  /** Travel to `focus`, on its domain (journey E02 S4: a link opened in keeper's window). */
  goTo(focus: RiverFocus): void;
  travel(focus: string, depth: number): void;
  turnPage(delta: 1 | -1): void;
  /** Scroll the Journey right-bank sub-stones smoothly by `delta` stones (or jump to an offset). */
  scrollBank(delta: number): void;
  setBankOffset(offset: number): void;
  reveal(): void;
  setLayout(layout: RiverLayout): void;
  toggleUnfold(id: string): void;
  setZoom(zoom: ZoomId): void;
  /** Draw `id`'s incoming links on the map, or none (`null`). */
  showIncoming(id: string | null): void;
  /** Tell the map whether a panel is open beside it (Chart's budget). */
  setPanelsOpen(open: boolean): void;
  retry(): void;
}

const INITIAL: RiverState = {
  status: "loading",
  domains: [],
  domain: null,
  absent: null,
  frame: null,
  shown: FIRST_REQUEST,
  asked: FIRST_REQUEST,
  error: null,
  tick: { seq: 0, event: null, recent: [] },
  bankOffset: 0,
  bankKey: "",
  bankCache: new Map(),
};

function mergeBankFromFrame(
  prevKey: string,
  prevCache: ReadonlyMap<number, GraphRiverStoneVm>,
  frame: GraphRiverOutput,
  domainId: string,
): { key: string; cache: Map<number, GraphRiverStoneVm> } {
  const nextKey = `${domainId}|${frame.focus}|${frame.revision}|${frame.min_priority}`;
  const cache = prevKey === nextKey ? new Map(prevCache) : new Map<number, GraphRiverStoneVm>();
  const bank = frame.banks.find((b) => b.owner === frame.focus);
  if (bank !== undefined) {
    const byId = new Map(frame.stones.map((s) => [s.node.id, s]));
    bank.stones.forEach((id, idx) => {
      const stone = byId.get(id);
      if (stone !== undefined) cache.set(bank.first + idx, stone);
    });
  }
  return { key: nextKey, cache };
}

/** The map's data; with `start`, its first frame is that node's on that domain, not the root. */
export function useRiver(start?: RiverFocus): River {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  /** The focus to open once the domains answer: `start`, or a `goTo` that came before them. */
  const wanted = useRef<RiverFocus | null>(start ?? null);
  const [state, setState] = useState<RiverState>(INITIAL);
  /** Bumped when a step settles: its id waits in `toPaint` for the paint mark. */
  const [settled, setSettled] = useState(0);
  const toPaint = useRef<number[]>([]);
  const paintFrames = useRef(new Set<number>());
  const stepIds = useRef(0);
  const latest = useRef(state);
  latest.current = state;
  const seq = useRef(0);
  /** The step in flight: what a watch event re-reads until it settles. */
  const pending = useRef<{ request: RiverRequest; step: number } | null>(null);
  /** Whether a panel is open: every step asks with it (Chart's budget). */
  const panels = useRef(false);
  /** Cache key for `bankCache`: invalidated when focus, revision, minPriority or domain changes. */
  const bankKey = useRef("");
  /** Pages currently being fetched for smooth scrolling so we never duplicate in-flight reads. */
  const bankFetching = useRef(new Set<number>());

  const load = useCallback(
    async (domain: DomainVm, request: RiverRequest, step: boolean) => {
      seq.current += 1;
      const mine = seq.current;
      if (step) {
        stepIds.current += 1;
        stepMark("journey.step.start", stepIds.current);
        pending.current = { request, step: stepIds.current };
      }
      // A watch re-read that overtakes a step reads the step's input and paints for it.
      const stepId = pending.current?.step ?? null;
      // A re-read of what is asked already changes nothing: no render for it.
      setState((s) => (s.asked === request ? s : { ...s, asked: request }));
      try {
        let settled = request;
        let frame = await client.call("graph.river", riverInput(domain, settled));
        // Every frame says its own depth: keep it, so a later page size is right (Chart too). A
        // Journey frame whose landscape holds another page size than the one asked is asked once
        // more (E02-REQ-47) — a cold open below the root.
        const depth = Math.max(frame.path.length, 1);
        if (depth !== settled.depth) {
          const resized =
            settled.layout === "journey" && pageSizeFor(depth) !== pageSizeFor(settled.depth);
          settled = { ...settled, depth };
          if (resized && mine === seq.current) {
            frame = await client.call("graph.river", riverInput(domain, settled));
          }
        }
        if (mine !== seq.current) return;
        pending.current = null;
        const domainId = `${domain.server}|${domain.domain}`;
        const nextBankKey = `${domainId}|${frame.focus}|${frame.revision}|${frame.min_priority}`;
        const prevBankKey = bankKey.current;
        if (prevBankKey !== nextBankKey) {
          bankKey.current = nextBankKey;
          bankFetching.current.clear();
        }
        const ownBank = frame.banks.find((b) => b.owner === frame.focus);
        setState((s) => {
          const { key, cache } = mergeBankFromFrame(s.bankKey, s.bankCache, frame, domainId);
          // Watch re-reads (`!step`) on the same focus/domain/priority preserve the person's
          // right-bank scroll position instead of snapping back to the top.
          const sameView =
            !step &&
            s.frame !== null &&
            s.domain !== null &&
            sameDomain(s.domain, domain) &&
            s.frame.focus === frame.focus &&
            s.frame.min_priority === frame.min_priority &&
            settled.page === s.shown.page;
          const reachable =
            ownBank === undefined ? 0 : Math.max(0, ownBank.total - ownBank.below_priority);
          const perPage = Math.max(1, pageSizeFor(settled.depth));
          const maxOffset = Math.max(0, reachable - perPage);
          const nextOffset = sameView
            ? Math.max(0, Math.min(maxOffset, s.bankOffset))
            : (ownBank?.first ?? 0);
          return {
            ...s,
            status: "ready",
            frame,
            shown: settled,
            asked: settled,
            error: null,
            bankOffset: nextOffset,
            bankKey: key,
            bankCache: cache,
          };
        });
        if (stepId !== null) {
          toPaint.current.push(stepId);
          setSettled((n) => n + 1);
        }
      } catch (error) {
        if (mine !== seq.current) return;
        pending.current = null;
        setState((s) => {
          if (s.frame === null && notHere(error)) {
            return { ...s, status: "unavailable", error: null };
          }
          return { ...s, status: s.frame === null ? "failed" : "ready", error: sentence(error) };
        });
      }
    },
    [client],
  );

  // The domains, then the wanted focus's frame on its domain, else the first one's root frame. A
  // failed `app.domains` is asked again by Retry.
  const live = useRef(true);
  const loadDomains = useCallback(() => {
    setState((s) => ({ ...s, status: "loading", error: null }));
    client.call("app.domains", {}).then(
      (answer) => {
        if (!live.current) return;
        const focus = wanted.current;
        if (focus !== null) {
          const domain = domainOf(answer.domains, focus);
          if (domain === undefined) {
            setState((s) => ({
              ...s,
              status: "unavailable",
              domains: answer.domains,
              domain: null,
              absent: focus.domain,
              frame: null,
            }));
            return;
          }
          wanted.current = null;
          setState((s) => ({ ...s, domains: answer.domains, domain, absent: null }));
          void load(
            domain,
            { ...FIRST_REQUEST, focus: focus.node, panelsOpen: panels.current },
            false,
          );
          return;
        }
        const domain = answer.domains[0] ?? null;
        if (domain === null) {
          setState((s) => ({ ...s, status: "no-domain", domains: [], domain: null }));
          return;
        }
        setState((s) => ({ ...s, domains: answer.domains, domain, absent: null }));
        void load(domain, { ...FIRST_REQUEST, panelsOpen: panels.current }, false);
      },
      (error: unknown) => {
        if (!live.current) return;
        setState((s) => ({ ...s, status: "failed", error: sentence(error) }));
      },
    );
  }, [client, load]);

  useEffect(() => {
    live.current = true;
    loadDomains();
    return () => {
      live.current = false;
      seq.current += 1;
    };
  }, [loadDomains]);

  // One watch per domain (and per Retry, which reopens it: a watch refused while the graph was not
  // here stays closed otherwise): an event re-reads the current frame in place; an end reopens it
  // once.
  const domain = state.domain;
  const [watchEpoch, setWatchEpoch] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `watchEpoch` reopens the watch.
  useEffect(() => {
    if (domain === null) return;
    let stopped = false;
    let reopened = false;
    let watch: ReturnType<CoreClient["watch"]> | null = null;
    // Single flight: one re-read at a time, and at most one more after it for every event that
    // arrived meanwhile (a burst of ticks is two reads, never one per tick).
    let reading = false;
    let trailing = false;
    // The frame on screen, or the step in flight — never a failed step's input.
    const reread = async () => {
      reading = true;
      do {
        trailing = false;
        const now = latest.current;
        if (stopped || now.status !== "ready") break;
        await load(domain, pending.current?.request ?? now.shown, false);
      } while (trailing && !stopped);
      reading = false;
    };
    const onEvent = (event: GraphWatchOutput) => {
      if (stopped) return;
      // The panels re-read on every tick, whatever the map does with it (journey E02 S3).
      setState((s) => ({
        ...s,
        tick: {
          seq: s.tick.seq + 1,
          event,
          recent: [...s.tick.recent, event].slice(-TICKS_KEPT),
        },
      }));
      const now = latest.current;
      if (now.status !== "ready") return;
      // The frame on screen was read at this revision already, unless the tick says more changed
      // than it names, or a step is in flight.
      if (
        !event.more &&
        pending.current === null &&
        now.frame !== null &&
        event.revision === now.frame.revision
      ) {
        return;
      }
      if (reading) {
        trailing = true;
        return;
      }
      void reread();
    };
    const open = () => {
      watch = client.watch(
        "graph.watch",
        { target: { server: domain.server, domain: domain.domain } },
        {
          onEvent,
          onEnd: (error) => {
            if (error !== null) logFailure("journey.watch")(error);
            if (stopped || reopened) return;
            reopened = true;
            open();
          },
        },
      );
      watch.started.catch((error: unknown) => {
        if (!stopped) logFailure("journey.watch")(error);
      });
    };
    open();
    return () => {
      stopped = true;
      watch?.stop();
    };
  }, [client, domain, load, watchEpoch]);

  // The paint mark of each settled step, once its frame is in the DOM and the browser has had a
  // frame to draw it. A later step never cancels an earlier one's pending mark; unmount does.
  useEffect(() => {
    if (settled === 0) return;
    for (const step of toPaint.current.splice(0)) {
      if (typeof requestAnimationFrame !== "function") {
        setTimeout(() => stepMark("journey.step.paint", step), 0);
        continue;
      }
      const frame = requestAnimationFrame(() => {
        paintFrames.current.delete(frame);
        stepMark("journey.step.paint", step);
      });
      paintFrames.current.add(frame);
    }
  }, [settled]);
  useEffect(() => {
    const frames = paintFrames.current;
    return () => {
      for (const frame of frames) cancelAnimationFrame(frame);
      frames.clear();
    };
  }, []);

  const step = useCallback(
    (next: (shown: RiverRequest) => RiverRequest) => {
      const now = latest.current;
      if (now.domain === null) return;
      void load(now.domain, { ...next(now.shown), panelsOpen: panels.current }, true);
    },
    [load],
  );

  const ensureBankRange = useCallback(
    (offset: number) => {
      const now = latest.current;
      if (now.domain === null || now.frame === null || now.frame.layout !== "journey") return;
      const bank = now.frame.banks.find((b) => b.owner === now.frame?.focus);
      if (bank === undefined) return;
      const reachable = Math.max(0, bank.total - bank.below_priority);
      const isPartialLast = bank.first + bank.stones.length >= reachable && bank.first > 0;
      const perPage = Math.max(
        1,
        !isPartialLast && bank.stones.length > 0 && bank.stones.length < reachable
          ? bank.stones.length
          : pageSizeFor(now.shown.depth),
      );
      const maxOffset = Math.max(0, reachable - perPage);
      const clamped = Math.max(0, Math.min(maxOffset, Math.round(offset)));
      const firstPage = Math.floor(clamped / perPage);
      const lastPage = Math.floor(Math.min(reachable - 1, clamped + perPage - 1) / perPage);
      const key = now.bankKey;
      const targetDomain = now.domain;
      const baseReq = now.shown;
      setState((s) => (s.bankOffset === clamped ? s : { ...s, bankOffset: clamped }));
      for (let p = firstPage; p <= lastPage; p += 1) {
        if (p < 0) continue;
        const startIdx = p * perPage;
        const endIdx = Math.min(reachable, startIdx + perPage);
        let missing = false;
        for (let idx = startIdx; idx < endIdx; idx += 1) {
          if (!now.bankCache.has(idx)) {
            missing = true;
            break;
          }
        }
        if (!missing || bankFetching.current.has(p)) continue;
        bankFetching.current.add(p);
        void client
          .call("graph.river", riverInput(targetDomain, { ...baseReq, page: p }))
          .then((pageFrame) => {
            bankFetching.current.delete(p);
            if (bankKey.current !== key) return;
            setState((s) => {
              if (s.bankKey !== key) return s;
              const domainId = `${targetDomain.server}|${targetDomain.domain}`;
              const merged = mergeBankFromFrame(s.bankKey, s.bankCache, pageFrame, domainId);
              return { ...s, bankCache: merged.cache };
            });
          })
          .catch(() => {
            bankFetching.current.delete(p);
          });
      }
    },
    [client],
  );

  // After a watch re-read refreshes `bankKey` while the right bank is wheel-scrolled away from the
  // frame's own page, ensure any uncached slots in the visible window are fetched cleanly outside
  // `setState`.
  useEffect(() => {
    if (
      state.status !== "ready" ||
      state.bankOffset <= 0 ||
      state.bankKey === "" ||
      state.frame === null
    ) {
      return;
    }
    const bank = state.frame.banks.find((b) => b.owner === state.frame?.focus);
    if (bank === undefined || bank.first === state.bankOffset) return;
    const perPage = Math.max(1, pageSizeFor(state.shown.depth));
    const reachable = Math.max(0, bank.total - bank.below_priority);
    const end = Math.min(reachable, state.bankOffset + perPage);
    for (let idx = state.bankOffset; idx < end; idx += 1) {
      if (!state.bankCache.has(idx)) {
        ensureBankRange(state.bankOffset);
        break;
      }
    }
  }, [
    state.status,
    state.bankKey,
    state.bankOffset,
    state.bankCache,
    state.frame,
    state.shown.depth,
    ensureBankRange,
  ]);

  return {
    ...state,
    chooseDomain: useCallback(
      (domain) => {
        const now = latest.current;
        if (now.domain !== null && sameDomain(now.domain, domain)) return;
        seq.current += 1;
        pending.current = null;
        bankKey.current = "";
        bankFetching.current.clear();
        setState((s) => ({
          ...s,
          status: "loading",
          domain,
          absent: null,
          frame: null,
          shown: FIRST_REQUEST,
          asked: FIRST_REQUEST,
          error: null,
          bankOffset: 0,
          bankKey: "",
          bankCache: new Map(),
        }));
        void load(domain, { ...FIRST_REQUEST, panelsOpen: panels.current }, false);
      },
      [load],
    ),
    goTo: useCallback(
      (focus) => {
        const now = latest.current;
        if (now.domains.length === 0) {
          // The domains are being read (their answer opens it) or answered none (read again).
          wanted.current = focus;
          if (now.status !== "loading") loadDomains();
          return;
        }
        const domain = domainOf(now.domains, focus);
        if (domain === undefined && now.domain !== null && now.frame !== null) {
          // A drive is being walked: it stays on screen, and the error bar says the link's is not here.
          setState((s) => ({ ...s, error: `${focus.domain} is not on this device.` }));
          return;
        }
        seq.current += 1;
        pending.current = null;
        if (domain === undefined) {
          wanted.current = focus;
          bankKey.current = "";
          bankFetching.current.clear();
          setState((s) => ({
            ...s,
            status: "unavailable",
            domain: null,
            absent: focus.domain,
            frame: null,
            error: null,
            bankOffset: 0,
            bankKey: "",
            bankCache: new Map(),
          }));
          return;
        }
        wanted.current = null;
        if (now.domain !== null && sameDomain(now.domain, domain) && now.frame !== null) {
          // On the domain walked: a step, from the frame on screen.
          void load(
            domain,
            { ...now.shown, focus: focus.node, page: 0, minPriority: "normal", unfold: [] },
            true,
          );
          return;
        }
        bankKey.current = "";
        bankFetching.current.clear();
        setState((s) => ({
          ...s,
          status: "loading",
          domain,
          absent: null,
          frame: null,
          shown: FIRST_REQUEST,
          asked: FIRST_REQUEST,
          error: null,
          bankOffset: 0,
          bankKey: "",
          bankCache: new Map(),
        }));
        void load(
          domain,
          { ...FIRST_REQUEST, focus: focus.node, panelsOpen: panels.current },
          false,
        );
      },
      [load, loadDomains],
    ),
    travel: useCallback(
      (focus, depth) =>
        step((shown) => ({
          ...shown,
          focus,
          depth,
          page: 0,
          minPriority: "normal",
          unfold: [],
          selected: null,
        })),
      [step],
    ),
    turnPage: useCallback(
      (delta) =>
        step((shown) => {
          const now = latest.current;
          if (now.frame?.layout === "journey") {
            const perPage = Math.max(1, pageSizeFor(shown.depth));
            const currentPage = Math.floor(now.bankOffset / perPage);
            return { ...shown, page: Math.max(0, currentPage + delta) };
          }
          return { ...shown, page: Math.max(0, shown.page + delta) };
        }),
      [step],
    ),
    scrollBank: useCallback(
      (delta) => ensureBankRange(latest.current.bankOffset + delta),
      [ensureBankRange],
    ),
    setBankOffset: useCallback((offset) => ensureBankRange(offset), [ensureBankRange]),
    reveal: useCallback(() => step((shown) => ({ ...shown, minPriority: "low" })), [step]),
    setLayout: useCallback(
      // A layout switch deselects: no incoming links drawn for a row no longer selected.
      (layout) => step((shown) => ({ ...shown, layout, page: 0, unfold: [], selected: null })),
      [step],
    ),
    toggleUnfold: useCallback(
      (id) =>
        step((shown) => ({
          ...shown,
          unfold: shown.unfold.includes(id)
            ? shown.unfold.filter((other) => other !== id)
            : [...shown.unfold, id],
        })),
      [step],
    ),
    setZoom: useCallback((zoom) => step((shown) => ({ ...shown, zoom })), [step]),
    showIncoming: useCallback(
      (selected) => {
        // Against what was last asked: Hide while Show's frame loads is not a no-op.
        if (latest.current.asked.selected === selected) return;
        step((shown) => ({ ...shown, selected }));
      },
      [step],
    ),
    setPanelsOpen: useCallback(
      (open) => {
        if (panels.current === open) return;
        panels.current = open;
        const now = latest.current;
        // A step in flight is asked again with the new budget, never dropped for the frame on
        // screen, and keeps its own step mark (this is no step of its own).
        const flight = pending.current;
        const base = flight?.request ?? now.shown;
        if (flight !== null) {
          pending.current = { ...flight, request: { ...flight.request, panelsOpen: open } };
        }
        // Only Chart's budget reads it: Journey's frame is the same either way.
        if (now.domain !== null && now.frame !== null && base.layout === "chart") {
          void load(now.domain, { ...base, panelsOpen: open }, false);
          return;
        }
        setState((s) => ({
          ...s,
          shown: { ...s.shown, panelsOpen: open },
          asked: { ...s.asked, panelsOpen: open },
        }));
      },
      [load],
    ),
    retry: useCallback(() => {
      const now = latest.current;
      if (now.domain === null || now.absent !== null) {
        loadDomains();
        return;
      }
      // A watch that failed or was refused (the graph not here yet) is open again after Retry.
      setWatchEpoch((n) => n + 1);
      void load(now.domain, now.asked, true);
    }, [load, loadDomains]),
  };
}
