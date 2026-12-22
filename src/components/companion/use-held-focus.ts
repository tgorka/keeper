/**
 * A press that takes its own control away (Disconnect, Stop saving, the yes) leaves the focus nowhere,
 * and the next key goes to the page. This gives it back: to the control once it can be used again,
 * else to `instead`, so a person on the keyboard, or hearing the screen, goes on where they were.
 */
import { type FocusEvent, useLayoutEffect, useRef } from "react";

export function useHeldFocus(busy: boolean, instead: () => HTMLElement | null) {
  const held = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const had = held.current;
    if (had === null || busy) return;
    const { activeElement } = document;
    if (activeElement !== null && activeElement !== document.body) return;
    (had.isConnected && !had.matches(":disabled") ? had : instead())?.focus();
  });
  return {
    onFocus: (event: FocusEvent<HTMLElement>) => {
      held.current = event.target;
    },
    // A control taken from the page says no blur; one that is only off for a moment is waited for.
    onBlur: (event: FocusEvent<HTMLElement>) => {
      if (!event.target.matches(":disabled")) held.current = null;
    },
  };
}
