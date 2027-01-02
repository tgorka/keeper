/**
 * The river map's data (journey E02 S2; INV-18, RJ/AD-3, KD/AD-9): the drives from `app.domains`,
 * laid out as one map by {@link Atlas} (`graph.river` and `graph.find` of each drive), one frame per
 * step and one `graph.watch` per drive, all through `CoreClient` —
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
  GraphRiverPriority,
  GraphRiverStoneVm,
  GraphWatchOutput,
} from "@/lib/core/gen/operations";
import { onDomainsMoved } from "@/lib/domains-moved";
import { logFailure } from "@/lib/failure";
import { isQuiet, onQuiet } from "@/lib/quiet";
import { Atlas, type AtlasFrame, driveKey, isGone, notHere } from "./atlas";
import { pageSizeFor } from "./layout";

declare global {
  interface Window {
    /** Set by a test or an e2e driver to record the journey's step marks. */
    __KEEPER_JOURNEY_MARKS__?: boolean;
  }
}

/** What the person asked the map to show. */
export interface RiverRequest {
  /** The collection in the river, by its {@link Atlas} id; `null` is the root. */
  focus: string | null;
  /** The focus's depth as far as the view knows it (root = 1): it picks the page size. */
  depth: number;
  page: number;
  minPriority: GraphRiverPriority;
  /** The row whose incoming links are drawn (Show incoming, E02-REQ-26), or `null`. */
  selected: string | null;
  /** The drives left out of the map, by `driveKey`. */
  hidden: readonly string[];
}

export const FIRST_REQUEST: RiverRequest = {
  focus: null,
  depth: 1,
  page: 0,
  minPriority: "normal",
  selected: null,
  hidden: [],
};

