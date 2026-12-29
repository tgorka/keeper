/**
 * A press on a file of the map (D-111): it selects the file and opens the Inspector folded, and the
 * row keeps the focus and stays in sight. It holds for every row that is a file: the stone in the
 * river's, a small stone's, an answer's and its table's.
 *
 * The Inspector takes room from the map as it opens, so the second press of a double press may have
 * another row under it, or the Inspector. The press is remembered: the second one opens the file of
 * the first and reaches nothing else, and the first never waits to see whether a second comes. What
 * keeps the row in sight once the Inspector stands comes with that (`pressed-row.ts`).
 *
 * Any other click of the map's is for what the hand saw, too (`came.ts`): it reaches nothing that came
 * under it on its way, and the second of two nothing but what heard the first.
 */
import {
  type Dispatch,
  type MouseEvent as Press,
  type RefObject,
  type SetStateAction,
  useRef,
} from "react";
import { isUnseen } from "./came";
import type { Inspector } from "./use-inspector";

/** A second press comes so soon after the first, and so near to it, where nothing counts them. */
const AGAIN_MS = 500;
const NEAR_PX = 6;

const HELD = "Save or cancel your edit in the Inspector first.";

/** What a click on the map is for: a row with all of its line, a button, else the stone. */
const ON = ".journey-vlist-row, button, a, [data-place]";

/** The last click, and what came of it. */
export interface FilePressed {
  /** What heard the first click of the series; `null` where that was held back, and the next begins anew. */
  on: Element | null;
  /** The last one reached what it fell on. */
  heard: boolean;
  /** The very row it was on: one file can stand in several. */
  row: HTMLElement | null;
  count: number;
  x: number;
  y: number;
  at: number;
  /** It was the first press on a file. */
  file: boolean;
  /** The Inspector came by it. */
  opens: boolean;
  /** The second one came, and the file was opened. */
  opened: boolean;
}

const NONE: FilePressed = {
  on: null,
  heard: true,
  row: null,
  count: 0,
  x: 0,
  y: 0,
  at: 0,
  file: false,
  opens: false,
  opened: false,
};

interface View {
  inspector: RefObject<Inspector | null>;
  inspecting: boolean;
  /** What is selected now. */
  picked: string | null;
  open(): void;
  setRefusal: Dispatch<SetStateAction<string | null>>;
}

export function useFilePress({ inspector, inspecting, picked, open, setRefusal }: View) {
  const pressed = useRef<FilePressed>({ ...NONE });

  /**
   * Whether `event` is of the second press, which then reaches nothing. When it was made counts, not
   * when it is heard: the Inspector is drawn in between.
   */
  const again = (event: Press): boolean => {
    const was = pressed.current;
    const down = event.type === "pointerdown";
    // A key or a screen reader presses without a count, and never twice; a pointer's event has none.
    if (!was.file || event.button !== 0 || (!down && event.detail === 0)) return false;
    const soon = event.timeStamp - was.at <= AGAIN_MS;
    const near = Math.hypot(event.clientX - was.x, event.clientY - was.y) <= NEAR_PX;
    if (event.detail < 2 && !(soon && near)) return false;
    was.at = event.timeStamp;
    event.stopPropagation();
    // The focus stays on the row. Prevented, a pointer's event would take the mouse's with it.
    if (!down) event.preventDefault();
    return true;
  };

  /** Whether the click `event`, the `count`th on what it falls on, is kept from it, and from all else. */
  const keeps = (event: Press, count: number): boolean => {
    const target = event.target as Element;
    if (count === 0 || target.closest(".journey-map [data-place]") === null) return false;
    const { on } = pressed.current;
    if (count === 1 ? !isUnseen(target, event.timeStamp) : target.closest(ON) === on) return false;
    if (count === 1) pressed.current = { ...NONE };
    pressed.current.heard = false;
    event.stopPropagation();
    event.preventDefault();
    return true;
  };

  /** Whether an edit under way keeps the Inspector from `id`, which the person is told. */
  const holds = (id: string): boolean => {
    const edit = inspector.current;
    const held =
      edit !== null && id !== picked && (edit.saving || (edit.editing && edit.draft !== edit.base));
    setRefusal((said) => (held ? HELD : said === HELD ? null : said));
    return held;
  };

  return {
    pressed,
    holds,
    /** The file `id` was pressed: `pick` selects it. */
    press: (id: string, pick: () => void) => {
      const was = pressed.current;
      was.file = was.count === 1;
      if (holds(id)) return;
      pick();
      // The second press on a folder, which was entered: it opens nothing there.
      if (was.count > 1) return;
      // A press gives a button no focus in a Mac's webview.
      was.row?.focus({ preventScroll: true });
      was.opens = !inspecting;
      open();
    },
    /** For what holds the map and the Inspector. */
    handlers: {
      onPointerDownCapture: again,
      onMouseDownCapture: again,
      onClickCapture: (event: Press) => {
        const was = pressed.current;
        if (again(event)) {
          // As a double click on its row does, where files open.
          if (!was.opened) was.row?.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
          was.opened = true;
          return;
        }
        const { target, detail, clientX: x, clientY: y, timeStamp: at } = event;
        const count = detail > 1 && was.on === null ? 1 : detail;
        if (keeps(event, count)) return;
        const row = (target as Element).closest<HTMLElement>("[data-row]");
        const on = (target as Element).closest(ON);
        pressed.current = { ...NONE, on, row, count, x, y, at };
      },
      // One that no second click came before still reaches its row.
      onDoubleClickCapture: (event: Press) => {
        if (pressed.current.opened) again(event);
        if (!pressed.current.heard) event.stopPropagation();
      },
    },
  };
}
