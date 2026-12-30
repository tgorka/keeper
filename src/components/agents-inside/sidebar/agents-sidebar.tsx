/**
 * The agents' sidebar (design.md, state 2): new, search, who needs the person, who works, what is pinned,
 * the projects with their groups, and at the foot machines, workflows and the other shelves. A list, or
 * all about one conversation, takes the tree's place; nothing floats, so nothing ever covers the client.
 *
 * It works by keys alone: arrows go through every line, Right and Left open and fold, Shift+F10 or the
 * menu key opens all about a line, Escape goes back a step in it. Nothing here answers an agent.
 */
import {
  Archive,
  Bookmark,
  ChevronDown,
  ChevronRight,
  CircleCheck,
  ListFilter,
  Loader,
  type LucideIcon,
  Monitor,
  Search,
  SquarePen,
  TriangleAlert,
  Workflow,
  X,
} from "lucide-react";
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type Ref,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Kbd } from "@/components/ui/kbd";
import { useMedia } from "@/hooks/use-media";
import { linuxChords } from "@/lib/chord";
import { machineSays, othersSay } from "@/lib/companion-rows";
import { conversationKey, targetOf } from "@/lib/conversation-key";
import { formatDraftAge } from "@/lib/format-time";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { showMoreActive, useCompanion } from "@/lib/stores/companion";
import { foldPinned, useCompanionInside } from "@/lib/stores/companion-inside";
import { NO_TEXT_SUBSTITUTION } from "@/lib/text-entry";
import { cn } from "@/lib/utils";
import { AccessLost } from "../access-lost";
import { isField, startNew } from "../keys";
import { attempt, open, useNotice } from "./acts";
import {
  clearSearch,
  closePanel,
  counted,
  firstMet,
  listStore,
  matching,
  needingRows,
  once,
  openPanel,
  type Panel,
  pathTo,
  setOpen,
  shortAge,
  showList,
  threadItemId,
  threadTitle,
  treeOf,
  useList,
  workingRows,
} from "./list-state";
import { NoticeLine } from "./notice-line";
import { Filters, Machines, openSaved, PanelHead, Say, ThreadDetails, Workflows } from "./panels";
import { HeadRow, ROW, ThreadRow } from "./row";
import {
  readWhole,
  SEARCH_MOST,
  type ShelfRead,
  useNow,
  useShelfRows,
  useWorkflows,
} from "./shelves";

export interface AgentsSidebarHandle {
  /** Where the person was last in it, else its head. */
  focus(): void;
  search(): void;
  /** The first line of the list that is open. */
  focusList(): void;
}

const STEP = 100;
/** How many found are drawn at a time: a letter typed draws them all anew. */
const FOUND_STEP = 200;
/** Below this the lower lists scroll with the tree, and the banner is a line. */
const SHORT = "(max-height: 805px)";

// ── Keys ─────────────────────────────────────────────────────────────────────────────────────

const LINES = "[data-item]";
/** What a right click on a line says; its key says the same. */
const MENU: MouseEventInit = { bubbles: true, cancelable: true };

