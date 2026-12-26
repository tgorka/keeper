/**
 * Phone stack shell (Stories 13.1/13.2, AD-31).
 *
 * The single-pane projection of the existing selection state for viewports
 * below 768px: exactly one visible level at a time — level 0 Inbox, level 1
 * Room, level 2 Detail — derived purely from `roomsStore.selected` (0 ↔ 1) and
 * the lifted `detailStore` (1 ↔ 2). No routing library, no forked components:
 * the stack mounts the unchanged `ChatListPane` / `ConversationPane` /
 * `DetailPanel` trees. Level 0 stays mounted under every push so the Inbox
 * scroll offset survives; higher levels are opaque `bg-background` overlays.
 *
 * Story 13.2 adds the native-feeling, reversible, accessible stack:
 * - A single 52px `PhoneHeader` owns the bar at both overlay levels (UX-DR21);
 *   `ConversationPane` renders with `showHeader={false}` so there is never a
 *   second bar.
 * - Transform-driven push/pop transitions (~250ms ease-out; the level beneath
 *   shifts back 25% and dims), rendered as instant cuts under
 *   `prefers-reduced-motion` (`useReducedMotion`). An exiting level stays
 *   mounted until its transform transition ends (presence), so pop animates.
 * - An edge-swipe-back gesture on the active overlay's leading ~20px, active
 *   only at level ≥ 1 (FR-60): the drag tracks the finger, commits `onBack`
 *   past half the width or on a fast flick, and snaps back otherwise. Level
 *   0's leading edge is reserved for the Story 13.3 drawer.
 * - Focus management (UX-DR28 / DW-110): push focuses the new level's back
 *   button, pop restores focus to the element that pushed, Escape pops one
 *   level, and covered levels are `inert`.
 * - DW-109: a phone-scoped effect closes the Detail panel whenever the
 *   selection changes, so a room (re)selected with Detail open lands on the
 *   Room level — never on Detail. Desktop detail persistence is untouched
 *   (this component mounts only on the phone tier).
 *
 * Story 62.2 (FR-397, FR-398, AD-163) gives the stack its first non-chat
 * surfaces, by the same rule: a level is derived from state that already
 * exists, here `primaryViewStore.view`. With no room selected, a view such
 * as Settings pushes a level 1 over the Inbox with a "Back to Inbox" bar —
 * one thing at a time, views rather than columns. A selected room outranks a
 * view level: a notification tap lands on the Room, and popping it returns
 * to whatever view was under it. Back, edge-swipe and Escape pop these
 * levels through the same `onBack`. Settings' category (Story 102.8) is a
 * sub-level of its view level held here, so that same `onBack` returns a
 * category to the category list before it returns to the Inbox.
 *
 * Story 66.1 (FR-457…FR-459, AD-197) makes Approvals, Bridges and Sync the
 * same kind of level: `src/lib/phone-surfaces.ts` is the table of views the
 * stack renders, and every setter of `primaryViewStore` that already exists —
 * the drawer rows, the Inbox header's Approvals chip, the palette's
 * `open-approval`/`open-bridges`, the ⌘3/⌘4 chords, a bridge notification —
 * lands here without knowing the phone exists, because the level is derived
 * from the store rather than routed to. The chords are therefore *routed the
 * same way* rather than withheld on the phone tier: the registry pattern
 * (`use-approval-shortcut.ts`, `use-bridges-shortcut.ts`) sets the view and
 * nothing else, and a hardware keyboard on an iPad-sized phone gets the
 * surface it asked for. What the phone has no surface for is absent from the
 * drawer (`SidebarPane` filters by the same table), never a dead row.
 *
 * Story 66.3 (FR-464…FR-466, AD-200) adds Files by the same three edits:
 * `files-phone-pane.tsx` is the desktop's readers in one column — the folders,
 * one listing, one file — and keeps its own navigation inside the level, so
 * the stack sees one surface and pops it as a whole.
 *
 * Story 66.4 (FR-467…FR-469, AD-200) adds Notes: the list at level 1, the
 * note at level 2 (`notes-phone-pane.tsx`), the second level pushed through
 * the `pushedSurface` state.
 * Quick capture is a sheet mounted beside the drawer (`CapturePhoneSheet`).
 *
 * Home is a whole window like Agents. Where this device's home hides the Inbox,
 * Home is level 0 of the stack instead, with the Inbox's status band, banner,
 * focus and gestures: every back lands on it (`home.ts` moves
 * `setView("inbox")` there) and names it.
 */
