import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";

/** A finger's click comes a moment after it is lifted; without one the press is over by then. */
const CLICK_WITHIN_MS = 120;

const Pressing = createContext(false);
export const PressingProvider = Pressing.Provider;
/** Somebody holds a button of the page's window down. */
export const usePressing = (): boolean => useContext(Pressing);

/**
 * Whether a button is held down. What others do changes names, notices and rows at any moment; a button that
 * moves between the press and the lift takes no click, so what carries buttons holds still for that long.
 */
export function usePress(): { readonly pressing: boolean; onDown(target: EventTarget): void } {
  const [pressing, setPressing] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const onDown = useCallback((target: EventTarget) => {
    if (!(target instanceof Element) || target.closest("[data-keeperbook-chrome]") === null) return;
    clearTimeout(timer.current);
    setPressing(true);
  }, []);
  useEffect(() => {
    if (!pressing) return;
    const end = (after: number) => {
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setPressing(false), after);
    };
    const lifted = () => end(CLICK_WITHIN_MS);
    const over = () => end(0);
    window.addEventListener("pointerup", lifted, true);
    window.addEventListener("pointercancel", over, true);
    window.addEventListener("click", over, true);
    window.addEventListener("blur", over);
    return () => {
      window.removeEventListener("pointerup", lifted, true);
      window.removeEventListener("pointercancel", over, true);
      window.removeEventListener("click", over, true);
      window.removeEventListener("blur", over);
    };
  }, [pressing]);
  useEffect(() => () => clearTimeout(timer.current), []);
  return { pressing, onDown };
}

/** `value` as it was when the button was pressed, for as long as it is. */
export function useSteady<T>(value: T, pressing: boolean): T {
  const shown = useRef(value);
  if (!pressing) shown.current = value;
  return shown.current;
}