/** Arrows, Home, End, and what opens, folds or tells more of the line they stand on. */
function onLineKeys(
  event: ReactKeyboardEvent<HTMLElement>,
  more: (line: HTMLElement) => void,
): void {
  const { key, shiftKey, altKey, ctrlKey, metaKey } = event;
  if (altKey || ctrlKey || metaKey) return;
  const line = (event.target as HTMLElement).closest<HTMLElement>(LINES);
  const inField = isField(event.target);
  if (line === null && !inField) return;
  const lines = [...event.currentTarget.querySelectorAll<HTMLElement>(LINES)];
  const at = line === null ? -1 : lines.indexOf(line);
  const go = (to: HTMLElement | undefined) => {
    event.preventDefault();
    to?.focus();
  };
  if (line === null) {
    // From the search its first result is one step away; Up goes where the lines above it are.
    const results = lines.filter((one) => one.closest("[data-lines]") !== null);
    if (key === "ArrowDown") go(results[0]);
    else if (key === "ArrowUp") go(lines[0]);
    return;
  }
  const level = Number(line.getAttribute("aria-level") ?? 0);
  const expanded = line.getAttribute("aria-expanded");
  switch (key) {
    case "ArrowDown":
      go(lines[at + 1]);
      return;
    case "ArrowUp":
      go(lines[at - 1]);
      return;
    case "Home":
      go(lines[0]);
      return;
    case "End":
      go(lines[lines.length - 1]);
      return;
    case "ArrowRight":
      if (expanded === "false") line.click();
      else if (expanded === "true") go(lines[at + 1]);
      event.preventDefault();
      return;
    case "ArrowLeft":
      if (expanded === "true") line.click();
      else if (level > 1) {
        // The line above it that it lies in: a conversation of a group, or of the project itself.
        const over = lines.slice(0, at).filter((one) => one.hasAttribute("aria-expanded"));
        go(over.reverse().find((one) => Number(one.getAttribute("aria-level")) < level));
      }
      event.preventDefault();
      return;
    case "ContextMenu":
    case "F10":
      if ((key === "F10" && !shiftKey) || line.dataset.thread === undefined) return;
      event.preventDefault();
      more(line);
  }
}

// ── The parts ────────────────────────────────────────────────────────────────────────────────

function Banner({ short }: { short: boolean }) {
  return (
    <header
      className={cn(
        "agents-banner relative isolate shrink-0 overflow-hidden",
        short ? "h-13" : "h-30",
      )}
    >
      <div aria-hidden="true" className="river-bridge absolute inset-0 -z-10 bg-top" />
      <h2 className="absolute bottom-2.5 left-4 font-heading text-display">Companion</h2>
    </header>
  );
}

function Quick({
  id,
  icon: Icon,
  label,
  count,
  older = 0,
  hint,
  className,
  current,
  off = false,
  onPress,
}: {
  id: string;
  icon: LucideIcon;
  label: string;
  count?: number | null;
  /** More of them by an older list, of a machine that does not answer: never counted as live. */
  older?: number;
  hint?: string;
  className?: string;
  current?: boolean;
  /** Nothing comes of it while T3 Code does not answer. */
  off?: boolean;
  onPress(): void;
}) {
  return (
    <button
      type="button"
      data-item={id}
      aria-current={current ? "true" : undefined}
      aria-label={[
        label,
        count == null ? null : count.toLocaleString(),
        older === 0 ? null : `${older.toLocaleString()} more by an older list`,
      ]
        .filter(Boolean)
        .join(", ")}
      aria-disabled={off || undefined}
      className={cn(
        ROW,
        "h-8 aria-disabled:opacity-50",
        current && "bg-secondary font-semibold",
        className,
      )}
      onClick={() => {
        if (!off) onPress();
      }}
    >
      <Icon aria-hidden="true" className="size-4" />
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {hint !== undefined && (
        <Kbd aria-hidden="true" className="bg-transparent px-0 font-mono text-meta">
          {hint}
        </Kbd>
      )}
      {older > 0 && (
        <span
          aria-hidden="true"
          title="By an older list"
          className="font-mono text-muted-foreground text-xs tabular-nums"
        >
          +{older.toLocaleString()}
        </span>
      )}
      {count != null && (
        <span aria-hidden="true" className="font-mono text-xs tabular-nums">
          {count.toLocaleString()}
        </span>
      )}
    </button>
  );
}

const SectionLabel = ({ id, children, end }: { id: string; children: string; end?: ReactNode }) => (
  <div className="mt-3 mb-0.5 flex h-6 shrink-0 items-center pr-1 pl-2.5">
    <h3
      id={id}
      className="min-w-0 flex-1 font-medium text-meta text-muted-foreground uppercase tracking-[0.08em]"
    >
      {children}
    </h3>
    {end}
  </div>
);

const LABEL_BUTTON =
  "flex size-6 items-center justify-center rounded-sm text-muted-foreground outline-none hover:bg-secondary hover:text-foreground focus-visible:inset-ring-2 focus-visible:inset-ring-ring aria-pressed:text-primary";

