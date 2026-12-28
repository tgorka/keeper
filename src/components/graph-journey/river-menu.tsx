/**
 * Riverlight right-click context menu (0.14.2 E04-REQ-08): lightweight, keyboard-navigable,
 * viewport-clamped menu used across every River Journey surface (stones, leaf rows, search hits,
 * breadcrumbs, map canvas, and standalone file windows). Preserves native browser/OS menus on
 * editable fields and when text is selected.
 */
import { Check } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import { offTheBars } from "@/lib/safe-area";
import type { RiverMenuEntry, RiverMenuState } from "./context-menu";

const logLater = logFailure("journey.menu");
/** What an entry that comes later is once it was asked, by its id. */
type Came = Readonly<Record<string, RiverMenuEntry[]>>;
const NONE: Came = {};
/** The room kept for an entry that comes later: its line above it, and a reason under it. */
const LATER = 96;
const PAD = 8;
/** Where a menu `height` high stands when it is asked for at `y`: all of it in the window and off the system's bars. */
const topFor = (y: number, height: number) => {
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const { top, bottom } = offTheBars(PAD);
  return Math.max(top, Math.min(y, vh - height - bottom));
};

/** Whether another part of keeper draws in it, whose rows unfold. */
const unfolds = ({ entries }: RiverMenuState) => entries.some(({ kind }) => kind === "part");

export interface RiverContextMenuProps {
  menu: RiverMenuState | null;
  onClose(): void;
}

