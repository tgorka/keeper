/**
 * In-app file workspace covering the river map (epic-open-and-read, stories 1.3 & 1.5, CV/AD-8;
 * C1-REQ-16, C1-REQ-19).
 *
 * Designed around a generic right-hand `aside` slot so story 1.5 docks a companion conversation
 * here and story 6.7 can dock a room in the exact same place without changing the layout mechanics:
 * - mouse and keyboard resizing with per-device width memory;
 * - one-key fold / unfold (`⌘\` / `Alt \`, verified free in keeper's shortcut registry) with
 *   per-device folded memory;
 * - narrow-window switcher (< 900 px) that shows one of the two while keeping both mounted so
 *   neither loses scroll position, edits, selection, or chat draft;
 * - quiet one-line notice when no companion is connected so nothing opens by itself.
 */
import "./file-workspace.css";
import { PanelRightClose, PanelRightOpen } from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { underDialog } from "@/lib/chord";
import { usePlatformStore } from "@/lib/stores/platform";
import { cn } from "@/lib/utils";
import {
  clampAsideWidth,
  DEFAULT_ASIDE_WIDTH,
  isWorkspaceFoldShortcut,
  KEYBOARD_RESIZE_LARGE_STEP,
  KEYBOARD_RESIZE_STEP,
  MIN_ASIDE_WIDTH,
  maxAsideWidthFor,
  NARROW_BREAKPOINT_PX,
  readWorkspaceFolded,
  readWorkspaceWidth,
  workspaceFoldAriaKeyShortcuts,
  workspaceFoldShortcutLabel,
  writeWorkspaceFolded,
  writeWorkspaceWidth,
} from "./workspace-prefs";

export interface FileWorkspaceProps {
  /** Accessible name for the workspace region (typically the open file's title). */
  label: string;
  /** Short label for the primary file pane in the narrow-window switcher (defaults to "File"). */
  mainLabel?: string;
  /** Primary file surface (e.g. `LeafViewer` in embedded mode). */
  children: ReactNode;
  /**
   * Optional docked panel at the right of the file (story 1.5: the file's conversation;
   * story 6.7: a room). When omitted or null, the file surface spans the full workspace width.
   */
  aside?: ReactNode;
  /** Accessible name for the docked panel (defaults to "Conversation"). */
  asideLabel?: string;
  /** Short label for the docked panel toggle and narrow-window switcher (defaults to "Chat"). */
  asideShortLabel?: string;
  /** Optional header element placed beside the fold button at the top of the docked aside. */
  asideHeader?: ReactNode;
  /**
   * One quiet line rendered below the file when no companion is available (`aside == null`).
   * Nothing opens by itself in that state.
   */
  asideQuiet?: ReactNode;
  /** Device-local storage key for remembering width and folded state. */
  persistKey?: string;
  /**
   * Incrementing counter that unfolds the aside (or switches to it on narrow windows), e.g. when
   * passage comments are handed over into the docked chat.
   */
  revealAsideSeq?: number;
  /**
   * When true, the main file pane is unmounted and the docked aside stays open at full width
   * without remounting (story 6.7: when the right to the file ends, the file closes and the room stays).
   */
  mainClosed?: boolean;
  /**
   * The docked panel is out of sight and out of reach, with its bar, its key and its splitter, and keeps
   * what it holds: the file stands where another conversation is beside it (D-115).
   */
  asideAway?: boolean;
  /** Optional status banner rendered above the aside when `mainClosed` is true. */
  mainClosedNotice?: ReactNode;
  /** Additional classes for the outer workspace container. */
  className?: string;
}

function measureIsNarrow(containerWidth: number): boolean {
  if (containerWidth > 0) return containerWidth < NARROW_BREAKPOINT_PX;
  if (typeof window !== "undefined" && window.innerWidth > 0) {
    return window.innerWidth < NARROW_BREAKPOINT_PX;
  }
  return false;
}