interface ListProps {
  rows: readonly ThreadRowVm[];
  now: number;
  /** The key of the one in the view. */
  current: string | null;
  cursor: string | null;
  onOpen(row: ThreadRowVm, byKey: boolean): void;
  onMore(row: ThreadRowVm): void;
}

/** Conversations with their state in words, one under another. */
function FlatList({ rows, label, ...rest }: ListProps & { label: string }) {
  const { cursor, current, ...props } = rest;
  const known = rows.some((row) => threadItemId(row) === cursor);
  return (
    <div role="tree" aria-label={label} data-lines="" className="flex flex-col">
      {rows.map((row, at) => (
        <ThreadRow
          key={conversationKey(row)}
          row={row}
          told
          current={conversationKey(row) === current}
          cursor={known ? threadItemId(row) === cursor : at === 0}
          {...props}
        />
      ))}
    </div>
  );
}

const More = ({ onPress }: { onPress(): void }) => (
  <button
    type="button"
    data-item="more"
    className={cn(ROW, "h-8 text-muted-foreground")}
    onClick={onPress}
  >
    Show more
  </button>
);

function ShelfList({
  shelf,
  title,
  ...props
}: Omit<ListProps, "rows"> & { shelf: "settled" | "archived"; title: string }) {
  const wanted = useList((s) => s.wanted);
  const { rows, held, reading, failed } = useShelfRows(shelf, wanted);
  return (
    <section aria-label={title}>
      <PanelHead title={title} count={held} />
      {failed !== null && <Say alert>{failed}</Say>}
      <FlatList rows={rows} label={title} {...props} />
      {rows.length === 0 && failed === null && (
        <Say>{reading ? "Reading them." : `Nothing is ${shelf} yet.`}</Say>
      )}
      {!reading && held !== null && held > rows.length && (
        <More onPress={() => listStore.setState({ wanted: wanted + STEP })} />
      )}
    </section>
  );
}

function SavedList(props: Omit<ListProps, "rows"> & { active: readonly ThreadRowVm[] }) {
  const { active, now, onMore } = props;
  const settled = useShelfRows("settled", SEARCH_MOST);
  const archived = useShelfRows("archived", SEARCH_MOST);
  const rows = once(active, settled.rows, archived.rows).filter(({ saved }) => saved !== null);
  return (
    <section aria-label="Saved conversations">
      <PanelHead title="Saved conversations" count={rows.length} />
      <FlatList
        rows={rows}
        label="Saved conversations"
        now={now}
        current={null}
        cursor={props.cursor}
        // Its file on this device is what is saved: that opens while T3 Code does not answer, too.
        onOpen={(row) => void openSaved(row.saved ?? "")}
        onMore={onMore}
      />
      {settled.reading || archived.reading ? (
        <Say>Still reading the settled and archived ones.</Say>
      ) : (
        rows.length === 0 && (
          <Say>
            None is saved yet. Which conversations keeper saves as files is chosen in Settings.
          </Say>
        )
      )}
    </section>
  );
}

function Results(props: Omit<ListProps, "rows"> & { active: readonly ThreadRowVm[] }) {
  const { active, ...rest } = props;
  const query = useList((s) => s.query);
  const states = useList((s) => s.states);
  const tags = useList((s) => s.tags);
  const settled = useShelfRows("settled", SEARCH_MOST);
  const archived = useShelfRows("archived", SEARCH_MOST);
  const all = useMemo(
    () => once(active, settled.rows, archived.rows),
    [active, settled.rows, archived.rows],
  );
  const rows = useMemo(() => matching(all, { query, states, tags }), [all, query, states, tags]);
  // Another search begins at its top again.
  const asked = [query, ...states, ...tags].join("\n");
  const [{ drawn, of }, setMore] = useState({ drawn: FOUND_STEP, of: asked });
  if (of !== asked) setMore({ drawn: FOUND_STEP, of: asked });
  const reading = settled.reading || archived.reading;
  const failed = settled.failed ?? archived.failed;
  return (
    <section aria-label="Conversations found">
      <SectionLabel id="agents-found">Found</SectionLabel>
      <p role="status" className="px-2.5 pb-1 text-muted-foreground text-xs">
        {rows.length === 0 && !reading
          ? "No conversations match."
          : `${rows.length.toLocaleString()} found${reading ? ", still looking" : ""}`}
      </p>
      {failed !== null && <Say alert>{failed}</Say>}
      <FlatList rows={rows.slice(0, drawn)} label="Conversations found" {...rest} />
      {rows.length > drawn && (
        <More onPress={() => setMore({ drawn: drawn + FOUND_STEP, of: asked })} />
      )}
      {(rows.length === 0 || states.length + tags.length > 0) && !reading && (
        <button
          type="button"
          data-item="clear"
          className={cn(ROW, "h-8 text-primary")}
          onClick={clearSearch}
        >
          Clear filters
        </button>
      )}
    </section>
  );
}

