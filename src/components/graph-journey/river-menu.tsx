/**
 * Riverlight right-click context menu (0.14.2 E04-REQ-08): lightweight, keyboard-navigable,
 * viewport-clamped menu used across every River Journey surface (stones, leaf rows, search hits,
 * breadcrumbs, map canvas, and standalone file windows). Preserves native browser/OS menus on
 * editable fields and when text is selected.
 */
import { Check } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { RiverMenuState } from "./context-menu";

export interface RiverContextMenuProps {
  menu: RiverMenuState | null;
  onClose(): void;
}

export function RiverContextMenu({ menu, onClose }: RiverContextMenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);

  useLayoutEffect(() => {
    if (menu === null) {
      setPos(null);
      return;
    }
    const el = ref.current;
    const pad = 8;
    const width = el?.offsetWidth || 220;
    const height = el?.offsetHeight || 200;
    const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
    const vh = typeof window !== "undefined" ? window.innerHeight : 800;
    const left = Math.max(pad, Math.min(menu.x, vw - width - pad));
    const top = Math.max(pad, Math.min(menu.y, vh - height - pad));
    setPos({ left, top });
  }, [menu]);

  useEffect(() => {
    if (menu === null) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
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
    const onBlur = () => onCloseRef.current();

    window.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("blur", onBlur);
    };
  }, [menu]);

  if (menu === null) return null;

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
      }}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {menu.entries.map((entry) =>
        entry.kind === "separator" ? (
          <hr key={entry.id} className="journey-context-sep" />
        ) : (
          <button
            key={entry.id}
            type="button"
            {...(entry.checked === undefined
              ? { role: "menuitem" }
              : { role: "menuitemcheckbox", "aria-checked": entry.checked })}
            disabled={entry.disabled}
            className="journey-context-item"
            onClick={(event) => {
              event.stopPropagation();
              onClose();
              entry.onSelect();
            }}
          >
            {entry.icon !== undefined && (
              <span className="journey-context-icon" aria-hidden>
                {entry.icon}
              </span>
            )}
            <span className="journey-context-label">{entry.label}</span>
            {entry.shortcut !== undefined && (
              <span className="journey-context-shortcut">{entry.shortcut}</span>
            )}
            {entry.checked === true && (
              <Check className="journey-context-check size-3.5" aria-hidden />
            )}
          </button>
        ),
      )}
    </div>
  );
}