export function FileWorkspace({
  label,
  mainLabel = "File",
  children,
  aside,
  asideLabel = "Conversation",
  asideShortLabel = "Chat",
  asideHeader,
  asideQuiet,
  persistKey = "file-workspace",
  revealAsideSeq = 0,
  mainClosed = false,
  mainClosedNotice,
  asideAway = false,
  className,
}: FileWorkspaceProps) {
  const rootRef = useRef<HTMLElement | null>(null);
  const linux = usePlatformStore((state) => state.desktop?.chord === "linux");
  const shortcutLabel = workspaceFoldShortcutLabel(linux);
  const ariaKeyShortcuts = workspaceFoldAriaKeyShortcuts(linux);

  const [containerWidth, setContainerWidth] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerWidth : 1280,
  );
  const [asideWidth, setAsideWidth] = useState<number>(() => readWorkspaceWidth(persistKey));
  const [folded, setFolded] = useState<boolean>(() => readWorkspaceFolded(persistKey));
  const [narrowPane, setNarrowPane] = useState<"main" | "aside">("main");
  const [dragging, setDragging] = useState(false);

  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null);
  const asideWidthRef = useRef(asideWidth);
  asideWidthRef.current = asideWidth;
  const containerWidthRef = useRef(containerWidth);
  containerWidthRef.current = containerWidth;
  const lastRevealRef = useRef(revealAsideSeq);

  const hasAside = aside != null && !asideAway;
  const isNarrow = measureIsNarrow(containerWidth);
  const maxWidth = maxAsideWidthFor(containerWidth);
  const effectiveWidth = clampAsideWidth(asideWidth, containerWidth);

  // Track workspace width via ResizeObserver and window resize for responsive narrow switching.
  useEffect(() => {
    const syncWindowWidth = () => {
      const rectWidth = rootRef.current?.getBoundingClientRect().width ?? 0;
      const winWidth = typeof window !== "undefined" ? window.innerWidth : 0;
      if (rectWidth > 0 && winWidth > 0) {
        setContainerWidth(Math.min(rectWidth, winWidth));
      } else if (rectWidth > 0) {
        setContainerWidth(rectWidth);
      } else if (winWidth > 0) {
        setContainerWidth(winWidth);
      }
    };
    syncWindowWidth();
    window.addEventListener("resize", syncWindowWidth);
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && rootRef.current !== null) {
      observer = new ResizeObserver((entries) => {
        const next = entries[0]?.contentRect.width ?? 0;
        if (next > 0) setContainerWidth(next);
      });
      observer.observe(rootRef.current);
    }
    return () => {
      window.removeEventListener("resize", syncWindowWidth);
      observer?.disconnect();
    };
  }, []);

  const commitWidth = useCallback(
    (next: number) => {
      const clamped = clampAsideWidth(next, containerWidthRef.current);
      setAsideWidth(clamped);
      writeWorkspaceWidth(persistKey, clamped);
    },
    [persistKey],
  );

  const toggleFold = useCallback(() => {
    setFolded((prev) => {
      const next = !prev;
      writeWorkspaceFolded(persistKey, next);
      return next;
    });
  }, [persistKey]);

  // External reveal request (e.g. comments handed over into the docked chat).
  useEffect(() => {
    if (revealAsideSeq === lastRevealRef.current) return;
    lastRevealRef.current = revealAsideSeq;
    if (!hasAside) return;
    setFolded(false);
    writeWorkspaceFolded(persistKey, false);
    setNarrowPane("aside");
  }, [revealAsideSeq, hasAside, persistKey]);

  // Global fold/unfold shortcut while the workspace is mounted with a docked aside.
  useEffect(() => {
    if (!hasAside) return;
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || !isWorkspaceFoldShortcut(event) || underDialog()) return;
      if (rootRef.current?.closest("[inert]") != null) return;
      const hasLiveMapTalk = Array.from(
        document.querySelectorAll(".journey-ask, .journey-talk"),
      ).some((el) => el.closest('[inert], [aria-hidden="true"], [hidden]') === null);
      if (
        hasLiveMapTalk &&
        !(event.target instanceof Node && rootRef.current?.contains(event.target))
      ) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (measureIsNarrow(containerWidthRef.current)) {
        setNarrowPane((prev) => (prev === "main" ? "aside" : "main"));
      } else {
        toggleFold();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [hasAside, toggleFold]);

  // Pointer & mouse drag resizing for the right-hand docked aside.
  useEffect(() => {
    if (!dragging) return;
    const onMove = (clientX: number) => {
      const drag = dragRef.current;
      if (drag === null) return;
      const delta = drag.startX - clientX;
      commitWidth(drag.startWidth + delta);
    };
    const onPointerMove = (event: globalThis.PointerEvent) => onMove(event.clientX);
    const onMouseMove = (event: globalThis.MouseEvent) => onMove(event.clientX);
    const onEnd = () => {
      dragRef.current = null;
      setDragging(false);
    };
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
    window.addEventListener("mousemove", onMouseMove);
    window.addEventListener("mouseup", onEnd);
    return () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", onEnd);
    };
  }, [dragging, commitWidth]);

  const startDrag = (clientX: number) => {
    dragRef.current = { startX: clientX, startWidth: asideWidthRef.current };
    setDragging(true);
  };

  const onSplitterPointerDown = (event: ReactPointerEvent<HTMLHRElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture?.(event.pointerId);
    startDrag(event.clientX);
  };

  const onSplitterMouseDown = (event: ReactMouseEvent<HTMLHRElement>) => {
    if (event.button !== 0 || dragRef.current !== null) return;
    event.preventDefault();
    startDrag(event.clientX);
  };

  const onSplitterKeyDown = (event: KeyboardEvent<HTMLHRElement>) => {
    const step = event.shiftKey ? KEYBOARD_RESIZE_LARGE_STEP : KEYBOARD_RESIZE_STEP;
    switch (event.key) {
      case "ArrowLeft":
        event.preventDefault();
        commitWidth(effectiveWidth + step);
        break;
      case "ArrowRight":
        event.preventDefault();
        commitWidth(effectiveWidth - step);
        break;
      case "Home":
        event.preventDefault();
        commitWidth(MIN_ASIDE_WIDTH);
        break;
      case "End":
        event.preventDefault();
        commitWidth(maxWidth);
        break;
      case "Enter":
      case "0":
        event.preventDefault();
        commitWidth(DEFAULT_ASIDE_WIDTH);
        break;
      default:
        break;
    }
  };

  const showMain = !mainClosed && (!isNarrow || !hasAside || narrowPane === "main");
  const showAside = hasAside && (mainClosed || (isNarrow ? narrowPane === "aside" : !folded));
  const showFoldRail = !mainClosed && hasAside && !isNarrow && folded;

  return (
    <section
      ref={rootRef}
      aria-label={label}
      className={cn("journey-file-workspace", className)}
      data-testid="file-workspace"
      data-slot="file-workspace"
      data-layout={isNarrow ? "narrow" : "wide"}
      data-has-aside={hasAside ? "" : undefined}
      data-aside-folded={hasAside && !isNarrow && !mainClosed && folded ? "true" : "false"}
    >
      {mainClosed && mainClosedNotice != null && mainClosedNotice}
      {!mainClosed && hasAside && isNarrow && (
        <div
          className="journey-file-workspace-narrow-bar"
          role="tablist"
          aria-label="Workspace view"
          data-slot="file-workspace-narrow-bar"
        >
          <button
            type="button"
            role="tab"
            aria-selected={narrowPane === "main"}
            className="journey-file-workspace-narrow-tab"
            onClick={() => setNarrowPane("main")}
          >
            {mainLabel}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={narrowPane === "aside"}
            aria-keyshortcuts={ariaKeyShortcuts}
            className="journey-file-workspace-narrow-tab"
            onClick={() => setNarrowPane("aside")}
          >
            <span>{asideShortLabel}</span>
            <kbd className="journey-file-workspace-kbd">{shortcutLabel}</kbd>
          </button>
        </div>
      )}

      <div className="journey-file-workspace-body">
        {!mainClosed && (
          <div
            className={cn(
              "journey-file-workspace-main",
              !showMain && "journey-file-workspace-hidden",
            )}
            data-slot="file-workspace-main"
            aria-hidden={!showMain || undefined}
          >
            {children}
          </div>
        )}

        {!mainClosed && hasAside && !isNarrow && !folded && (
          <hr
            tabIndex={0}
            aria-orientation="vertical"
            aria-label={`Resize ${asideLabel} panel`}
            aria-valuenow={effectiveWidth}
            aria-valuemin={MIN_ASIDE_WIDTH}
            aria-valuemax={maxWidth}
            data-slot="file-workspace-splitter"
            data-dragging={dragging ? "true" : "false"}
            className="journey-file-workspace-splitter"
            onPointerDown={onSplitterPointerDown}
            onMouseDown={onSplitterMouseDown}
            onDoubleClick={() => commitWidth(DEFAULT_ASIDE_WIDTH)}
            onKeyDown={onSplitterKeyDown}
          />
        )}

        {/* Away, it stays the same element: a room's draft is in it. */}
        {aside != null && (
          <div
            className={cn(
              "journey-file-workspace-aside",
              (isNarrow || mainClosed) && "journey-file-workspace-aside-narrow",
              !showAside && "journey-file-workspace-hidden",
            )}
            style={isNarrow || mainClosed ? undefined : { width: `${effectiveWidth}px` }}
            data-slot="file-workspace-aside"
            aria-hidden={!showAside || undefined}
            inert={asideAway}
          >
            {!isNarrow && !mainClosed && (
              <div className="journey-file-workspace-aside-bar">
                <div className="min-w-0 flex-1">{asideHeader}</div>
                <button
                  type="button"
                  className="journey-file-workspace-fold-btn"
                  aria-label={`Fold ${asideLabel}`}
                  aria-keyshortcuts={ariaKeyShortcuts}
                  title={`Fold ${asideLabel} (${shortcutLabel})`}
                  onClick={toggleFold}
                  data-testid="file-workspace-fold"
                >
                  <kbd className="journey-file-workspace-kbd">{shortcutLabel}</kbd>
                  <PanelRightClose className="size-3.5" aria-hidden />
                </button>
              </div>
            )}
            {(isNarrow || mainClosed) && asideHeader != null && (
              <div className="journey-file-workspace-aside-bar">
                <div className="min-w-0 flex-1">{asideHeader}</div>
              </div>
            )}
            <div className="journey-file-workspace-aside-content">{aside}</div>
          </div>
        )}

        {showFoldRail && (
          <div className="journey-file-workspace-fold-rail" data-slot="file-workspace-fold-rail">
            <button
              type="button"
              className="journey-file-workspace-rail-btn"
              aria-label={`Show ${asideLabel}`}
              aria-keyshortcuts={ariaKeyShortcuts}
              title={`Show ${asideLabel} (${shortcutLabel})`}
              onClick={toggleFold}
              data-testid="file-workspace-unfold"
            >
              <PanelRightOpen className="size-4" aria-hidden />
              <kbd className="journey-file-workspace-kbd">{shortcutLabel}</kbd>
              <span className="journey-file-workspace-rail-label">{asideShortLabel}</span>
            </button>
          </div>
        )}
      </div>

      {!hasAside && !asideAway && asideQuiet != null && (
        <div className="journey-file-workspace-quiet" data-slot="file-workspace-quiet" role="note">
          {asideQuiet}
        </div>
      )}
    </section>
  );
}