/** The frame `request` asks of the map. */
function frameOf(atlas: Atlas, request: RiverRequest): Promise<AtlasFrame> {
  return atlas.river({
    focus: request.focus,
    page: request.page,
    pageSize: pageSizeFor(request.depth),
    minPriority: request.minPriority,
    selected: request.selected,
    hidden: request.hidden,
  });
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

/** What the error bar says while some of the drives are drawn and `failed` could not be read. */
function missingSentence(failed: readonly string[]): string | null {
  return failed.length === 0 ? null : `keeper could not read ${failed.join(", ")} here.`;
}

export type RiverStatus = "loading" | "ready" | "no-domain" | "unavailable" | "failed";

export interface RiverState {
  status: RiverStatus;
  /** The drives `app.domains` answered; empty until it has. */
  domains: DomainVm[];
  /** Those drives as one map; `null` while there are none. */
  atlas: Atlas | null;
  /** A focus's domain this device does not list: the map says it is not here. */
  absent: string | null;
  /** The frame on screen: the last one read, kept through a failure. */
  frame: AtlasFrame | null;
  /** The request the frame on screen answers. */
  shown: RiverRequest;
  /** The last request asked: what Retry asks again. */
  asked: RiverRequest;
  /** Where a step on its way goes, until it has landed or failed. */
  going: string | null;
  /** The error bar's sentence, or `null`. */
  error: string | null;
  /** The last `graph.watch` event and how many have arrived: the panels re-read on it. */
  tick: RiverTick;
  /** Journey right-bank smooth scroll offset (0-based index of the first visible child stone). */
  bankOffset: number;
  /** Cache key for `bankCache` (focus, revisions, priority, drives) stored in state for purity. */
  bankKey: string;
  /** Cached child stones for the current focus/revision/priority keyed by their bank index. */
  bankCache: ReadonlyMap<number, GraphRiverStoneVm>;
  /** The frame on screen came of a step, and not of reading again what was there. */
  stepped: boolean;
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

/** How long the map waits before it asks a drive that was not here again, and at most. */
export const FIRST_WAIT_MS = 5_000;
const LONGEST_WAIT_MS = 300_000;
/** How often a map of which nothing is here is asked for by itself, each time after twice the wait. */
export const BARE_TRIES = 5;

/** How many recent watch events a tick keeps. */
export const TICKS_KEPT = 32;

export interface River extends RiverState {
  /** Take a drive off the map, or put it back. */
  toggleDrive(drive: DomainVm): void;
  /** Travel to `focus`, on its domain (journey E02 S4: a link opened in keeper's window). */
  goTo(focus: RiverFocus): void;
  travel(focus: string, depth: number): void;
  turnPage(delta: 1 | -1): void;
  /** Scroll the Journey right-bank sub-stones smoothly by `delta` stones (or jump to an offset). */
  scrollBank(delta: number): void;
  setBankOffset(offset: number): void;
  reveal(): void;
  /** Draw `id`'s incoming links on the map, or none (`null`). */
  showIncoming(id: string | null): void;
  /**
   * Back to a map as it was asked (epic-journey-places, JP/AD-5), its right bank scrolled as it was:
   * `gone` when its stone is not there any more, and the map stays where it is.
   */
  revisit(request: RiverRequest, bankOffset: number): Promise<Revisited>;
  /** Nothing is being read for the person: the frame on screen is where they asked to be. */
  settled(): boolean;
  /** How many reads have failed over a map on screen: another than before, and one did since. */
  failures(): number;
  /** Give up what is on its way: the person went to something that is no stone of the map. */
  stay(): void;
  /** How many stones the right bank draws: flags beside it may leave room for fewer than a page. */
  setBankShown(count: number): void;
  /** Whether the currently displayed frame holds fresh, non-invalidated evidence for `drive` (`driveKey(drive)`). */
  isFrameDriveFresh(drive: string): boolean;
  /** `here`: what is shown, and not what was asked last, which may have failed; nothing while the person is on their way. */
  retry(here?: boolean): void;
}

export type Revisited = "landed" | "gone" | "failed";

const INITIAL: RiverState = {
  status: "loading",
  domains: [],
  atlas: null,
  absent: null,
  frame: null,
  shown: FIRST_REQUEST,
  asked: FIRST_REQUEST,
  going: null,
  error: null,
  tick: { seq: 0, event: null, recent: [] },
  bankOffset: 0,
  bankKey: "",
  bankCache: new Map(),
  stepped: false,
};

/** What a frame's bank is read under: anything of it changed is another bank. */
function bankKeyOf(frame: AtlasFrame, hidden: readonly string[]): string {
  return JSON.stringify([frame.focus, frame.revisions, frame.min_priority, hidden]);
}

function mergeBankFromFrame(
  prevKey: string,
  prevCache: ReadonlyMap<number, GraphRiverStoneVm>,
  frame: AtlasFrame,
  nextKey: string,
): Map<number, GraphRiverStoneVm> {
  const cache = prevKey === nextKey ? new Map(prevCache) : new Map<number, GraphRiverStoneVm>();
  const bank = frame.banks.find((b) => b.owner === frame.focus);
  if (bank !== undefined) {
    const byId = new Map(frame.stones.map((s) => [s.node.id, s]));
    bank.stones.forEach((id, idx) => {
      const stone = byId.get(id);
      if (stone !== undefined) cache.set(bank.first + idx, stone);
    });
  }
  return cache;
}

/** The map's data; with `start`, its first frame is that node's on that domain, not the root; `queries` as {@link Atlas.queries}; `asks` for a graph that is not here yet. */
export function useRiver(start?: RiverFocus, queries = true, asks = false): River {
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
  /** Cache key for `bankCache`: invalidated when focus, revision, minPriority or domain changes. */
  const bankKey = useRef("");
  /** Pages currently being fetched for smooth scrolling so we never duplicate in-flight reads. */
  const bankFetching = useRef(new Set<number>());
  /** A step back that is looking its stone up, and has not asked for its frame yet. */
  const recalling = useRef(0);
  /** Whether that one is still what they wait for: whatever was asked since has overtaken it. */
  const searching = useCallback(
    () => recalling.current !== 0 && recalling.current === seq.current,
    [],
  );
  /**
   * The stone on screen changed and was not read again, since a step was on its way: it is read once that
   * step does not come. One that failed says so with a Retry, and the next change reads the stone then.
   */
  const owed = useRef(false);
  /** The frame the person sees: one that came is on its way until it is drawn. */
  const drawn = useRef<AtlasFrame | null>(null);
  useEffect(() => {
    drawn.current = state.frame;
  }, [state.frame]);
  /** Reads that failed over a map on screen; with none there, the wait or Retry goes on with it. */
  const failures = useRef(0);
  /** The most stones the bank draws at once. */
  const bankShown = useRef(Number.POSITIVE_INFINITY);
  /** Per-drive invalidation generation (superseding tick, overflow, watch loss, retry). */
  const driveGen = useRef(new Map<string, number>());
  /** Drives (`driveKey`) whose currently displayed frame evidence is fresh at the current generation. */
  const freshFrameDrives = useRef(new Set<string>());
  const invalidateDrive = useCallback((drive: DomainVm) => {
    const key = driveKey(drive);
    driveGen.current.set(key, (driveGen.current.get(key) ?? 0) + 1);
    freshFrameDrives.current.delete(key);
  }, []);
  const isFrameDriveFresh = useCallback((key: string) => freshFrameDrives.current.has(key), []);

  /** Read `request` and draw it; what became of it, `null` when another overtook it. */
  const load = useCallback(
    async (
      atlas: Atlas,
      request: RiverRequest,
      step: boolean,
      at?: number,
    ): Promise<Revisited | null> => {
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
      setState((s) =>
        s.asked === request ? s : { ...s, asked: request, going: step ? request.focus : s.going },
      );
      const captureDriveGens = () =>
        new Map(atlas.drives.map((d) => [driveKey(d), driveGen.current.get(driveKey(d)) ?? 0]));
      try {
        let settled = request;
        let readGen = captureDriveGens();
        let frame = await frameOf(atlas, settled);
        // Every frame says its own depth: keep it, so a later page size is right. A frame whose landscape holds another page size than the one asked is asked once
        // more (E02-REQ-47) — a cold open below the root.
        const depth = Math.max(frame.path.length, 1);
        if (depth !== settled.depth) {
          const resized = pageSizeFor(depth) !== pageSizeFor(settled.depth);
          settled = { ...settled, depth };
          if (resized && mine === seq.current) {
            readGen = captureDriveGens();
            frame = await frameOf(atlas, settled);
          }
        }
        if (mine !== seq.current) return null;
        pending.current = null;
        const nextFresh = new Set<string>();
        owed.current = false;
        for (const drive of atlas.drives) {
          const key = driveKey(drive);
          const changed = (driveGen.current.get(key) ?? 0) !== readGen.get(key);
          if (changed) owed.current = true;
          if (
            !changed &&
            !settled.hidden.includes(key) &&
            !atlas.absent.has(key) &&
            !frame.failed.includes(drive.domain) &&
            key in frame.revisions
          ) {
            nextFresh.add(key);
          }
        }
        freshFrameDrives.current = nextFresh;
        const nextBankKey = bankKeyOf(frame, settled.hidden);
        const prevBankKey = bankKey.current;
        if (prevBankKey !== nextBankKey) {
          bankKey.current = nextBankKey;
          bankFetching.current.clear();
        }
        const ownBank = frame.banks.find((b) => b.owner === frame.focus);
        // What is asked next in the same breath, before React has drawn this, goes on from here.
        const { stepped: before, frame: last } = latest.current;
        // One that was read again before it was drawn is still the step's.
        const stepped = stepId !== null || (before && drawn.current !== last);
        latest.current = { ...latest.current, frame, shown: settled, asked: settled, stepped };
        setState((s) => {
          const cache = mergeBankFromFrame(s.bankKey, s.bankCache, frame, nextBankKey);
          // Watch re-reads (`!step`) on the same focus/drives/priority preserve the person's
          // right-bank scroll position instead of snapping back to the top.
          const sameView =
            !step &&
            s.frame !== null &&
            s.shown.hidden === settled.hidden &&
            s.frame.focus === frame.focus &&
            s.frame.min_priority === frame.min_priority &&
            settled.page === s.shown.page;
          const reachable =
            ownBank === undefined ? 0 : Math.max(0, ownBank.total - ownBank.below_priority);
          const perPage = Math.max(1, Math.min(pageSizeFor(settled.depth), bankShown.current));
          const maxOffset = Math.max(0, reachable - perPage);
          const wanted = at ?? (sameView ? s.bankOffset : null);
          const nextOffset =
            wanted === null ? (ownBank?.first ?? 0) : Math.max(0, Math.min(maxOffset, wanted));
          return {
            ...s,
            status: "ready",
            frame,
            shown: settled,
            asked: settled,
            going: null,
            error: missingSentence(frame.failed),
            bankOffset: nextOffset,
            bankKey: nextBankKey,
            bankCache: cache,
            stepped,
          };
        });
        if (stepId !== null) {
          toPaint.current.push(stepId);
          setSettled((n) => n + 1);
        }
        return "landed";
      } catch (error) {
        if (mine !== seq.current) return null;
        pending.current = null;
        if (latest.current.frame !== null) failures.current += 1;
        if (at !== undefined && isGone(error)) {
          // A step back to a stone that is gone: whoever asked goes one further, or says so.
          setState((s) => ({ ...s, asked: s.shown, going: null }));
          return "gone";
        }
        setState((s) => {
          if (s.frame === null && notHere(error)) {
            return { ...s, status: "unavailable", error: null };
          }
          const status = s.frame === null ? "failed" : "ready";
          return { ...s, status, going: null, error: sentence(error) };
        });
        return "failed";
      }
    },
    [],
  );

  // The drives, then the wanted focus's frame, else the root's. A failed `app.domains` is asked again
  // by Retry.
  const live = useRef(true);
  /** How often they were asked for: only the last answer counts. */
  const asked = useRef(0);
  const loadDomains = useCallback(() => {
    asked.current += 1;
    const mine = asked.current;
    setState((s) => ({ ...s, status: "loading", error: null }));
    client.call("app.domains", {}).then(
      (answer) => {
        if (!live.current || mine !== asked.current) return;
        driveGen.current.clear();
        freshFrameDrives.current.clear();
        const atlas = new Atlas(client, answer.domains, queries);
        const focus = wanted.current;
        let request = FIRST_REQUEST;
        if (focus !== null) {
          const domain = domainOf(answer.domains, focus);
          if (domain === undefined) {
            setState((s) => ({
              ...s,
              status: "unavailable",
              domains: answer.domains,
              atlas: null,
              absent: focus.domain,
              frame: null,
            }));
            return;
          }
          wanted.current = null;
          request = { ...FIRST_REQUEST, focus: atlas.idOf(domain, focus.node) };
        } else if (answer.domains.length === 0) {
          setState((s) => ({ ...s, status: "no-domain", domains: [], atlas: null }));
          return;
        }
        setState((s) => ({ ...s, domains: answer.domains, atlas, absent: null }));
        void load(atlas, request, false);
      },
      (error: unknown) => {
        if (!live.current || mine !== asked.current) return;
        setState((s) => ({ ...s, status: "failed", error: sentence(error) }));
      },
    );
  }, [client, load, queries]);

  useEffect(() => {
    live.current = true;
    loadDomains();
    return () => {
      live.current = false;
      seq.current += 1;
    };
  }, [loadDomains]);

  // A map that shows no drive reads them again when this device's domains change, as when it was just paired. A
  // change that comes while they are being read is looked at after that. A map that shows a drive stays as it is.
  const moved = useRef(false);
  const none = state.atlas === null;
  const reading = state.status === "loading";
  useEffect(() => {
    const again = () => {
      moved.current = false;
      loadDomains();
    };
    if (!none) moved.current = false;
    else if (!reading && moved.current) again();
    return onDomainsMoved(() => {
      if (none && !reading) again();
      else moved.current = none;
    });
  }, [none, reading, loadDomains]);

  // One watch per drive (and per Retry, which reopens it: a watch refused while the graph was not
  // here stays closed otherwise): an event re-reads the current frame in place; an end reopens it
  // once.
  const { atlas } = state;
  const [watchEpoch, setWatchEpoch] = useState(0);
  /** What changed while it is quiet. A watch that is opened anew does not say it again, so it outlives the watch. */
  const noted = useRef({ atlas, held: new Map<string, [DomainVm, GraphWatchOutput]>() });
  // biome-ignore lint/correctness/useExhaustiveDependencies: `watchEpoch` reopens the watch.
  useEffect(() => {
    if (atlas === null) return;
    if (noted.current.atlas !== atlas) noted.current = { atlas, held: new Map() };
    const { held } = noted.current;
    let stopped = false;
    const watches = new Map<string, ReturnType<CoreClient["watch"]>>();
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
        // A step back that still looks its stone up has asked for nothing: read now, it would be overtaken.
        if (stopped || now.status !== "ready" || searching()) break;
        await load(atlas, pending.current?.request ?? now.shown, false);
      } while (trailing && !stopped);
      reading = false;
    };
    // While it is quiet it is only noted that something changed, and read once when that is over.
    const offQuiet = onQuiet(() => {
      if (isQuiet()) return;
      const all = [...held.values()];
      held.clear();
      for (const [drive, event] of all) onEvent(drive, event);
    });
    const pushTick = (event: GraphWatchOutput) =>
      setState((s) => ({
        ...s,
        tick: {
          seq: s.tick.seq + 1,
          event,
          recent: [...s.tick.recent, event].slice(-TICKS_KEPT),
        },
      }));
    const onEvent = (drive: DomainVm, event: GraphWatchOutput) => {
      if (stopped) return;
      const key = driveKey(drive);
      const now = latest.current;
      const read = now.frame?.revisions[key];
      const superseded = event.more || event.revision !== read;
      if (superseded) invalidateDrive(drive);
      if (isQuiet()) {
        held.set(key, [drive, held.has(key) ? { ...event, more: true } : event]);
        return;
      }
      // `graph.watch` only emits when a graph fingerprint moved; always drop `atlas`'s cached
      // entries for `drive` so caches preserved across unrelated revision bumps cannot stay stale.
      atlas.forget(drive);
      if (superseded) owed.current = true;
      // The panels re-read on every tick, whatever the map does with it (journey E02 S3).
      pushTick(event);
      if (now.status !== "ready") return;
      // The frame on screen was read at this revision already, unless the tick says more changed
      // than it names, or a step is in flight.
      if (
        !event.more &&
        pending.current === null &&
        now.frame !== null &&
        event.revision === read
      ) {
        return;
      }
      if (reading) {
        trailing = true;
        return;
      }
      void reread();
    };
    const lost = (drive: DomainVm) => {
      if (stopped) return;
      atlas.setWatched(drive, false);
      atlas.forget(drive);
      invalidateDrive(drive);
      pushTick({ domain: drive.domain, revision: "", changed: [], more: true });
    };
    const open = (drive: DomainVm, again: boolean) => {
      const watch = client.watch(
        "graph.watch",
        { target: { server: drive.server, domain: drive.domain } },
        {
          onEvent: (event) => onEvent(drive, event),
          onEnd: (error) => {
            if (error !== null) logFailure("journey.watch")(error);
            lost(drive);
            if (!stopped && !again) open(drive, true);
          },
        },
      );
      watches.set(driveKey(drive), watch);
      watch.started.then(
        () => {
          if (!stopped && watches.get(driveKey(drive)) === watch) atlas.setWatched(drive, true);
        },
        (error: unknown) => {
          if (!stopped) {
            logFailure("journey.watch")(error);
            lost(drive);
          }
        },
      );
    };
    for (const drive of atlas.drives) open(drive, false);
    return () => {
      stopped = true;
      offQuiet();
      for (const drive of atlas.drives) atlas.setWatched(drive, false);
      for (const watch of watches.values()) watch.stop();
    };
  }, [client, atlas, load, watchEpoch]);

  // A drive whose graph was not here yet (keeper just started) is asked again, ever more rarely: the
  // map stands on the others meanwhile.
  const waits = useRef(0);
  const missing = atlas !== null && state.frame !== null && atlas.missing.length > 0;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each frame that still lacks one waits again.
  useEffect(() => {
    if (!missing || atlas === null) {
      waits.current = 0;
      return;
    }
    const wait = Math.min(FIRST_WAIT_MS * 3 ** waits.current, LONGEST_WAIT_MS);
    const timer = setTimeout(() => {
      waits.current += 1;
      for (const drive of atlas.missing) {
        atlas.forget(drive);
        invalidateDrive(drive);
      }
      setWatchEpoch((n) => n + 1);
      owed.current = true;
      if (searching()) return;
      // A step on its way is read again, never dropped for the frame on screen.
      void load(atlas, pending.current?.request ?? latest.current.shown, false);
    }, wait);
    return () => clearTimeout(timer);
  }, [missing, atlas, load, invalidateDrive, state.frame]);

  // On a phone or a tablet no drive's graph may be here yet: its rows come a while after the device was
  // paired. It is asked for a few times, and never while nobody sees the map.
  const bare = asks && atlas !== null && state.frame === null && state.status === "unavailable";
  useEffect(() => {
    if (!bare || atlas === null) return;
    let stopped = false;
    let left = BARE_TRIES;
    let wait = FIRST_WAIT_MS;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const askLater = () => {
      timer = setTimeout(() => {
        if (document.visibilityState === "hidden") {
          document.addEventListener("visibilitychange", askLater, { once: true });
          return;
        }
        left -= 1;
        wait *= 2;
        atlas.forget();
        for (const drive of atlas.drives) invalidateDrive(drive);
        setWatchEpoch((n) => n + 1);
        void load(atlas, latest.current.asked, false).then(() => {
          if (!stopped && left > 0) askLater();
        });
      }, wait);
    };
    askLater();
    return () => {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", askLater);
    };
  }, [bare, atlas, load, invalidateDrive]);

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

  /** No step comes any more: what changed meanwhile on the stone they stay at is read. */
  const readOwed = useCallback(() => {
    const { atlas, shown } = latest.current;
    if (!owed.current || atlas === null || pending.current !== null || searching()) return;
    void load(atlas, shown, false);
  }, [load, searching]);

  const step = useCallback(
    (next: (shown: RiverRequest) => RiverRequest) => {
      const now = latest.current;
      if (now.atlas === null) return;
      // Drives toggled in a step still on its way stay so.
      const { hidden } = pending.current?.request ?? now.shown;
      void load(now.atlas, next({ ...now.shown, hidden }), true);
    },
    [load],
  );

  const ensureBankRange = useCallback((offset: number) => {
    const now = latest.current;
    if (now.atlas === null || now.frame === null) return;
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
    const maxOffset = Math.max(0, reachable - Math.min(perPage, bankShown.current));
    const clamped = Math.max(0, Math.min(maxOffset, Math.round(offset)));
    const firstPage = Math.floor(clamped / perPage);
    const lastPage = Math.floor(Math.min(reachable - 1, clamped + perPage - 1) / perPage);
    const key = now.bankKey;
    const map = now.atlas;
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
      void frameOf(map, { ...baseReq, page: p })
        .then((pageFrame) => {
          bankFetching.current.delete(p);
          if (bankKey.current !== key) return;
          setState((s) => {
            if (s.bankKey !== key) return s;
            // A drive's revision moves with rows that are not its graph's: the page is still the
            // bank's. One that did change the graph ticks, and the bank is read again whole.
            if (pageFrame.focus !== s.frame?.focus) return s;
            return { ...s, bankCache: mergeBankFromFrame(key, s.bankCache, pageFrame, key) };
          });
        })
        .catch(() => {
          bankFetching.current.delete(p);
        });
    }
  }, []);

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
    toggleDrive: useCallback(
      (drive) => {
        const now = latest.current;
        if (now.atlas === null) return;
        // From what was asked last, so two quick presses are two, and a travel goes on.
        const base = pending.current?.request ?? now.shown;
        const key = driveKey(drive);
        const hidden = base.hidden.includes(key)
          ? base.hidden.filter((other) => other !== key)
          : [...base.hidden, key];
        // Something stays on the map, however quickly the last two are pressed.
        const { drives, missing } = now.atlas;
        if (drives.every((one) => missing.includes(one) || hidden.includes(driveKey(one)))) return;
        void load(now.atlas, { ...base, hidden, page: 0, selected: null }, true);
      },
      [load],
    ),
    goTo: useCallback(
      (focus) => {
        const now = latest.current;
        if (now.domains.length === 0) {
          // The drives are being read (their answer opens it) or answered none (read again).
          wanted.current = focus;
          if (now.status !== "loading") loadDomains();
          return;
        }
        const drive = domainOf(now.domains, focus);
        if (drive === undefined && now.frame !== null) {
          // The map stays on screen, and the error bar says the link's drive is not here.
          setState((s) => ({ ...s, error: `${focus.domain} is not on this device.` }));
          return;
        }
        if (drive === undefined || now.atlas === null) {
          wanted.current = focus;
          loadDomains();
          return;
        }
        wanted.current = null;
        const to = now.atlas.idOf(drive, focus.node);
        // A drive left out of the map comes back with the node a link opens in it.
        const hidden = now.shown.hidden.includes(driveKey(drive)) ? [] : now.shown.hidden;
        void load(
          now.atlas,
          { ...now.shown, focus: to, page: 0, minPriority: "normal", selected: null, hidden },
          now.frame !== null,
        );
      },
      [load, loadDomains],
    ),
    travel: useCallback(
      (focus, depth) =>
        step((shown) => {
          const drives = latest.current.atlas?.drivesOf(focus) ?? [];
          // A drive off the map comes back with a node of it alone.
          const off = drives.every((drive) => shown.hidden.includes(driveKey(drive)));
          return {
            ...shown,
            focus,
            depth,
            page: 0,
            minPriority: "normal",
            selected: null,
            hidden: off ? [] : shown.hidden,
          };
        }),
      [step],
    ),
    turnPage: useCallback(
      (delta) =>
        step((shown) => {
          const perPage = Math.max(1, pageSizeFor(shown.depth));
          const currentPage = Math.floor(latest.current.bankOffset / perPage);
          return { ...shown, page: Math.max(0, currentPage + delta) };
        }),
      [step],
    ),
    scrollBank: useCallback(
      (delta) => ensureBankRange(latest.current.bankOffset + delta),
      [ensureBankRange],
    ),
    setBankOffset: useCallback((offset) => ensureBankRange(offset), [ensureBankRange]),
    reveal: useCallback(() => step((shown) => ({ ...shown, minPriority: "low" })), [step]),
    showIncoming: useCallback(
      (selected) => {
        // Against what was last asked: Hide while Show's frame loads is not a no-op.
        if (latest.current.asked.selected === selected) return;
        step((shown) => ({ ...shown, selected }));
      },
      [step],
    ),
    revisit: useCallback(
      async (request, bankOffset) => {
        const { atlas } = latest.current;
        if (atlas === null) return "failed";
        const { focus } = request;
        // Its turn begins now: what is pressed while it is looked up overtakes it, and what was being
        // read is overtaken.
        seq.current += 1;
        const mine = seq.current;
        pending.current = null;
        recalling.current = mine;
        // A window opened anew has not met this stone yet.
        const gone = focus !== null && (await atlas.hasLost(focus));
        if (recalling.current === mine) recalling.current = 0;
        if (mine !== seq.current) return "failed";
        const became = gone
          ? "gone"
          : await load(atlas, { ...request, selected: null }, true, bankOffset);
        if (became === "gone") readOwed();
        return became ?? "failed";
      },
      [load, readOwed],
    ),
    settled: useCallback(
      () => pending.current === null && !searching() && drawn.current === latest.current.frame,
      [searching],
    ),
    failures: useCallback(() => failures.current, []),
    stay: useCallback(() => {
      if (pending.current === null && !searching()) return;
      seq.current += 1;
      pending.current = null;
      recalling.current = 0;
      setState((s) => (s.asked === s.shown ? s : { ...s, asked: s.shown, going: null }));
      readOwed();
    }, [readOwed, searching]),
    setBankShown: useCallback((count) => {
      bankShown.current = count;
    }, []),
    isFrameDriveFresh,
    retry: useCallback(
      (here = false) => {
        const now = latest.current;
        if (now.atlas === null || now.absent !== null) {
          loadDomains();
          return;
        }
        now.atlas.forget();
        // The stone they go to is read anew by that; read here, the one they left would overtake it.
        // Nor is a drive stale by this: its frame on the way would land so, and nobody would read it again.
        // Where they do not come to it after all, the one they are on is read.
        if (here && (pending.current !== null || searching())) {
          owed.current = true;
          return;
        }
        for (const drive of now.atlas.drives) invalidateDrive(drive);
        // A watch that failed or was refused (the graph not here yet) is open again after Retry.
        setWatchEpoch((n) => n + 1);
        void load(now.atlas, here ? now.shown : now.asked, true);
      },
      [load, loadDomains, invalidateDrive, searching],
    ),
  };
}
