/**
 * Keeps the pressed row in sight under the Inspector that the press opened (D-111). It comes with the
 * Inspector: the map's first load holds only what remembers the press (`file-press.ts`). A list keeps its
 * own row in view (`virtual-list.tsx`); this is what a list cannot do.
 *
 * - On a phone the Inspector stands under the map and takes its height. Without room for both it goes
 *   again before it is drawn, and the row's menu has it.
 * - Beside flags an open Inspector leaves fewer small stones: the pressed row's comes back to the bank.
 */
import { type RefObject, useLayoutEffect, useRef } from "react";
import { flushSync } from "react-dom";
import type { FilePressed } from "./file-press";

/** Up to this width the Inspector stands under the map, which is never lower than this (`river.css`). */
const PHONE = 630;
const LEAST_MAP = 420;
/** How much of what a stone loses there its list loses, and what of the list is no row. */
const SHARE = 0.74;
const INSETS = 20;
/** How tall a folded Inspector is there, until one was seen. */
let folded = 271;

const PANEL = ".journey-water-inspector";

/** Whether a phone's map keeps room for `row` in its list over a folded Inspector. */
function hasRoom(row: HTMLElement): boolean {
  const boxOf = (selector: string) => row.closest(selector)?.getBoundingClientRect();
  const shell = boxOf(".journey-map-shell");
  const stone = boxOf(".journey-stone-expanded");
  const list = boxOf(".journey-face-scroller, .journey-answer");
  // The small stones are at the head of the map, which does not move.
  if (!shell || !stone || !list || shell.width === 0 || shell.width > PHONE) return true;
  // The stone's foot keeps its distance to the map's; its top is under the small ones (`journeyBounds`).
  const over = document.querySelector('.journey-map [data-place="source"]') ? 290 : 219;
  const free = Math.max(LEAST_MAP, shell.height - folded) - (shell.bottom - stone.bottom) - over;
  const head = row.closest("table")?.tHead?.offsetHeight ?? 0;
  const left = list.height - Math.max(0, stone.height - free) * SHARE;
  return left >= INSETS + head + (boxOf("[data-index]")?.height ?? 0);
}

export interface PressedRowProps {
  pressed: RefObject<FilePressed>;
  /** The bank of small stones by their place, and what brings one to its head. */
  bank: {
    bankCache: ReadonlyMap<number, { node: { id: string } }>;
    setBankOffset(at: number): void;
  };
}

export function usePressedRow(props: PressedRowProps, close: () => void): void {
  const now = useRef({ ...props, close });
  now.current = { ...props, close };
  useLayoutEffect(() => {
    const { pressed, close } = now.current;
    const { opens, row } = pressed.current;
    // Asked for by the menu or a key after that press, it stands whatever room there is.
    pressed.current.opens = false;
    if (opens && row !== null && !hasRoom(row)) {
      close();
      return;
    }
    /** The row drawn anew, its stone being back; whether it is. */
    const back = (): boolean => {
      const { row = "", rowOf = "" } = pressed.current.row?.dataset ?? {};
      const again = document.querySelector<HTMLElement>(
        `.journey-map [data-row="${CSS.escape(row)}"][data-row-of="${CSS.escape(rowOf)}"]`,
      );
      if (again === null) return false;
      pressed.current.row = again;
      again.focus({ preventScroll: true });
      return true;
    };
    const stones = new MutationObserver(() => {
      const { row } = pressed.current;
      // Gone with its stone, and the focus with it: else the person has gone on.
      if (row === null || row.isConnected || document.activeElement !== document.body) return;
      const { bank, close } = now.current;
      const at = [...bank.bankCache].find(([, { node }]) => node.id === row.dataset.rowOf)?.[0];
      if (at === undefined) return;
      flushSync(() => bank.setBankOffset(at));
      if (back()) return;
      // A filter's bank is not turned from here: the Inspector gives way.
      flushSync(close);
      back();
    });
    const list = document.querySelector(".journey-stones");
    if (list !== null) stones.observe(list, { childList: true });
    return () => {
      stones.disconnect();
      const panel = document.querySelector<HTMLElement>(`${PANEL}[data-expanded="false"]`);
      // While it still reads it is not as tall as it will be.
      if (panel?.querySelector(".journey-water-title") && panel.offsetWidth <= PHONE) {
        folded = panel.offsetHeight || folded;
      }
    };
  }, []);
}
