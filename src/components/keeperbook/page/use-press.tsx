import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

/** A finger's click comes a moment after it is lifted; without one the press is over by then. */
const CLICK_WITHIN_MS = 120;

const Pressing = createContext(false);
export const PressingProvider = Pressing.Provider;
/** Somebody holds a button of the page's window down. For what is only moved, never for what is said. */
export const usePressing = (): boolean => useContext(Pressing);

interface Held {
  readonly button: HTMLElement;
  readonly at: DOMRect;
  dx: number;
  dy: number;
}

/**
 * Keeps the button that is held down under the finger. What others do changes names, notices and rows at any moment, and a
 * button that moves between the press and the lift takes no click. Everything around it changes at once: only the
 * place of this one button is held, so that nothing the page has to say waits for a finger.
 */
export function usePress(): {
  readonly pressed: HTMLElement | null;
  onDown(target: EventTarget): void;
} {
  const [pressed, setPressed] = useState<HTMLElement | null>(null);
  const held = useRef<Held | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const settle = useCallback(() => {
    const now = held.current;
    if (now === null || !now.button.isConnected) return;
    const { button, at } = now;
    const { x, y, width } = button.getBoundingClientRect();
    if (Math.abs(x - at.x) < 0.5 && Math.abs(y - at.y) < 0.5 && width >= at.width - 0.5) return;
    now.dx += at.x - x;
    now.dy += at.y - y;
    button.style.translate = `${now.dx}px ${now.dy}px`;
    button.style.minWidth = `${at.width}px`;
    button.style.zIndex = "1";
  }, []);
  const release = useCallback(() => {
    clearTimeout(timer.current);
    const style = held.current?.button.style;
    for (const name of ["translate", "min-width", "z-index"]) style?.removeProperty(name);
    held.current = null;
  }, []);

  const onDown = useCallback(
    (target: EventTarget) => {
      if (!(target instanceof Element)) return;
      const button = target.closest<HTMLElement>("[data-keeperbook-chrome] button");
      if (button === null) return;
      release();
      held.current = { button, at: button.getBoundingClientRect(), dx: 0, dy: 0 };
      setPressed(button);
    },
    [release],
  );

  // After every render, and in every frame for what a menu or the browser moves by itself.
  useLayoutEffect(settle);
  useEffect(() => {
    if (pressed === null) return;
    let frame = requestAnimationFrame(function follow() {
      settle();
      frame = requestAnimationFrame(follow);
    });
    // A menu is placed a moment after it was drawn. Its own move is followed at once, for on a busy machine the finger may
    // be lifted before the next frame.
    const menu = pressed.closest("[data-radix-popper-content-wrapper]");
    const moves = new MutationObserver(settle);
    if (menu !== null) moves.observe(menu, { attributes: true, attributeFilter: ["style"] });
    const end = (after: number) => {
      clearTimeout(timer.current);
      timer.current = setTimeout(() => {
        release();
        setPressed(null);
      }, after);
    };
    const lifted = () => end(CLICK_WITHIN_MS);
    const over = () => end(0);
    window.addEventListener("pointerup", lifted, true);
    window.addEventListener("pointercancel", over, true);
    window.addEventListener("click", over, true);
    window.addEventListener("blur", over);
    return () => {
      cancelAnimationFrame(frame);
      moves.disconnect();
      window.removeEventListener("pointerup", lifted, true);
      window.removeEventListener("pointercancel", over, true);
      window.removeEventListener("click", over, true);
      window.removeEventListener("blur", over);
    };
  }, [pressed, settle, release]);
  useEffect(() => release, [release]);
  return { pressed, onDown };
}