/** The whole of what stands where the tree does. */
function PanelBody({
  panel,
  active,
  settled,
  workflows,
  list,
  live,
  count,
}: {
  panel: Panel;
  active: readonly ThreadRowVm[];
  settled: ShelfRead;
  workflows: ReturnType<typeof useWorkflows>;
  list: Omit<ListProps, "rows">;
  live: boolean;
  count: number | null;
}) {
  const inShelf = panel.kind === "thread";
  // One that left its shelf while its details are open is found on the next.
  const others = useShelfRows("archived", inShelf ? STEP : 0);
  switch (panel.kind) {
    case "needs":
    case "working": {
      const needs = panel.kind === "needs";
      const rows = needs ? needingRows(active) : workingRows(active);
      const title = needs ? "Needs you" : "Working";
      return (
        <section aria-label={title}>
          <PanelHead title={title} count={rows.length} />
          <FlatList rows={rows} label={title} {...list} />
          {rows.length === 0 && (
            <Say>{needs ? "No agent needs you now." : "No agent works now."}</Say>
          )}
        </section>
      );
    }
    case "machines":
      return <Machines now={list.now} />;
    case "workflows":
      return <Workflows {...workflows} now={list.now} age={shortAge} />;
    case "saved":
      return <SavedList active={active} {...list} />;
    case "settled":
      return <ShelfList shelf="settled" title="Settled" {...list} />;
    case "archived":
      return <ShelfList shelf="archived" title="Archived" {...list} />;
    case "filter":
      return <Filters rows={once(active, settled.rows)} />;
    case "thread": {
      const key = conversationKey(panel.row);
      const { here } = panel.row.machine;
      // Of another machine only the active ones are listed.
      const all = here ? once(active, settled.rows, others.rows) : active;
      const row = all.find((one) => conversationKey(one) === key);
      const gone =
        row === undefined &&
        live &&
        count !== null &&
        active.length >= count &&
        (!here || (readWhole(settled) && readWhole(others)));
      if (!gone) return <ThreadDetails row={row ?? panel.row} now={list.now} live={live} />;
      return (
        <section aria-label="Conversation">
          <PanelHead title={threadTitle(panel.row)} />
          <Say>{here ? "It is not in T3 Code any more." : "It is not in the list any more."}</Say>
        </section>
      );
    }
  }
}

// ── The whole ────────────────────────────────────────────────────────────────────────────────

const NONE: readonly ThreadRowVm[] = [];
const keyOf = (panel: Panel | undefined) =>
  panel === undefined ? "tree" : panel.kind === "thread" ? threadItemId(panel.row) : panel.kind;

