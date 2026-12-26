/**
 * A dialog that a key opens has no trigger, and Radix gives the focus back to a trigger alone: closed, it
 * would leave the keyboard on nothing. This gives it back to what had it when the dialog opened, unless
 * what was chosen in it leads elsewhere.
 */
import { useCallback, useLayoutEffect, useRef } from "react";
import { refocusOnceReleased } from "@/lib/stores/companion-inside";

/** What had the focus before the first of the dialogs that led to one another: the palette opens others. */
let origin: HTMLElement | null = null;

export function useReturnFocus(isOpen: boolean) {
  const from = useRef<HTMLElement | null>(null);
  const leads = useRef(false);

  useLayoutEffect(() => {
    if (!isOpen) return;
    leads.current = false;
    const { activeElement: active } = document;
    // Opened again before the last one is gone, or by another one, the focus is still in that one.
    if (!active?.closest('[data-slot="dialog-content"]')) {
      origin = active instanceof HTMLElement && active !== document.body ? active : null;
    }
    from.current = origin;
  }, [isOpen]);

  return {
    onCloseAutoFocus: useCallback((event: Event) => {
      const to = from.current;
      from.current = null;
      if (leads.current) return;
      origin = null;
      if (!to?.isConnected) return;
      event.preventDefault();
      refocusOnceReleased(to);
    }, []),
    /** What was chosen takes the person elsewhere: the focus is that place's. */
    leadsElsewhere: useCallback(() => {
      leads.current = true;
    }, []),
  };
}
