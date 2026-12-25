import { type KeyboardEvent, type RefObject, useLayoutEffect } from "react";

const buttons = (root: HTMLElement) =>
  [...root.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")].filter(
    (button) => button.closest("[hidden]") === null,
  );

/** One tab stop for a toolbar, arrows between its buttons (WAI-ARIA toolbar). */
export function useRoving(ref: RefObject<HTMLElement | null>): (event: KeyboardEvent) => void {
  // After every render: buttons come, go and are switched off.
  useLayoutEffect(() => {
    const root = ref.current;
    if (root === null) return;
    const all = buttons(root);
    const stop = all.find((one) => one === document.activeElement || one.tabIndex === 0) ?? all[0];
    const pressed = all.find((one) => one.getAttribute("aria-pressed") === "true");
    const only = root.contains(document.activeElement) ? stop : (pressed ?? stop);
    for (const one of all) one.tabIndex = one === only ? 0 : -1;
  });
  return (event) => {
    const root = ref.current;
    if (root === null || event.ctrlKey || event.metaKey || event.altKey) return;
    const all = buttons(root);
    const at = all.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0) return;
    let to: number;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") to = (at + 1) % all.length;
    else if (event.key === "ArrowUp" || event.key === "ArrowLeft")
      to = (at + all.length - 1) % all.length;
    else if (event.key === "Home") to = 0;
    else if (event.key === "End") to = all.length - 1;
    else return;
    event.preventDefault();
    for (const one of all) one.tabIndex = one === all[to] ? 0 : -1;
    all[to].focus();
  };
}