export function RiverContextMenu({ menu, onClose }: RiverContextMenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const heldKeyRef = useRef<string | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const [came, setCame] = useState(NONE);
  /** What an entry is called by now, by its id. */
  const [named, setNamed] = useState<Readonly<Record<string, string>>>({});
  /** The switches turned while it is open, by their id. */
  const [turned, setTurned] = useState<Readonly<Record<string, boolean>>>({});
  const id = useId();

  useLayoutEffect(() => {
    if (menu === null) {
      setPos(null);
      return;
    }
    const el = ref.current;
    const width = el?.offsetWidth || 220;
    // What comes later has its room from the start, so that nothing moves under the pointer.
    const later = menu.entries.some((entry) => entry.kind === "later") ? LATER : 0;
    const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
    const left = Math.max(PAD, Math.min(menu.end ? menu.x - width : menu.x, vw - width - PAD));
    // One that unfolds hangs from its button and scrolls: over the button it would hear the second press of two.
    const top =
      menu.trigger !== undefined && unfolds(menu)
        ? menu.y
        : topFor(menu.y, (el?.offsetHeight || 200) + later);
    setPos({ left, top });
  }, [menu]);
  useLayoutEffect(() => {
    if (came === NONE) return;
    // Longer than its room: then only as far up as it has to go.
    setPos((at) => at && { ...at, top: topFor(at.top, ref.current?.offsetHeight ?? 0) });
  }, [came]);

  useEffect(() => {
    let open = true;
    setCame(NONE);
    setNamed({});
    setTurned({});
    for (const entry of menu?.entries ?? []) {
      if (entry.kind === "item") {
        entry.renamed?.().then((label) => {
          if (open && label !== null) setNamed((before) => ({ ...before, [entry.id]: label }));
        }, logLater);
      }
      if (entry.kind !== "later") continue;
      entry.load().then((entries) => {
        if (open) setCame((before) => ({ ...before, [entry.id]: entries }));
      }, logLater);
    }
    return () => {
      open = false;
    };
  }, [menu]);

  useEffect(() => {
    if (menu === null) return;
    heldKeyRef.current = null;
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    // Run again while it stands, the focus is in the menu by then, and what is in it goes with it.
    const opener = ref.current?.contains(active) ? openerRef.current : active;
    openerRef.current = opener;
    const first = ref.current?.querySelector<HTMLButtonElement>(
      'button[role^="menuitem"]:not(:disabled)',
    );
    first?.focus();

    const close = () => {
      onCloseRef.current();
      opener?.focus();
    };

    const onPointerDown = (event: MouseEvent) => {
      if (menu.trigger?.contains(event.target as Node)) return;
      if (ref.current !== null && !ref.current.contains(event.target as Node)) {
        onCloseRef.current();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        !event.repeat &&
        (event.key === "Enter" || event.key === " ") &&
        (ref.current?.contains(event.target as Node) ||
          ref.current?.contains(document.activeElement))
      ) {
        heldKeyRef.current = event.key;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
        return;
      }
      if (event.key === "Tab") {
        onCloseRef.current();
        return;
      }
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      const items = [
        ...(ref.current?.querySelectorAll<HTMLButtonElement>(
          'button[role^="menuitem"]:not(:disabled)',
        ) ?? []),
      ];
      if (items.length === 0) return;
      event.preventDefault();
      const idx = items.indexOf(document.activeElement as HTMLButtonElement);
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const next = idx < 0 ? 0 : (idx + delta + items.length) % items.length;
      items[next]?.focus();
    };
    const onKeyUp = (event: KeyboardEvent) => {
      const held = heldKeyRef.current;
      if (
        held !== null &&
        (event.key === held ||
          (held === " " && event.code === "Space") ||
          (held === "Enter" && (event.code === "Enter" || event.code === "NumpadEnter")))
      ) {
        heldKeyRef.current = null;
      }
    };
    const onBlur = () => {
      heldKeyRef.current = null;
      onCloseRef.current();
    };

    window.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", onBlur);
    return () => {
      heldKeyRef.current = null;
      window.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", onBlur);
    };
  }, [menu]);

  if (menu === null) return null;
  const leave = (then: () => void) => {
    onCloseRef.current();
    openerRef.current?.focus({ preventScroll: true });
    then();
  };
  // What unfolds in it grows down to the window's edge and scrolls there: nothing above it moves.
  const grows = pos !== null && unfolds(menu);

  return (
    <div
      ref={ref}
      role="menu"
      aria-label={menu.label}
      data-testid="journey-context-menu"
      className="journey-context-menu"
      style={{
        left: `${pos?.left ?? menu.x}px`,
        top: `${pos?.top ?? menu.y}px`,
        ...(grows
          ? { maxHeight: `calc(100dvh - ${pos.top + PAD}px - var(--safe-bottom, 0px))` }
          : {}),
      }}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {menu.entries
        .flatMap((entry) => (entry.kind === "later" ? (came[entry.id] ?? []) : entry))
        .map((entry) =>
          entry.kind === "separator" ? (
            <hr key={entry.id} className="journey-context-sep" />
          ) : entry.kind === "part" ? (
            <entry.Part key={entry.id} leave={leave} />
          ) : entry.kind === "later" || entry.kind === "awaited" ? null : (
            <button
              key={entry.id}
              type="button"
              {...(entry.checked === undefined
                ? { role: "menuitem" }
                : {
                    role: "menuitemcheckbox",
                    "aria-checked": turned[entry.id] ?? entry.checked,
                  })}
              disabled={entry.disabled}
              {...(entry.why === undefined
                ? {}
                : {
                    "aria-disabled": true,
                    "aria-label": named[entry.id] ?? entry.label,
                    "aria-describedby": `${id}-${entry.id}`,
                  })}
              {...(entry.hint === undefined
                ? {}
                : { "aria-label": entry.label, "aria-describedby": `${id}-${entry.id}-hint` })}
              aria-keyshortcuts={entry.keyShortcuts}
              title={entry.title}
              className="journey-context-item"
              onClick={(event) => {
                event.stopPropagation();
                if (entry.why !== undefined) return;
                const activationKey = event.detail === 0 ? heldKeyRef.current : null;
                if (entry.stays) {
                  const on = turned[entry.id] ?? entry.checked === true;
                  setTurned((before) => ({ ...before, [entry.id]: !on }));
                } else onClose();
                entry.onSelect({
                  keyboard: event.detail === 0,
                  ...(activationKey !== null ? { activationKey } : {}),
                });
              }}
            >
              {entry.icon !== undefined && (
                <span className="journey-context-icon" aria-hidden>
                  {entry.icon}
                </span>
              )}
              <span className="journey-context-label">
                {named[entry.id] ?? entry.label}
                {entry.why !== undefined && (
                  <span id={`${id}-${entry.id}`} className="journey-context-why">
                    {entry.why}
                  </span>
                )}
                {entry.hint !== undefined && (
                  <span id={`${id}-${entry.id}-hint`} className="journey-context-why">
                    {entry.hint}
                  </span>
                )}
              </span>
              {entry.end !== undefined && <span className="journey-context-end">{entry.end}</span>}
              {entry.shortcut !== undefined && (
                <span
                  className="journey-context-shortcut"
                  aria-hidden={entry.keyShortcuts !== undefined ? true : undefined}
                >
                  {entry.shortcut}
                </span>
              )}
              {(turned[entry.id] ?? entry.checked) === true && (
                <Check className="journey-context-check size-3.5" aria-hidden />
              )}
            </button>
          ),
        )}
    </div>
  );
}
