/**
 * A dialog that a key opens has no trigger, and Radix gives the focus back to a trigger alone: closed, it
 * would leave the keyboard on nothing. This gives it back to what had it when the dialog opened, unless
 * what was chosen in it leads elsewhere.
 */
import { useCallback, useLayoutEffect, useRef } from "react";

export function useReturnFocus(isOpen: boolean) {
  const from = useRef<HTMLElement | null>(null);
  const leads = useRef(false);

  useLayoutEffect(() => {
    if (!isOpen) return;
    leads.current = false;
    const { activeElement: active } = document;
    // Opened again before the last one is gone, the focus is still in that one, and what it came from stands.
    if (active?.closest('[data-slot="dialog-content"]')) return;
    from.current = active instanceof HTMLElement && active !== document.body ? active : null;
  }, [isOpen]);

  return {
    onCloseAutoFocus: useCallback((event: Event) => {
      const to = from.current;
      from.current = null;
      if (leads.current || !to?.isConnected) return;
      event.preventDefault();
      to.focus({ preventScroll: true });
    }, []),
    /** What was chosen takes the person elsewhere: the focus is that place's. */
    leadsElsewhere: useCallback(() => {
      leads.current = true;
    }, []),
  };
}