export function AgentsSidebar({
  ref,
  picking = false,
}: {
  ref?: Ref<AgentsSidebarHandle>;
  /** It stands over the client in a narrow window. */
  picking?: boolean;
}) {
  const nav = useRef<HTMLElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const lastFocus = useRef<HTMLElement | null>(null);

  const status = useCompanion((s) => s.status);
  const page = useCompanion((s) => s.active);
  const threadId = useCompanionInside((s) => s.vm.threadId);
  const environmentId = useCompanionInside((s) => s.vm.environmentId);
  const pinnedFolded = useCompanionInside((s) => s.pinnedFolded);
  const inClient = useCompanionInside((s) => s.vm.state === "ready" && s.vm.place === "inside");
  const connected = status?.connected === true;
  // Whom they belong to is not known while keeper has no access: then none is shown.
  const private_ = status?.reason === "not_connected" || status?.reason === "revoked";
  const rows = private_ ? NONE : (page?.rows ?? NONE);
  const live = connected && page?.live === true;
  // The view names this device's own machine, or none, for a conversation of this device's.
  const current = useMemo(() => {
    const here = page?.environmentId;
    const at = environmentId ?? here;
    if (threadId === null) return null;
    const one = rows.find(
      ({ id, machine }) => id === threadId && (at ? machine.environmentId === at : machine.here),
    );
    return one === undefined ? `${at ?? ""}/${threadId}` : conversationKey(one);
  }, [rows, threadId, environmentId, page?.environmentId]);
  const now = useNow();
  const workflows = useWorkflows();
  const notice = useNotice();
  const short = useMedia(SHORT);

  const stack = useList((s) => s.stack);
  const query = useList((s) => s.query);
  const filtered = useList((s) => s.states.length + s.tags.length > 0);
  const opened = useList((s) => s.open);
  const cursor = useList((s) => s.cursor);
  const panel = stack[stack.length - 1];
  const searching = query.trim() !== "" || filtered;
  const settled = useShelfRows(
    "settled",
    panel?.kind === "thread" || panel?.kind === "filter" ? STEP : 0,
  );

  // What is met for the first time is opened or folded once; the open conversation is always in sight.
  useLayoutEffect(() => {
    const met = firstMet(rows, opened);
    if (Object.keys(met).length > 0) listStore.setState({ open: { ...opened, ...met } });
  }, [rows, opened]);
  const shownFor = useRef<string | null>(null);
  useEffect(() => {
    const row = rows.find((one) => conversationKey(one) === current);
    if (row === undefined || shownFor.current === current) return;
    shownFor.current = current;
    for (const id of pathTo(row)) setOpen(id, true);
  }, [rows, current]);

  const tree = useMemo(() => treeOf(rows, opened), [rows, opened]);
  const pinned = useMemo(() => rows.filter((row) => row.pinned), [rows]);
  const needs = useMemo(() => counted(needingRows(rows)), [rows]);
  const working = useMemo(() => counted(workingRows(rows)), [rows]);
  const left = page === null || private_ ? null : othersSay(page);
  const running = workflows.vm?.runs.filter(({ endedAtMs }) => endedAtMs === null).length ?? null;

  const onMore = useCallback((row: ThreadRowVm) => openPanel({ kind: "thread", row }), []);
  // While T3 Code does not answer a line leads to what keeper has of it, and to no refusal.
  const onOpen = useCallback(
    (row: ThreadRowVm, byKey: boolean) => {
      if (connected) open(targetOf(row), { enters: !byKey });
      else onMore(row);
    },
    [connected, onMore],
  );
  const list = { now, current, cursor, onOpen, onMore };

  // A list that comes in the tree's place takes the focus along, and gives it back to the line it left.
  const showing = keyOf(panel);
  const before = useRef(showing);
  /** In each list the line it was left from, and the lines as they stood then. */
  const leftFrom = useRef(new Map<string, { id: string; among: string[] }>());
  const inside = useRef(false);
  useLayoutEffect(() => {
    const was = before.current;
    if (was === showing) return;
    before.current = showing;
    if (!inside.current) return;
    const { id, among } = leftFrom.current.get(showing) ?? { id: "", among: [] };
    const at = among.indexOf(id);
    // The line itself; where it left the list, the next one that is there still, else the one before.
    const near = at < 0 ? [id] : [...among.slice(at), ...among.slice(0, at).reverse()];
    const lineOf = (one: string) =>
      nav.current?.querySelector<HTMLElement>(`[data-item="${CSS.escape(one)}"]`) ?? null;
    let line: HTMLElement | null = null;
    for (const one of near) line ??= lineOf(one);
    const first = (what: string) => nav.current?.querySelector<HTMLElement>(what);
    (line ?? first("[data-panel-head]") ?? first(LINES))?.focus();
  }, [showing]);

  useImperativeHandle(
    ref,
    () => ({
      focus() {
        const was = lastFocus.current;
        const head = nav.current?.querySelector<HTMLElement>("[aria-current='true'], [data-item]");
        (was?.isConnected ? was : head)?.focus();
      },
      search() {
        if (listStore.getState().stack.length > 0) listStore.setState({ stack: [] });
        field.current?.focus();
        field.current?.select();
      },
      focusList() {
        // The list is drawn once this has gone through.
        requestAnimationFrame(() => {
          const line = nav.current?.querySelector<HTMLElement>("[data-lines] [data-item]");
          (line ?? nav.current?.querySelector<HTMLElement>("[data-panel-head]"))?.focus();
        });
      },
    }),
    [],
  );

  // It comes back as it was left: the list, and how far down it. Scroll offsets are kept in a ref
  // during active scrolling and flushed when scrolling settles or on unmount so scrolling never
  // triggers per-pixel Zustand store updates.
  const pendingScroll = useRef<number | null>(null);
  const scrollTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const flushScroll = () => {
    if (scrollTimer.current !== null) {
      clearTimeout(scrollTimer.current);
      scrollTimer.current = null;
    }
    const next = pendingScroll.current;
    if (next === null) return;
    pendingScroll.current = null;
    if (listStore.getState().scroll !== next) listStore.setState({ scroll: next });
  };
  useLayoutEffect(() => {
    if (scroller.current !== null) scroller.current.scrollTop = listStore.getState().scroll;
    const unsub = listStore.subscribe((state, prev) => {
      // Cancel any deferred scroll write if an explicit reset (search, genuine stack change, or
      // store scroll update) happened while scrolling — even when `prev.scroll` was already 0.
      const stackChanged =
        state.stack.length !== prev.stack.length ||
        state.stack.some((panel, i) => panel !== prev.stack[i]);
      if (state.scroll !== prev.scroll || state.query !== prev.query || stackChanged) {
        if (scrollTimer.current !== null) {
          clearTimeout(scrollTimer.current);
          scrollTimer.current = null;
        }
        pendingScroll.current = null;
      }
    });
    return () => {
      unsub();
      if (scrollTimer.current !== null) {
        clearTimeout(scrollTimer.current);
        scrollTimer.current = null;
      }
      const next = pendingScroll.current;
      pendingScroll.current = null;
      if (next !== null && listStore.getState().scroll !== next) {
        listStore.setState({ scroll: next });
      }
    };
  }, []);

  /** One step back in the list, and never out of it: Escape changes nothing around the client. */
  const step = () => {
    if (stack.length > 0) closePanel();
    else if (searching) clearSearch();
  };
  const onKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (event.nativeEvent.isComposing || event.defaultPrevented) return;
    if (event.key === "Escape") {
      event.preventDefault();
      if (!event.repeat) step();
      return;
    }
    if (event.key === "Enter" && event.target === field.current) {
      event.preventDefault();
      nav.current?.querySelector<HTMLElement>("[data-lines] [data-item]")?.focus();
      return;
    }
    // What was done last is taken back as anywhere: the button for it may be many lines away.
    if (event.key === "z" && event.ctrlKey && !event.altKey && !isField(event.target)) {
      event.preventDefault();
      if (!event.repeat) notice?.undo?.();
      return;
    }
    onLineKeys(event, (line) => line.dispatchEvent(new MouseEvent("contextmenu", MENU)));
  };

  const library = (
    <div
      data-slot="agents-library"
      className={cn("shrink-0", short ? "mt-2 pt-1" : "border-border border-t px-3 py-2")}
    >
      {(
        [
          ["machines", Monitor, "Machines", null],
          ["workflows", Workflow, "Workflows", running],
          ["saved", Bookmark, "Saved conversations", null],
          ["settled", CircleCheck, "Settled", null],
          ["archived", Archive, "Archived", null],
        ] as const
      ).map(([kind, icon, label, count]) => (
        <Quick
          key={kind}
          id={`list:${kind}`}
          icon={icon}
          label={label}
          count={count === 0 ? null : count}
          current={panel?.kind === kind}
          className="[&>svg]:text-muted-foreground"
          onPress={() => {
            listStore.setState({ wanted: STEP });
            showList({ kind });
          }}
        />
      ))}
    </div>
  );

  const treeKnown = tree.some(({ id }) => id === cursor);
  return (
    <nav
      ref={nav}
      aria-label="Conversations"
      data-slot="agents-sidebar"
      className={cn(
        "flex h-full min-h-0 flex-col border-border bg-card",
        picking ? "w-full max-w-[540px] border-x" : "w-72 shrink-0 border-r last:border-r-0",
      )}
      onKeyDown={onKeyDown}
      onFocus={(event) => {
        inside.current = true;
        lastFocus.current = event.target;
        const line = event.target.closest<HTMLElement>(LINES);
        if (line === null) return;
        const id = line.dataset.item ?? "";
        const lines = event.currentTarget.querySelectorAll<HTMLElement>(`[data-lines] ${LINES}`);
        const among = [...lines].map((one) => one.dataset.item ?? "");
        leftFrom.current.set(showing, { id, among });
        if (line.getAttribute("role") === "treeitem") listStore.setState({ cursor: id });
      }}
      onBlur={(event) => {
        // A line that goes away says no blur's target; the window that is left says none either.
        if (event.relatedTarget !== null) {
          inside.current = event.currentTarget.contains(event.relatedTarget);
        }
      }}
    >
      <Banner short={short} />
      <div className="shrink-0 px-3 pt-3 pb-1">
        <Quick
          id="new"
          icon={SquarePen}
          label="New conversation"
          hint={linuxChords() ? "Alt T" : undefined}
          className="font-semibold text-primary"
          off={!connected}
          onPress={startNew}
        />
        <div className="mt-1.5 mb-2.5 flex h-8 items-center gap-2.5 rounded-md border border-input bg-background px-2.5 text-muted-foreground focus-within:inset-ring-2 focus-within:inset-ring-ring">
          <Search aria-hidden="true" className="size-4 shrink-0" />
          <input
            {...NO_TEXT_SUBSTITUTION}
            ref={field}
            type="search"
            aria-label="Search conversations"
            aria-keyshortcuts="Alt+/"
            placeholder="Search conversations"
            value={query}
            className="appearance-none min-w-0 flex-1 bg-transparent text-foreground text-sm outline-none placeholder:text-muted-foreground [&::-webkit-search-cancel-button]:hidden"
            onChange={(event) =>
              listStore.setState({ query: event.target.value, stack: [], scroll: 0 })
            }
          />
          {query !== "" ? (
            <button
              type="button"
              aria-label="Clear the search"
              title="Clear the search"
              className={LABEL_BUTTON}
              onClick={() => {
                listStore.setState({ query: "" });
                field.current?.focus();
              }}
            >
              <X aria-hidden="true" className="size-4" />
            </button>
          ) : (
            linuxChords() && (
              <Kbd aria-hidden="true" className="bg-transparent px-0 font-mono text-meta">
                Alt /
              </Kbd>
            )
          )}
        </div>
        <Quick
          id="needs"
          icon={TriangleAlert}
          label="Needs you"
          count={needs.now}
          older={needs.older}
          current={panel?.kind === "needs"}
          className={needs.now > 0 && live ? "text-held" : "text-muted-foreground"}
          onPress={() => showList({ kind: "needs" })}
        />
        <Quick
          id="working"
          icon={Loader}
          label="Working"
          count={working.now}
          older={working.older}
          current={panel?.kind === "working"}
          className={working.now > 0 && live ? "text-bridge-healthy" : "text-muted-foreground"}
          onPress={() => showList({ kind: "working" })}
        />
      </div>
      <div
        ref={scroller}
        className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-3 pb-1.5 [scrollbar-color:var(--input)_transparent] [scrollbar-width:thin]"
        onScroll={(event) => {
          pendingScroll.current = event.currentTarget.scrollTop;
          if (scrollTimer.current !== null) clearTimeout(scrollTimer.current);
          scrollTimer.current = setTimeout(flushScroll, 120);
        }}
        onScrollEnd={flushScroll}
      >
        {/* Without the client in sight, what stands in its place says this. */}
        {status !== null && !connected && !private_ && inClient && <Say>{status.sentence}</Say>}
        <AccessLost className="px-2.5 py-2" />
        {page !== null && !live && !private_ && (
          <Say>Last updated {formatDraftAge(page.asOfMs, now)}.</Say>
        )}
        {/* Over every list its rows stand in, but the one of the machines, which says it itself. */}
        {page !== null &&
          !private_ &&
          panel?.kind !== "machines" &&
          page.machines.map((machine) => {
            const says = machineSays(machine, now);
            return says === null ? null : <Say key={machine.environmentId}>{says}</Say>;
          })}
        {panel !== undefined ? (
          <PanelBody
            panel={panel}
            active={rows}
            settled={settled}
            workflows={workflows}
            list={list}
            live={live}
            count={private_ ? null : (page?.counts.active ?? null)}
          />
        ) : searching ? (
          <Results active={rows} {...list} />
        ) : (
          <>
            {pinned.length > 0 && (
              <section aria-labelledby="agents-pinned">
                <SectionLabel
                  id="agents-pinned"
                  end={
                    <button
                      type="button"
                      aria-label={pinnedFolded ? "Show what is pinned" : "Fold what is pinned"}
                      aria-expanded={!pinnedFolded}
                      className={LABEL_BUTTON}
                      onClick={() => foldPinned(!pinnedFolded)}
                    >
                      {pinnedFolded ? (
                        <ChevronRight aria-hidden="true" className="size-3.5" />
                      ) : (
                        <ChevronDown aria-hidden="true" className="size-3.5" />
                      )}
                    </button>
                  }
                >
                  Pinned
                </SectionLabel>
                {!pinnedFolded && (
                  <div role="tree" aria-label="Pinned" data-lines="" className="flex flex-col">
                    {pinned.map((row, at) => (
                      <ThreadRow
                        key={conversationKey(row)}
                        row={row}
                        now={now}
                        pinned
                        // The tree says which one is open; its shortcut is marked where the tree hides it.
                        current={conversationKey(row) === current}
                        cursor={at === 0}
                        onOpen={onOpen}
                        onMore={onMore}
                      />
                    ))}
                  </div>
                )}
              </section>
            )}
            <section aria-labelledby="agents-projects">
              <SectionLabel
                id="agents-projects"
                end={
                  <button
                    type="button"
                    aria-label="Filter conversations"
                    title="Filter conversations"
                    className={LABEL_BUTTON}
                    onClick={() => openPanel({ kind: "filter" })}
                  >
                    <ListFilter aria-hidden="true" className="size-4" />
                  </button>
                }
              >
                Projects
              </SectionLabel>
              <div role="tree" aria-label="Projects" data-lines="" className="flex flex-col">
                {tree.map((item, at) => {
                  const stands = treeKnown ? item.id === cursor : at === 0;
                  return item.kind === "thread" ? (
                    <ThreadRow
                      key={item.id}
                      row={item.row}
                      level={item.level}
                      now={now}
                      current={conversationKey(item.row) === current}
                      cursor={stands}
                      onOpen={onOpen}
                      onMore={onMore}
                    />
                  ) : (
                    <HeadRow key={item.id} item={item} cursor={stands} onToggle={setOpen} />
                  );
                })}
              </div>
              {rows.length === 0 && (
                <Say>
                  {private_
                    ? "Connect to see your conversations."
                    : page === null
                      ? "Reading your conversations."
                      : "No active conversations."}
                </Say>
              )}
              {page !== null && page.counts.active > rows.length && rows.length > 0 && (
                <>
                  <Say>
                    The first {rows.length.toLocaleString()} of{" "}
                    {page.counts.active.toLocaleString()}.
                  </Say>
                  <More
                    onPress={() =>
                      void attempt(
                        "companion.sidebar.more",
                        showMoreActive,
                        "There is no more of them now.",
                      )
                    }
                  />
                </>
              )}
              {left !== null && <Say>{left}</Say>}
            </section>
          </>
        )}
        {short && library}
      </div>
      {notice !== null && <NoticeLine notice={notice} className="border-t" />}
      {!short && library}
    </nav>
  );
}
