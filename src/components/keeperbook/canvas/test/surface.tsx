/** Test-only: the real surface on a page of its own, and the hands of a person on it. */
import { act, cleanup, render } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, vi } from "vitest";
import type {
  PageSurfaceProps,
  SurfaceEvents,
  SurfaceHandle,
  ToolState,
} from "@/lib/keeperbook/tools";
import type { PageElement, PageModel, PagePeer, StrokeElement } from "@/lib/keeperbook/types";
import type { NativeWetInk } from "@/lib/keeperbook/wet-ink";
import { type PageClipboard, PageClipboardContext } from "../clipboard";
import { PageSurface } from "../page-surface";
import { WetInkContext } from "../wet-ink-context";

/** jsdom draws nothing: a canvas that takes every call and answers what a real one would. */
export class FakePath {
  moveTo() {}
  lineTo() {}
  arc() {}
  closePath() {}
}

export const calls = { fill: 0, stroke: 0 };

export function fakeContext(canvas: HTMLCanvasElement) {
  const state: Record<string, unknown> = { canvas };
  return new Proxy(state, {
    get: (own, name) =>
      name in own
        ? own[name as string]
        : () => {
            if (name === "fill" || name === "stroke") {
              calls[name] += 1;
            }
          },
    set: (own, name, value) => {
      own[name as string] = value;
      return true;
    },
  });
}

export const TOOLS: ToolState = {
  tool: "pen",
  pen: { ink: "blue", width: 2.4 },
  marker: { ink: "mark", width: 32 },
  eraser: { mode: "stroke", width: 20 },
  fingerDraws: false,
  penOnly: false,
  shapeHold: true,
  follow: true,
};

export type Kind = "pen" | "mouse" | "touch";
export type Spot = readonly [number, number, number?];

let resized: () => void = () => {};
export let node: HTMLElement;
export let handle: SurfaceHandle;

export function send(
  name: string,
  type: Kind,
  id: number,
  at: Spot,
  more: Record<string, unknown> = {},
) {
  const event = new MouseEvent(name, { bubbles: name !== "pointerleave", cancelable: true });
  const facts = {
    pointerType: type,
    pointerId: id,
    clientX: at[0],
    clientY: at[1],
    pressure: at[2] ?? (type === "pen" ? 0.5 : 0),
    buttons: name === "pointerup" || name === "pointerleave" ? 0 : 1,
    button: name === "pointermove" ? -1 : 0,
    ...more,
  };
  for (const [key, value] of Object.entries(facts)) {
    Object.defineProperty(event, key, { value });
  }
  const target = (more.on as Element | undefined) ?? node;
  act(() => {
    target.dispatchEvent(event);
  });
  return event;
}

export const down = (type: Kind, id: number, at: Spot, more = {}) =>
  send("pointerdown", type, id, at, more);
export const move = (type: Kind, id: number, at: Spot, more = {}) =>
  send("pointermove", type, id, at, more);
export const up = (type: Kind, id: number, at: Spot, more = {}) =>
  send("pointerup", type, id, at, more);
export const cancel = (type: Kind, id: number, at: Spot) => send("pointercancel", type, id, at);
export const hover = (at: Spot) => move("pen", 1, [at[0], at[1], 0], { buttons: 0 });
export const penLeaves = (at: Spot) => send("pointerleave", "pen", 1, at);
export const wait = (ms: number) => act(() => void vi.advanceTimersByTime(ms));

/** One pointer along a way of places. */
export function draw(type: Kind, id: number, way: readonly Spot[], more = {}) {
  down(type, id, way[0], more);
  for (const at of way.slice(1)) {
    move(type, id, at, more);
  }
  up(type, id, way[way.length - 1]);
}

export const line = (x0: number, y0: number, x1: number, y1: number, steps = 12): Spot[] =>
  Array.from({ length: steps + 1 }, (_, i) => [
    x0 + ((x1 - x0) * i) / steps,
    y0 + ((y1 - y0) * i) / steps,
  ]);

/** What may be another when the page is drawn again. */
type Again = Partial<PageSurfaceProps> & { clipboard?: PageClipboard };

export function mount(
  model: PageModel,
  tools: Partial<ToolState> = {},
  more: SurfaceEvents & {
    writable?: boolean;
    peers?: PagePeer[];
    native?: NativeWetInk;
    clipboard?: PageClipboard;
    children?: React.ReactNode;
    front?: React.ReactNode;
    /** How long the page has been open when the test begins: by itself long enough for a dot to be meant. */
    openFor?: number;
  } = {},
) {
  const ref = createRef<SurfaceHandle>();
  const { native, clipboard, writable = true, openFor = 600, ...props } = more;
  const ui = (now: Partial<ToolState>, extra: Again = {}) => {
    const { clipboard: pages = clipboard, ...others } = extra;
    return (
      <PageClipboardContext value={pages ?? null}>
        <WetInkContext value={native ?? null}>
          <PageSurface
            ref={ref}
            model={model}
            writable={writable}
            tools={{ ...TOOLS, ...now }}
            {...props}
            {...others}
          />
        </WetInkContext>
      </PageClipboardContext>
    );
  };
  const view = render(ui(tools));
  node = view.getByRole("region", { name: "Writing area" });
  handle = ref.current as SurfaceHandle;
  wait(openFor);
  return {
    ...view,
    with: (now: Partial<ToolState>, extra: Again = {}) => view.rerender(ui(now, extra)),
  };
}

export const strokes = (model: PageModel) =>
  [...model.doc.elements.values()].filter((e): e is StrokeElement => e.type === "stroke");
export const pageY = (model: PageModel, e: PageElement) =>
  model.doc.bands.findIndex((b) => b.id === e.band) * 40 + e.y;
/** Page units at the surface's corner; a page of 1200 in a window of 1200 at scale 1 less the desk. */
export const corner = () => handle.toPage(0, 0);

/** What the browser calls when the surface has another size. */
export const resize = () => resized();

/** A browser as far as the surface needs one, with a clock that stands still: 1280 by 800. */
export function surfaceTests(): void {
  beforeEach(() => {
    vi.useFakeTimers({
      toFake: [
        "setTimeout",
        "clearTimeout",
        "requestAnimationFrame",
        "cancelAnimationFrame",
        "performance",
      ],
    });
    vi.stubGlobal("Path2D", FakePath);
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(function (
      this: HTMLCanvasElement,
    ) {
      return fakeContext(this) as unknown as null;
    });
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(told: () => void) {
          resized = told;
        }
        observe() {}
        disconnect() {}
      },
    );
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1280);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(800);
    calls.fill = 0;
    calls.stroke = 0;
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });
}