import { RefreshCw, WifiOff } from "lucide-react";
import {
  type FocusEventHandler,
  type KeyboardEvent,
  type ReactNode,
  type PointerEvent as ReactPointerEvent,
  type TransitionEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { AccountStatusPill, useAccountStatusShown } from "@/components/account/account-status-line";
import { AgentsWindow } from "@/components/agents/agents-window";
import { ApprovalPane } from "@/components/approval/approval-pane";
import { CapturePhoneSheet } from "@/components/capture/capture-phone-sheet";
import { FilesPhonePane } from "@/components/files/files-phone-pane";
import { BridgesPane } from "@/components/layout/bridges-pane";
import { ChatListPane } from "@/components/layout/chat-list-pane";
import { ConversationPane } from "@/components/layout/conversation-pane";
import { DetailPanel } from "@/components/layout/detail-panel";
import { LeadingDrawer } from "@/components/layout/leading-drawer";
import { PhoneBackBar, PhoneHeader, usePhoneRootTitle } from "@/components/layout/phone-header";
import { PhoneInboxHeader } from "@/components/layout/phone-inbox-header";
import { PhoneSearchSurface } from "@/components/layout/phone-search-surface";
import { SETTINGS_PHONE_BACK_TO_LIST, SettingsPane } from "@/components/layout/settings-pane";
import { OFFLINE_PILL_TEXT } from "@/components/layout/sidebar-pane";
import { VerifyBanner } from "@/components/layout/verify-banner";
import { NotesPhoneList, NotesPhoneNote } from "@/components/notes/notes-phone-pane";
import { SETTINGS_BACK_LABEL } from "@/components/settings/settings-categories";
import { DrivesSyncPane } from "@/components/sync/drives-sync-panel";
import { useKeyboardInset } from "@/hooks/use-keyboard-inset";
import { useReducedMotion } from "@/hooks/use-reduced-motion";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { useStaleResumePill } from "@/hooks/use-stale-resume-pill";
import { useWideMap } from "@/hooks/use-wide-map";
import { VIEWS } from "@/lib/contributions/views";
import { logFailure } from "@/lib/failure";
import { goToRootView } from "@/lib/go-to-view";
import { syncNow } from "@/lib/ipc/client";
import { type PhoneSurface, phoneSurfaceFor } from "@/lib/phone-surfaces";
import type { SettingsCategoryId } from "@/lib/settings-categories";
import { accountStatusStore, useShellOffline } from "@/lib/stores/account-status";
import { useCapabilitiesStore, useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { detailStore, useDetailStore } from "@/lib/stores/detail-ui";
import { useHiddenViews } from "@/lib/stores/home";
import { pageOverMap as isOverMap, keeperbookStore, useKeeperbook } from "@/lib/stores/keeperbook";
import { leadingDrawerStore, useLeadingDrawerStore } from "@/lib/stores/leading-drawer";
import { setMapBarSlot } from "@/lib/stores/map-bar";
import { usePlatformStore } from "@/lib/stores/platform";
import { usePrimaryView } from "@/lib/stores/primary-view";
import { roomsStore, useRoomsStore } from "@/lib/stores/rooms";
import { searchSurfaceStore, useSearchSurfaceStore } from "@/lib/stores/search-surface";
import { cn } from "@/lib/utils";

/** Commit the edge-swipe as a flick when the drag averaged over this speed… */
const FLICK_VELOCITY_PX_PER_MS = 0.5;
/** …and travelled at least this far (so a tap on the edge zone never pops). */
const FLICK_MIN_DX_PX = 40;

/**
 * The level-0 pull-down reveal threshold (Story 13.4): a downward pull released
 * in `[reveal, refresh)` opens Search; below it snaps back with no open.
 */
const PULL_REVEAL_THRESHOLD_PX = 64;

/**
 * The second, larger threshold on the same pull axis (Story 13.6): released at
 * or past this distance the pull triggers a refresh — `syncNow()` kicks each
 * active account's SyncService — instead of opening Search. The indicator's
 * affordance switches as the finger crosses it.
 */
const PULL_REFRESH_THRESHOLD_PX = 128;

/**
 * Fallback ceiling on the refresh spinner: it normally clears on the next
 * connection-status tick, but a fully offline (tickless) session must still
 * resolve — never a stuck spinner, never an error toast.
 */
const REFRESH_SPINNER_TIMEOUT_MS = 8000;

/** Clamp a drag delta to the swipeable range `0..width`. */
function clampDx(dx: number, width: number): number {
  return Math.min(Math.max(dx, 0), width);
}

interface StackLevelProps {
  /** Which stack level this wrapper renders (exposed as `data-level` for tests). */
  levelIndex: 0 | 1 | 2;
  /** Whether the level should be shown (current level ≥ this one). */
  open: boolean;
  /** Whether a higher level covers this one (shift back 25% + dim). */
  covered: boolean;
  /** Covered/exited levels are inert so keyboard/AT never reach behind the top. */
  inert: boolean;
  /** Reduced motion renders every role change as an instant cut. */
  reducedMotion: boolean;
  /** Live px offset while this level is being edge-dragged, else `null`. */
  dragX: number | null;
  /** 0..1 progress of the level above being dragged away (returns -25% → 0), else `null`. */
  coveredProgress: number | null;
  className?: string;
  onFocusCapture?: FocusEventHandler<HTMLDivElement>;
  children: ReactNode;
}

/**
 * One stack level with presence: it mounts as soon as `open` flips true
 * (sliding in from the trailing edge unless reduced motion) and, on `open`
 * flipping false, stays mounted at `translateX(100%)` until its transform
 * transition ends — so pop animates — then unmounts. The transform is derived
 * from the level's role: active → 0, covered → -25% + dim, entering/exiting →
 * 100%; an in-flight edge-drag overrides it with the finger's offset.
 */
function StackLevel({
  levelIndex,
  open,
  covered,
  inert,
  reducedMotion,
  dragX,
  coveredProgress,
  className,
  onFocusCapture,
  children,
}: StackLevelProps) {
  const nodeRef = useRef<HTMLDivElement>(null);
  const [present, setPresent] = useState(open);
  // `entering` holds the just-mounted level at translateX(100%) for one styled
  // frame so the transition to translateX(0) has a start point to animate from.
  const [entering, setEntering] = useState(false);

  // Presence bookkeeping is derived during render (the sanctioned setState-in-
  // render adjustment) so a push mounts the level in the same pass it opens.
  if (open && !present) {
    setPresent(true);
    setEntering(!reducedMotion);
  }
  if (!open && present && (reducedMotion || entering)) {
    // Reduced motion pops as an instant cut; a pop that interrupts a not-yet-
    // started enter has no transition to wait for — unmount immediately.
    setPresent(false);
    setEntering(false);
  }

  useLayoutEffect(() => {
    if (!entering) {
      return;
    }
    // Force a style/layout flush at the off-screen transform, then move to the
    // active transform — the computed-style change is what starts the slide.
    nodeRef.current?.getBoundingClientRect();
    setEntering(false);
  }, [entering]);

  // Presence normally ends on the transform `transitionend`, but that event can be
  // missed (transition interrupted, tab hidden mid-animation). Guard the animated-
  // exit path with a timeout so a popped level can never leak as a permanently-
  // mounted inert pane. Reduced-motion / not-yet-started enters already unmount
  // synchronously in the render-time presence check above.
  useEffect(() => {
    if (open || reducedMotion || !present) {
      return;
    }
    const id = window.setTimeout(() => setPresent(false), 400);
    return () => window.clearTimeout(id);
  }, [open, reducedMotion, present]);

  if (!present) {
    return null;
  }

  const exiting = !open;
  const dragging = dragX !== null || coveredProgress !== null;

  let transform: string;
  if (dragX !== null) {
    transform = `translateX(${dragX}px)`;
  } else if (entering || exiting) {
    transform = "translateX(100%)";
  } else if (coveredProgress !== null) {
    transform = `translateX(${-25 * (1 - coveredProgress)}%)`;
  } else if (covered) {
    transform = "translateX(-25%)";
  } else {
    transform = "translateX(0)";
  }

  const onTransitionEnd = (e: TransitionEvent<HTMLDivElement>) => {
    // Only the wrapper's own transform transition ends presence — a child's
    // transition (or the covered shift) must never unmount the level.
    if (e.target !== e.currentTarget || e.propertyName !== "transform") {
      return;
    }
    if (!open) {
      setPresent(false);
    }
  };

  return (
    <div
      ref={nodeRef}
      data-level={levelIndex}
      inert={inert}
      onFocusCapture={onFocusCapture}
      onTransitionEnd={onTransitionEnd}
      className={cn(
        "flex flex-col bg-background ease-out",
        // An in-flight drag tracks the finger 1:1; transitions resume on release.
        dragging ? "transition-none" : "transition-transform",
        reducedMotion ? "duration-0" : "duration-[250ms]",
        covered && "brightness-95",
        exiting && "pointer-events-none",
        className,
      )}
      style={{ transform }}
    >
      {children}
    </div>
  );
}

/** What the split tablet's room pane says before a room is chosen (UX-DR146). */
export const TABLET_NO_ROOM_SENTENCE = "Choose a conversation from the list.";

/** What stands under a header ends where the system's own begins: a home indicator, a taskbar, a notch at the side. */
const OFF_THE_BARS = "pr-[var(--safe-right)] pb-[var(--safe-bottom)] pl-[var(--safe-left)]";

/** The room levels' box on a split tablet: right of the Inbox column. */
const ROOM_PANE_SPLIT = "absolute inset-y-0 right-0 left-[var(--tablet-list)] z-10";

const buttonsOf = (map: Element) => [
  ...map.querySelectorAll<HTMLElement>("button:not([disabled])"),
];

/** The page takes the focus once it is read; until then the keys are heard here, not by nobody. */
const focused = (box: HTMLElement | null) => box?.focus({ preventScroll: true });

export function PhoneShell() {
  const selectedRoom = useRoomsStore((s) => s.selected);
  const detailOpen = useDetailStore((s) => s.open);
  const toggleDetail = useDetailStore((s) => s.toggleDetail);
  const reducedMotion = useReducedMotion();
  const tablet = usePlatformStore((s) => s.tablet);

  // Keyboard avoidance (Story 13.5, UX-DR25): only the phone tier drives the
  // `--kb-inset` var — the visualViewport listener never runs on desktop/tablet,
  // so the desktop layout stays byte-for-byte.
  const { phone, split: splitLayout } = useShellLayout();
  useKeyboardInset({ enabled: phone });

  // Story 62.2 / 66.1 / 66.4: the view levels. With no room selected, a view
  // the phone has a surface for occupies level 1 (`phoneSurfaceFor` is the
  // table; Sync, Files and Notes only where their capability is on — absent,
  // never a dead level), and a surface's pushed second view — the open note,
  // a session's board — level 2. A selected room outranks them
  // all: a notification tap must land on the Room.
  const view = usePrimaryView();
  const capabilities = useCapabilitiesStore((s) => s.capabilities);
  const surface = phoneSurfaceFor(view, capabilities);
  const homeIsRoot = useHiddenViews().includes("inbox");
  const rootTitle = usePhoneRootTitle();
  // A room opened "in the Inbox" — a notification, a restored launch — has no
  // Inbox to open over there, and left selected it would cover the next surface.
  const strayRoom = homeIsRoot && view === "home" && selectedRoom !== null;
  const selected = strayRoom ? null : selectedRoom;
  useEffect(() => {
    if (strayRoom) {
      roomsStore.getState().selectRoom(null);
    }
  }, [strayRoom]);
  // Home is a page, not a list to choose a room from: it takes the whole width.
  const split = splitLayout && !homeIsRoot;
  // Which surface has its second view pushed over its first, or null. Shell
  // state rather than a store field because only this stack has two views to
  // choose from — the desktop panes show both at once — and it resets whenever
  // the surface it belongs to is no longer showing, so re-entering always
  // lands on the list. Derived during render, the sanctioned setState-in-render
  // adjustment `StackLevel` uses.
  const [pushedSurface, setPushedSurface] = useState<PhoneSurface | null>(null);
  if (pushedSurface !== null && surface !== pushedSurface) {
    setPushedSurface(null);
  }
  const surfaceOpen = selected === null && surface !== null;
  // A page opened from a tablet's map lies over it, and the map stays as it was left.
  const overMap = useKeeperbook(isOverMap);
  const pageOverMap = overMap && surface === "river";
  const pushed: PhoneSurface | null = pageOverMap ? "keeperbook" : pushedSurface;
  const pushedLevelOpen =
    surfaceOpen && (pageOverMap || (pushedSurface !== null && pushedSurface === surface));
  // What level 2 draws, held across its exit for the same reason level 1
  // holds `shownSurface` below.
  const lastPushedRef = useRef(pushed);
  if (pushed !== null) {
    lastPushedRef.current = pushed;
  }
  const shownPushed = pushed ?? lastPushedRef.current;
  // What the view level draws, held across its exit: `surface` goes null the
  // moment the view leaves, but the level stays mounted until its slide ends
  // (presence), and it must keep drawing the surface that is leaving — not
  // mount the other one, whose sections would start their reads.
  const lastSurfaceRef = useRef(surface);
  if (surface !== null) {
    lastSurfaceRef.current = surface;
  }
  const shownSurface = surface ?? lastSurfaceRef.current;
  // On a tablet held sideways the map has the whole screen, and the way to the menu over its corner.
  const wideMap = useWideMap() && shownSurface === "river";
  // The Settings category the view level has drilled into, or null for the
  // category list: a sub-level of the Settings view level, owned here so the
  // stack's one back (header, edge swipe, Escape) pops it before the level.
  // It does not move `level` — the category draws inside the same level — and
  // entering Settings lands on the list; a room opened over Settings and
  // popped again keeps it.
  const [settingsCategory, setSettingsCategory] = useState<SettingsCategoryId | null>(null);
  const settingsShowing = surface === "settings";
  const [wasSettingsShowing, setWasSettingsShowing] = useState(settingsShowing);
  if (settingsShowing !== wasSettingsShowing) {
    setWasSettingsShowing(settingsShowing);
    if (settingsShowing) {
      setSettingsCategory(null);
    }
  }
  const settingsCategoryOpen = surfaceOpen && settingsShowing && settingsCategory !== null;
  // A page open in Keeperbook is, like a Settings category, a place inside its level: the stack's
  // back pops it first. It has the whole level: a swipe zone at its edge would take the pen's strokes
  // there (KB/AD-8). Keeperbook draws its own bar, over the shelf too.
  const keeperbookPageOpen = useKeeperbook((s) => s.page !== null) && surface === "keeperbook";

  // Whoever leaves the map leaves the page that lies over it: it is not there when they come back another way.
  const leftOverMap = overMap && (surface !== "river" || selected !== null);
  useEffect(() => {
    if (leftOverMap) keeperbookStore.getState().closePage();
  }, [leftOverMap]);

  // One visible level, derived purely from existing state:
  //   selected -> Room (1) or, with Detail open, Detail (2);
  //   else a view surface -> level 1, or its pushed level -> 2; else Inbox (0).
  const level =
    selected !== null ? (detailOpen ? 2 : 1) : pushedLevelOpen ? 2 : surfaceOpen ? 1 : 0;

  // The Notes list pushes its note from an effect that fires on the active
  // panel target changing, so the callback identity has to hold still.
  const pushNotes = useCallback(() => setPushedSurface("notes"), []);

  // DW-109 (phone-scoped): a selection change never lands on Detail — close it
  // whenever `selected` changes so a room (re)selected with Detail open resolves
  // to the Room level. `openDetail()` leaves `selected` unchanged, so the
  // tap-identity → Detail push still works, and the previous-value guard keeps
  // a mount (e.g. crossing the breakpoint) from discarding an open Detail.
  // Desktop persistence is untouched: this component mounts only on the phone tier.
  // Compare by value (accountId + roomId), not object identity, so a store re-emit
  // of the *same* room with a fresh object reference (a future deep-link/search
  // re-selection) never spuriously closes an open Detail — only a genuine room
  // change closes it, landing the stack on the Room level.
  const prevSelectedRef = useRef(selected);
  useEffect(() => {
    const prev = prevSelectedRef.current;
    const changed = prev?.accountId !== selected?.accountId || prev?.roomId !== selected?.roomId;
    if (changed) {
      prevSelectedRef.current = selected;
      detailStore.getState().closeDetail();
    }
  }, [selected]);

  // Pop exactly one level: Detail closes back to the Room; the Room clears the
  // selection back to the Inbox; a pushed second view closes back to its list;
  // a view level returns to the Inbox view. Read the stores imperatively so
  // the handler never closes over stale render state.
  const onBack = () => {
    if (roomsStore.getState().selected !== null) {
      if (detailStore.getState().open) {
        detailStore.getState().closeDetail();
        return;
      }
      roomsStore.getState().selectRoom(null);
      return;
    }
    if (pageOverMap) {
      keeperbookStore.getState().back();
      return;
    }
    if (pushedLevelOpen) {
      setPushedSurface(null);
      return;
    }
    if (settingsCategoryOpen) {
      setSettingsCategory(null);
      return;
    }
    if (keeperbookPageOpen) {
      keeperbookStore.getState().back();
      return;
    }
    goToRootView();
  };

  // ---- Focus management (UX-DR28 / DW-110) -------------------------------
  const back1Ref = useRef<HTMLButtonElement>(null);
  const back2Ref = useRef<HTMLButtonElement>(null);
  // The view levels' own back buttons: a room level popping while a view level
  // opens beneath it would have two headers claiming one ref for the length of
  // the exit transition, and the unmount would null it out from under the
  // header that stayed.
  const surfaceBack1Ref = useRef<HTMLButtonElement>(null);
  const surfaceBack2Ref = useRef<HTMLButtonElement>(null);
  const roomLevels = selected !== null;
  // A tablet at least 840 dp wide (story 98.3 #5, UX-DR146) shows the rooms
  // list and the open room side by side: the room levels stand beside the
  // Inbox rather than over it, so the Inbox stays live — never dimmed, shifted
  // or inert — while a room is open. The view levels still cover the whole.
  const sideBySide = split && roomLevels;
  // The most recently focused element per level, tracked via focus-capture on
  // each level's wrapper — captured *before* a push makes the level inert (an
  // inert subtree blurs its focus, so reading `document.activeElement` in the
  // push effect would already be too late).
  const lastFocusedRef = useRef(new Map<number, HTMLElement>());
  // The element that pushed each level, restored on the matching pop.
  const pushersRef = useRef(new Map<number, HTMLElement | null>());
  // Where on the map the pusher stood: under a page its row can be renamed or deleted meanwhile.
  const onMapRef = useRef<{ map: Element; at: number } | null>(null);
  const prevLevelRef = useRef(level);

  useEffect(() => {
    const prev = prevLevelRef.current;
    prevLevelRef.current = level;
    if (level === prev) {
      return;
    }
    if (level > prev) {
      // Push: remember the pusher (the element focused on the level we left)
      // and move focus to the new level's back button — the room levels' or
      // the view levels', whichever occupies it this render.
      const from = lastFocusedRef.current.get(prev) ?? null;
      pushersRef.current.set(level, from);
      const map = from?.closest(".journey-view") ?? null;
      onMapRef.current =
        from === null || map === null ? null : { map, at: buttonsOf(map).indexOf(from) };
      const backRef =
        level === 2
          ? roomLevels
            ? back2Ref
            : surfaceBack2Ref
          : roomLevels
            ? back1Ref
            : surfaceBack1Ref;
      // `preventScroll`: the level is still at its entering offset when this
      // runs, and a focus that scrolls into view scrolls the stack's own
      // clipping root to reach it — measured on the sessions board (98.2),
      // which then sat 238 px left of the screen after its slide ended. Where
      // a level lies is the transition's business, never focus's.
      backRef.current?.focus({ preventScroll: true });
      return;
    }
    // Pop: restore focus to the element that pushed the popped level; when it
    // is gone (deep link, unmounted row), fall back to the active back button.
    const pusher = pushersRef.current.get(prev) ?? null;
    for (let l = prev; l > level; l--) {
      pushersRef.current.delete(l);
    }
    // `preventScroll` for the push's reason: the pusher may sit in a level that
    // is itself sliding (a card's room opened over the board pops 2 → 1, and the
    // pusher is the sessions row on the leaving surface level).
    if (pusher?.isConnected) {
      pusher.focus({ preventScroll: true });
    } else if (level === 1) {
      const stood = onMapRef.current;
      const near = stood?.map.isConnected ? buttonsOf(stood.map) : [];
      (
        near[Math.min(Math.max(stood?.at ?? 0, 0), near.length - 1)] ??
        (roomLevels ? back1Ref : surfaceBack1Ref).current
      )?.focus({ preventScroll: true });
    }
    // `roomLevels` is a fact about the same render as `level`; a selection
    // change at an unchanged level returns at the guard above.
  }, [level, roomLevels]);

  const captureFocusFor =
    (l: number): FocusEventHandler<HTMLDivElement> =>
    (e) => {
      lastFocusedRef.current.set(l, e.target as HTMLElement);
    };

  // Escape pops one level at any level ≥ 1 (the keyboard twin of the chevron).
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "Escape" || e.defaultPrevented || level === 0) {
      return;
    }
    // Ignore keys from portalled overlays (menus/popovers live outside the
    // stack's DOM but still bubble through the React tree).
    if (!e.currentTarget.contains(e.target as Node)) {
      return;
    }
    e.preventDefault();
    onBack();
  };

  // ---- Edge-swipe back (FR-60), active only at level ≥ 1 ------------------
  const containerRef = useRef<HTMLDivElement>(null);
  const pointerRef = useRef<{
    pointerId: number;
    startX: number;
    startT: number;
    width: number;
  } | null>(null);
  const [drag, setDrag] = useState<{ dx: number; width: number } | null>(null);

  const onEdgePointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (pointerRef.current !== null) {
      return;
    }
    const rectWidth = containerRef.current?.getBoundingClientRect().width ?? 0;
    const width = rectWidth > 0 ? rectWidth : window.innerWidth;
    pointerRef.current = { pointerId: e.pointerId, startX: e.clientX, startT: e.timeStamp, width };
    e.currentTarget.setPointerCapture(e.pointerId);
    setDrag({ dx: 0, width });
  };

  const onEdgePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    setDrag({ dx: clampDx(e.clientX - pointer.startX, pointer.width), width: pointer.width });
  };

  const onEdgePointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    pointerRef.current = null;
    setDrag(null);
    const dx = clampDx(e.clientX - pointer.startX, pointer.width);
    const dt = Math.max(e.timeStamp - pointer.startT, 1);
    const flick = dx > FLICK_MIN_DX_PX && dx / dt > FLICK_VELOCITY_PX_PER_MS;
    if (dx > pointer.width * 0.5 || flick) {
      onBack();
      return;
    }
    // Released below the threshold: `drag` cleared above, so the active level's
    // transform returns to 0 through the normal transition (snap back).
  };

  const onEdgePointerCancel = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    pointerRef.current = null;
    setDrag(null);
  };

  // ---- Leading drawer (Story 13.3) ----------------------------------------
  const drawerOpen = useLeadingDrawerStore((s) => s.isOpen);
  const drawerButtonRef = useRef<HTMLButtonElement>(null);
  // UX-DR28: return focus to the avatar drawer button whenever the drawer
  // transitions open → closed (the edge-swipe-open path radix cannot auto-restore
  // for; a button-opened close is already covered by radix, and re-focusing the
  // same element is a no-op).
  const prevDrawerOpenRef = useRef(drawerOpen);
  useEffect(() => {
    const wasOpen = prevDrawerOpenRef.current;
    prevDrawerOpenRef.current = drawerOpen;
    if (wasOpen && !drawerOpen) {
      drawerButtonRef.current?.focus();
    }
  }, [drawerOpen]);

  // The level-0 leading-edge swipe-to-open zone (mirrors the 13.2 back-swipe
  // pointer math): a leading→trailing drag past half the width, or a rightward
  // flick, opens the drawer. Reserved for level 0 only — level ≥ 1's leading edge
  // is the back-swipe. The zone starts *below* the header so it never overlaps the
  // avatar drawer button's 44pt hit area (the top-left corner is the tap
  // affordance; the list's leading edge is the swipe affordance).
  const openPointerRef = useRef<{
    pointerId: number;
    startX: number;
    startT: number;
    width: number;
  } | null>(null);

  const onOpenEdgePointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (openPointerRef.current !== null) {
      return;
    }
    const rectWidth = containerRef.current?.getBoundingClientRect().width ?? 0;
    const width = rectWidth > 0 ? rectWidth : window.innerWidth;
    openPointerRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startT: e.timeStamp,
      width,
    };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const onOpenEdgePointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = openPointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    openPointerRef.current = null;
    const dx = clampDx(e.clientX - pointer.startX, pointer.width);
    const dt = Math.max(e.timeStamp - pointer.startT, 1);
    const flick = dx > FLICK_MIN_DX_PX && dx / dt > FLICK_VELOCITY_PX_PER_MS;
    if (dx > pointer.width * 0.5 || flick) {
      leadingDrawerStore.getState().open();
    }
  };

  const onOpenEdgePointerCancel = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = openPointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    openPointerRef.current = null;
  };

  // ---- Level-0 pull-down: open Search / refresh (Stories 13.4 + 13.6) -----
  // One continuous gesture axis, mirroring the drawer-open pointer-threshold
  // math vertically: a downward pull that starts while the Inbox list is
  // scrolled to top and is released in `[reveal, refresh)` (or flicks) opens the
  // Search surface; released at ≥ the refresh threshold it kicks the sync loop
  // instead (Story 13.6). Below the reveal threshold it snaps back with no
  // action, and a pull that starts scrolled away from the top is left to native
  // scrolling (armed === false).
  const searchSurfaceOpen = useSearchSurfaceStore((s) => s.isOpen);
  const magnifierRef = useRef<HTMLButtonElement>(null);
  const offline = useShellOffline();
  // Reduced-capability (iOS/phone) tier gate for the persistent offline pill
  // (Story 14.6): false on desktop and pre-hydration, so a narrow desktop window
  // mounting this shell keeps its connectivity UI byte-identical.
  const isReducedCapability = useIsReducedCapabilityPlatform();
  // The live pull distance while an armed pull drags (drives the indicator's
  // affordance switch), and the post-release refresh spinner.
  const [pullDy, setPullDy] = useState<number | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const pullPointerRef = useRef<{
    pointerId: number;
    startY: number;
    startT: number;
    armed: boolean;
  } | null>(null);

  const onPullPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (pullPointerRef.current !== null) {
      return;
    }
    // Arm only when the Inbox list is at its top (native scroll otherwise). The
    // scroll viewport is the shadcn ScrollArea's; absent (empty/loading) counts as
    // "at top" so the gesture still opens Search from an empty inbox.
    const viewport = containerRef.current?.querySelector<HTMLElement>(
      '[data-slot="scroll-area-viewport"]',
    );
    const atTop = viewport === null || viewport === undefined || viewport.scrollTop <= 0;
    if (!atTop) {
      // Not at the top: native scroll owns this gesture. Tracking an uncaptured
      // pointer here would strand `pullPointerRef` if the finger then lifts off
      // the thin pull band (no `pointerup` reaches the zone), and the guard above
      // would kill every later pull. Leave the ref null so scrolling and future
      // pulls both keep working.
      return;
    }
    pullPointerRef.current = {
      pointerId: e.pointerId,
      startY: e.clientY,
      startT: e.timeStamp,
      armed: true,
    };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const onPullPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pullPointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId || !pointer.armed) {
      return;
    }
    setPullDy(Math.max(e.clientY - pointer.startY, 0));
  };

  const onPullPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pullPointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    pullPointerRef.current = null;
    setPullDy(null);
    if (!pointer.armed) {
      return;
    }
    const dy = e.clientY - pointer.startY;
    // Past the refresh threshold the release refreshes instead of opening
    // Search (Story 13.6): best-effort `syncNow()` resumes each active
    // account's SyncService. An IpcError is swallowed and only clears the
    // spinner — never an error toast; a fully offline session shows the
    // refresh-scoped pull-offline pill instead of a spinner and, on the reduced
    // tier, settles into the persistent offline pill (Story 14.6) below.
    if (dy >= PULL_REFRESH_THRESHOLD_PX) {
      // Guard against a second qualifying pull re-firing `syncNow()` and
      // re-arming the spinner timeout while a refresh is already in flight.
      if (!refreshing) {
        setRefreshing(true);
        void syncNow().catch((raw: unknown) => {
          logFailure("phone.pullRefresh")(raw);
          setRefreshing(false);
        });
      }
      return;
    }
    const dt = Math.max(e.timeStamp - pointer.startT, 1);
    const flick = dy > FLICK_MIN_DX_PX && dy / dt > FLICK_VELOCITY_PX_PER_MS;
    if (dy > PULL_REVEAL_THRESHOLD_PX || flick) {
      searchSurfaceStore.getState().open();
    }
  };

  const onPullPointerCancel = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pointer = pullPointerRef.current;
    if (pointer === null || e.pointerId !== pointer.pointerId) {
      return;
    }
    pullPointerRef.current = null;
    setPullDy(null);
  };

  // The refresh spinner clears on the next connection-status tick (the streamed
  // Rust status is the honest "sync answered" signal), with a timeout ceiling so
  // a tickless offline session never strands a spinner.
  useEffect(() => {
    if (!refreshing) {
      return;
    }
    const unsubscribe = accountStatusStore.subscribe(() => setRefreshing(false));
    const timeout = window.setTimeout(() => setRefreshing(false), REFRESH_SPINNER_TIMEOUT_MS);
    return () => {
      unsubscribe();
      window.clearTimeout(timeout);
    };
  }, [refreshing]);

  // UX-DR28: return focus to the Inbox magnifier when the Search surface
  // transitions open → closed. Radix restores focus to the opener it captured, but
  // the pull-down opens the surface with no focused trigger — so re-focus the
  // magnifier here for that path (a magnifier-opened close is already covered by
  // radix; re-focusing the same element is a harmless no-op).
  const prevSearchOpenRef = useRef(searchSurfaceOpen);
  useEffect(() => {
    const wasOpen = prevSearchOpenRef.current;
    prevSearchOpenRef.current = searchSurfaceOpen;
    if (wasOpen && !searchSurfaceOpen) {
      magnifierRef.current?.focus();
    }
  }, [searchSurfaceOpen]);

  // The level-0 pull-down zone: a thin band across the top of the Inbox list,
  // below the header, that arms the pull-to-open-Search / pull-to-refresh
  // gesture axis. Below-threshold releases and pulls that start scrolled-away
  // no-op (native scroll).
  const pullDownZone = (
    <div
      aria-hidden="true"
      data-testid="pull-down-search"
      className="absolute top-[calc(var(--safe-top)+var(--phone-header))] right-0 left-5 z-10 h-6 touch-none"
      onPointerDown={onPullPointerDown}
      onPointerMove={onPullPointerMove}
      onPointerUp={onPullPointerUp}
      onPointerCancel={onPullPointerCancel}
      onLostPointerCapture={onPullPointerCancel}
    />
  );

  // The pull indicator (Story 13.6): appears once the drag crosses the Search
  // reveal band and switches affordance at the refresh threshold; after a
  // refreshing release it stays as the spinner until the next status tick. A
  // refresh in flight while every signed-in account is offline shows the
  // offline pill copy instead of a spinner (never an error toast) — a
  // transient, refresh-scoped surface; the *persistent* offline surface is the
  // standalone pill below (Story 14.6).
  const showSpinner = refreshing || (pullDy !== null && pullDy >= PULL_REFRESH_THRESHOLD_PX);
  const pullIndicator =
    refreshing || (pullDy !== null && pullDy >= PULL_REVEAL_THRESHOLD_PX) ? (
      <div
        data-testid="pull-indicator"
        className="pointer-events-none absolute top-[calc(var(--safe-top)+var(--phone-header))] right-0 left-0 z-10 flex justify-center pt-2"
      >
        {refreshing && offline ? (
          <div
            role="status"
            data-testid="pull-offline-pill"
            className="flex items-center gap-2 rounded-full bg-held/10 px-3 py-1.5 text-held text-xs shadow-xs"
          >
            <WifiOff aria-hidden="true" className="size-4 shrink-0" />
            <span>{OFFLINE_PILL_TEXT}</span>
          </div>
        ) : showSpinner ? (
          <div
            role="status"
            aria-label="Refreshing"
            data-testid="pull-refresh-spinner"
            className="rounded-full border border-border bg-background p-1.5 shadow-xs"
          >
            <RefreshCw
              aria-hidden="true"
              className={cn("size-4 text-muted-foreground", !reducedMotion && "animate-spin")}
            />
          </div>
        ) : (
          <div
            data-testid="pull-release-search"
            className="rounded-full border border-border bg-background px-3 py-1.5 text-muted-foreground text-xs shadow-xs"
          >
            Release to search
          </div>
        )}
      </div>
    ) : null;

  // The persistent offline pill (Story 14.6, reduced tier only): the phone's
  // standing connectivity surface while every signed-in account is offline,
  // rendered from the same `useShellOffline()` source and `OFFLINE_PILL_TEXT`
  // copy as the sidebar/pull pills — one connectivity truth, no second store.
  // Single-pill precedence for this shared header slot: an active pull gesture
  // (`pullDy`) and the refresh spinner / pull-offline pill (`refreshing`) both
  // outrank it, and it outranks the "Connecting…" pill (which already requires
  // `!offline`), so at most one connectivity indicator ever shows. Clears the
  // moment connectivity returns (`offline` flips false) — never a toast; the UI
  // keeps rendering from the local mirror throughout.
  const showOfflinePill = isReducedCapability && offline && !refreshing && pullDy === null;

  // The stale-resume "Connecting…" pill (Story 14.4): a quiet transient indicator
  // under the Inbox header while a resumed sync is still answering. Hidden while
  // an ACTUAL refresh spinner is in flight (`refreshing`, which says the same
  // thing) and while genuinely offline (`offline` — "Connecting…" would be
  // dishonest when there is no connection; the offline surface owns that state,
  // Review R2). Also suppressed during an active pull gesture (`pullDy`), whose
  // band shares this exact slot — so the reconnect pill and the pull affordance
  // never overlap; a passive resume with no gesture still shows it (Review R2).
  // Clears on the sync answering or its own timeout backstop — never stuck.
  const connecting = useStaleResumePill();
  const showConnectingPill = connecting && !refreshing && !offline && pullDy === null;

  // The organisation account's line (Epic 82, UX-DR116 (4)) sits beside the
  // offline pill, as it does in the sidebar footer: this shell is what the
  // phone AND a desktop window below the sidebar breakpoint render, so without
  // it "sign in again", "blocked" and "offline" would have no surface outside
  // Settings there. Not tier-gated — it speaks for the account, not for the
  // connection — and it yields the slot to the pull gesture and the refresh
  // like the pills above it.
  const showAccountPill = useAccountStatusShown() !== null && !refreshing && pullDy === null;

  const statusBand =
    showOfflinePill || showConnectingPill || showAccountPill ? (
      <div
        data-testid="status-band"
        className="pointer-events-none absolute top-[calc(var(--safe-top)+var(--phone-header))] right-0 left-0 z-10 flex flex-col items-center gap-1 pt-2"
      >
        {showOfflinePill && (
          <div
            role="status"
            data-testid="offline-pill"
            className="flex items-center gap-2 rounded-full bg-held/10 px-3 py-1.5 text-held text-xs shadow-xs"
          >
            <WifiOff aria-hidden="true" className="size-4 shrink-0" />
            <span>{OFFLINE_PILL_TEXT}</span>
          </div>
        )}
        {showConnectingPill && (
          <div
            role="status"
            data-testid="stale-resume-pill"
            className="rounded-full bg-held/10 px-3 py-1.5 text-held text-xs shadow-xs"
          >
            Connecting…
          </div>
        )}
        {showAccountPill && <AccountStatusPill />}
      </div>
    ) : null;

  const drawerOpenZone = (
    <div
      aria-hidden="true"
      data-testid="edge-swipe-open"
      className="absolute top-[calc(var(--safe-top)+var(--phone-header))] bottom-0 left-0 z-10 w-5 touch-none"
      onPointerDown={onOpenEdgePointerDown}
      onPointerUp={onOpenEdgePointerUp}
      onPointerCancel={onOpenEdgePointerCancel}
      onLostPointerCapture={onOpenEdgePointerCancel}
    />
  );

  // The ~20px leading-edge hit zone, rendered only inside the *active* overlay
  // (level ≥ 1). Level 0's leading edge is deliberately bare — reserved for the
  // Story 13.3 drawer.
  const edgeSwipeZone = (
    <div
      aria-hidden="true"
      data-testid="edge-swipe-back"
      className="absolute inset-y-0 left-0 z-10 w-5 touch-none"
      onPointerDown={onEdgePointerDown}
      onPointerMove={onEdgePointerMove}
      onPointerUp={onEdgePointerUp}
      onPointerCancel={onEdgePointerCancel}
      onLostPointerCapture={onEdgePointerCancel}
    />
  );

  // While a drag is live, the active level tracks the finger and the level
  // directly beneath returns from -25% to 0 proportionally.
  const dragProgress = drag !== null && drag.width > 0 ? drag.dx / drag.width : null;
  const dragXFor = (l: number): number | null => (drag !== null && level === l ? drag.dx : null);
  const coveredProgressFor = (l: number): number | null =>
    dragProgress !== null && level === l + 1 ? dragProgress : null;

  if (view === "agents" || (view === "home" && !homeIsRoot)) {
    return (
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <PhoneInboxHeader
          drawerButtonRef={drawerButtonRef}
          magnifierRef={magnifierRef}
          showCompose={false}
        />
        {view === "home" ? <VIEWS.home /> : <AgentsWindow />}
        <LeadingDrawer key="navigation-drawer" />
        <CapturePhoneSheet key="capture-sheet" />
        <PhoneSearchSurface key="search-surface" />
      </div>
    );
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: Escape-pops-one-level is a stack-wide keyboard affordance (UX-DR28); the chevron button is the labeled interactive twin.
    <div
      ref={containerRef}
      onKeyDown={onKeyDown}
      className="relative flex min-h-0 min-w-0 flex-1 overflow-clip [--tablet-list:min(24rem,42%)]"
    >
      {/* Level 0 — always mounted so the Inbox scroll position survives pushes.
          On a split tablet it is the left column, beside the room levels. */}
      <StackLevel
        levelIndex={0}
        open
        covered={level > 0 && !sideBySide}
        inert={level !== 0 && !sideBySide}
        reducedMotion={reducedMotion}
        dragX={null}
        coveredProgress={sideBySide ? null : coveredProgressFor(0)}
        onFocusCapture={captureFocusFor(0)}
        className={
          split
            ? "relative min-h-0 w-[var(--tablet-list)] shrink-0 border-border border-r last:border-r-0"
            : "min-h-0 min-w-0 flex-1"
        }
      >
        {/* Level 0's leading edge opens the drawer (the edge 13.2 reserved); the
            top band pulls down to open Search (Story 13.4). */}
        {level === 0 && drawerOpenZone}
        {level === 0 && pullDownZone}
        {level === 0 && pullIndicator}
        {level === 0 && statusBand}
        <PhoneInboxHeader
          drawerButtonRef={drawerButtonRef}
          magnifierRef={magnifierRef}
          showCompose={!homeIsRoot}
        />
        {/* Under the header, which already clears the status bar; the shell
            above the stack has no safe-area padding of its own. */}
        <VerifyBanner />
        <div className={cn("flex min-h-0 min-w-0 flex-1", OFF_THE_BARS)}>
          {homeIsRoot ? <VIEWS.home /> : <ChatListPane />}
        </div>
      </StackLevel>
      {/* The split tablet's right pane before a room is chosen. */}
      {split && (
        <div className="flex min-w-0 flex-1 items-center justify-center p-6 text-muted-foreground text-sm">
          {TABLET_NO_ROOM_SENTENCE}
        </div>
      )}
      <StackLevel
        levelIndex={1}
        open={selected !== null}
        covered={level > 1}
        inert={level !== 1}
        reducedMotion={reducedMotion}
        dragX={dragXFor(1)}
        coveredProgress={coveredProgressFor(1)}
        onFocusCapture={captureFocusFor(1)}
        className={split ? ROOM_PANE_SPLIT : "absolute inset-0 z-10"}
      >
        {level === 1 && edgeSwipeZone}
        <PhoneHeader level={1} onBack={onBack} backRef={back1Ref} />
        <div className="flex min-h-0 min-w-0 flex-1">
          <ConversationPane
            detailOpen={detailOpen}
            onToggleDetail={toggleDetail}
            showHeader={false}
          />
        </div>
      </StackLevel>
      <StackLevel
        levelIndex={2}
        open={selected !== null && detailOpen}
        covered={false}
        inert={level !== 2}
        reducedMotion={reducedMotion}
        dragX={dragXFor(2)}
        coveredProgress={null}
        onFocusCapture={captureFocusFor(2)}
        className={split ? `${ROOM_PANE_SPLIT} z-20` : "absolute inset-0 z-20"}
      >
        {level === 2 && edgeSwipeZone}
        <PhoneHeader level={2} onBack={onBack} backRef={back2Ref} />
        <div className={cn("flex min-h-0 min-w-0 flex-1", OFF_THE_BARS)}>
          <DetailPanel />
        </div>
      </StackLevel>
      {/* Story 62.2 / 66.1 — the view levels, occupying levels 1 and 2 only
          while no room is selected (the room levels above are closed then, so
          the two families never share a level). Notes is the list, then the
          note (66.4); Sessions is
          the zone's sessions, then one session's board (98.2); Approvals,
          Bridges, Sync, Files and Settings are the same panes the desktop
          renders, under one bar back to the root. A new surface is one more
          `PhoneSurface` member, one arm in `phoneSurfaceFor`, and one branch
          here — plus a `pushedSurface` case if it pushes a level 2. */}
      <StackLevel
        levelIndex={1}
        open={surfaceOpen}
        covered={level > 1 && !pageOverMap}
        inert={level !== 1}
        reducedMotion={reducedMotion}
        dragX={dragXFor(1)}
        coveredProgress={coveredProgressFor(1)}
        onFocusCapture={captureFocusFor(1)}
        className="absolute inset-0 z-10"
      >
        {level === 1 && !keeperbookPageOpen && edgeSwipeZone}
        {shownSurface === "notes" ? (
          <NotesPhoneList onBack={onBack} backRef={surfaceBack1Ref} onOpen={pushNotes} />
        ) : shownSurface !== null ? (
          <>
            {shownSurface !== "keeperbook" && !wideMap && (
              <PhoneBackBar
                backLabel={
                  settingsCategoryOpen ? SETTINGS_PHONE_BACK_TO_LIST : `Back to ${rootTitle}`
                }
                backTitle={settingsCategoryOpen ? SETTINGS_BACK_LABEL : rootTitle}
                onBack={onBack}
                backRef={surfaceBack1Ref}
              >
                {tablet && shownSurface === "river" && (
                  <div ref={setMapBarSlot} className="ml-auto flex shrink-0" />
                )}
              </PhoneBackBar>
            )}
            <div
              className={cn(
                "flex min-h-0 min-w-0 flex-1",
                // Keeperbook's paper goes on under them; it keeps its own things off.
                shownSurface !== "keeperbook" && OFF_THE_BARS,
              )}
            >
              {shownSurface === "settings" ? (
                <SettingsPane
                  owner={{
                    category: settingsCategory,
                    onCategoryChange: setSettingsCategory,
                    backRef: surfaceBack1Ref,
                  }}
                />
              ) : shownSurface === "approval" ? (
                <ApprovalPane />
              ) : shownSurface === "bridges" ? (
                <BridgesPane />
              ) : shownSurface === "sync" ? (
                <DrivesSyncPane />
              ) : shownSurface === "files" ? (
                <FilesPhonePane />
              ) : shownSurface === "keeperbook" ? (
                <VIEWS.keeperbook />
              ) : shownSurface === "river" ? (
                <div
                  className={cn(
                    "flex min-h-0 min-w-0 flex-1",
                    wideMap && "pt-[var(--safe-top)]",
                    // Under a page nothing of it is drawn: the frames are the ink's.
                    pageOverMap && "invisible",
                  )}
                >
                  <VIEWS.journey />
                </div>
              ) : (
                // Exhaustive: a `PhoneSurface` member with no pane here is a
                // type error, not a blank level.
                (shownSurface satisfies never)
              )}
            </div>
          </>
        ) : null}
      </StackLevel>
      <StackLevel
        levelIndex={2}
        open={pushedLevelOpen}
        covered={false}
        inert={level !== 2}
        // No slide for paper: Android draws the wet ink where the paper is on the screen, which has to be so at once.
        reducedMotion={reducedMotion || shownPushed === "keeperbook"}
        dragX={dragXFor(2)}
        coveredProgress={null}
        onFocusCapture={captureFocusFor(2)}
        className="absolute inset-0 z-20"
      >
        {level === 2 && !pageOverMap && edgeSwipeZone}
        {/* Held across the exit exactly as level 1 holds `shownSurface`: the
            level keeps drawing the pane that is leaving. */}
        {shownPushed === "notes" ? (
          <NotesPhoneNote onBack={onBack} backRef={surfaceBack2Ref} />
        ) : shownPushed === "keeperbook" ? (
          <div ref={focused} tabIndex={-1} className="flex min-h-0 min-w-0 flex-1 outline-none">
            <VIEWS.keeperbook />
          </div>
        ) : null}
      </StackLevel>
      {/* The always-mounted leading nav drawer (Story 13.3); a portalled Sheet,
          so it renders outside the stack's transform layers. */}
      <LeadingDrawer key="navigation-drawer" />
      {/* The always-mounted quick-capture sheet (Story 66.4, AD-200): the
          phone's twin of the desktop's capture window, a portalled Sheet
          opened by the Inbox header, the Notes level, the palette and ⌘⌥K
          through one store. */}
      <CapturePhoneSheet key="capture-sheet" />
      {/* The always-mounted merged full-screen Search surface (Story 13.4); a
          portalled Dialog, store-driven, so it renders outside the transform
          layers and never mounts on the desktop tier (this shell is phone-only). */}
      <PhoneSearchSurface key="search-surface" />
    </div>
  );
}
