/**
 * How wide the pane is that a view stands in. A view lays itself out by this and not by the window:
 * on an enlarged stone of the River map it has a box of 648 to 960 px in a window of 1200 to 1920.
 * With no box around it a pane is as wide as the window says, as it always was.
 *
 * The box answers twice, once to code and once to CSS, and {@link PaneWidthProvider} sets up both:
 * {@link usePaneWidth} here, and the variants `pane-sm:`, `pane-md:` and `pane-xl:` of
 * `src/index.css`, which break at the window's own steps.
 *
 * The device's tier (`useShellLayout`: phone, tablet, touch sizes) is never asked here. It is the
 * window's whatever box a pane stands in.
 */
import {
  createContext,
  type ReactNode,
  useContext,
  useLayoutEffect,
  useState,
  useSyncExternalStore,
} from "react";

/** The width of the box around, in CSS px; `null` where there is none, or it is not measured yet. */
export const PaneWidthContext = createContext<number | null>(null);

/** On the box while it is one. `src/index.css` makes it the container the `pane-` variants ask. */
export const PANE_BOX_ATTRIBUTE = "data-pane-box";

/** The content box, which is what a container query and a `ResizeObserver` measure too. */
function contentWidth(box: HTMLElement): number {
  const style = getComputedStyle(box);
  const padding = Number.parseFloat(style.paddingLeft) + Number.parseFloat(style.paddingRight);
  return box.clientWidth - (Number.isFinite(padding) ? padding : 0);
}

/**
 * Makes `box` the pane of everything in `children`, which stand inside it. The box is the caller's
 * element, held in state so that its arrival is a render: `const [box, setBox] = useState(null)`,
 * `<div ref={setBox}>`. Its width must come from outside: a container does not grow with what it holds.
 */
export function PaneWidthProvider({
  box,
  children,
}: {
  box: HTMLElement | null;
  children: ReactNode;
}) {
  const [width, setWidth] = useState<number | null>(null);
  useLayoutEffect(() => {
    if (box === null) return;
    // A box that is not displayed measures nothing, and its views keep the layout they had.
    const take = (px: number) => {
      if (px > 0) setWidth(px);
    };
    box.setAttribute(PANE_BOX_ATTRIBUTE, "");
    take(contentWidth(box));
    const observer = new ResizeObserver((entries) => {
      const last = entries[entries.length - 1];
      if (last !== undefined) take(last.contentRect.width);
    });
    observer.observe(box);
    return () => {
      observer.disconnect();
      box.removeAttribute(PANE_BOX_ATTRIBUTE);
      setWidth(null);
    };
  }, [box]);
  return <PaneWidthContext value={width}>{children}</PaneWidthContext>;
}

/**
 * For what a pane opens in the window: a dialog, a sheet, a popover. CSS sees that a portal has left
 * the box; React's context goes through it, so content that calls {@link usePaneWidth} is wrapped in this.
 */
export function WindowWidth({ children }: { children: ReactNode }) {
  return <PaneWidthContext value={null}>{children}</PaneWidthContext>;
}

function followWindow(changed: () => void): () => void {
  window.addEventListener("resize", changed);
  return () => window.removeEventListener("resize", changed);
}

/** The width of the pane this stands in, in CSS px: its box's, or the window's where there is no box. */
export function usePaneWidth(): number {
  const box = useContext(PaneWidthContext);
  return useSyncExternalStore(followWindow, () => box ?? window.innerWidth);
}
