/** A list of buttons that is one Tab stop: the arrows, Home and End move in it. */
import { type KeyboardEvent, useState } from "react";

const MOVES: Record<string, (at: number, last: number) => number> = {
  ArrowDown: (at, last) => Math.min(at + 1, last),
  ArrowUp: (at) => Math.max(at - 1, 0),
  Home: () => 0,
  End: (_, last) => last,
};

export function useRoving() {
  const [at, setAt] = useState(0);
  return {
    /** On the list itself. */
    list: {
      onKeyDown(event: KeyboardEvent<HTMLElement>) {
        const move = MOVES[event.key];
        if (move === undefined) return;
        event.preventDefault();
        const buttons = [...event.currentTarget.querySelectorAll("button")];
        const now = buttons.indexOf(document.activeElement as HTMLButtonElement);
        const next = move(now, buttons.length - 1);
        setAt(next);
        buttons[next]?.focus();
      },
    },
    /** On its button number `index`, of `count`. */
    item: (index: number, count: number) => ({
      tabIndex: index === Math.min(at, count - 1) ? 0 : -1,
      onFocus: () => setAt(index),
    }),
  };
}
