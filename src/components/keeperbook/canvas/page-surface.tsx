import {
  type CSSProperties,
  type Ref,
  useContext,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type { PageSurfaceProps, SurfaceHandle } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT, type PagePeer } from "@/lib/keeperbook/types";
import { cn } from "@/lib/utils";
import { forgetForeignClip, PageClipboardContext } from "./clipboard";
import { changeRoom } from "./gestures";
import { Paper } from "./paper";
import { PointerInput } from "./pointer-input";
import { freeAbove, nearestCut } from "./room";
import { Stage, type StageDom, type StageInput } from "./stage";
import { attachSurface } from "./surface-events";
import { WetInkContext, WetInkHolesContext } from "./wet-ink-context";

const FILL: CSSProperties = { position: "absolute", inset: 0, pointerEvents: "none" };
/** The stage gives it its size. */
const GLASS: CSSProperties = { position: "absolute", left: 0, top: 0, pointerEvents: "none" };
const PAGE: CSSProperties = { position: "absolute", left: 0, top: 0, transformOrigin: "0 0" };
const NOBODY: readonly PagePeer[] = [];

/** Rows put in at the top of the view, or empty ones taken out there: the way without a drag. */
function changeRows(stage: Stage, rows: number): number {
  if (!stage.input.writable || stage.gesture || rows === 0) {
    return 0;
  }
  const placed = stage.placed();
  const bands = stage.doc.bands;
  const cut = nearestCut(Math.ceil(stage.view.y / BAND_HEIGHT) * BAND_HEIGHT, bands.length, placed);
  if (rows > 0) {
    return changeRoom(stage, { kind: "room", before: bands[cut]?.id ?? null, count: rows });
  }
  // The first free rows from there on, so that something below comes nearer.
  for (let end = Math.min(bands.length, cut - rows); end > cut; end -= 1) {
    const free = Math.min(end - cut, freeAbove(end, bands.length, placed));
    if (free > 0) {
      const empty = bands.slice(end - free, end).map((b) => b.id);
      return changeRoom(stage, { kind: "close", bands: empty });
    }
  }
  return 0;
}

/**
 * The page one writes on: paper, words and pictures as HTML, ink on canvases above and below them, all under
 * one view of its own (KB/AD-7). The document around it never scrolls.
 */
export function PageSurface(
  props: PageSurfaceProps & { ref?: Ref<SurfaceHandle>; className?: string },
) {
  const { model, writable, tools, children, front, className, ref } = props;
  const native = useContext(WetInkContext);
  const holes = useContext(WetInkHolesContext);
  const clipboard = useContext(PageClipboardContext);
  const doc = useSyncExternalStore(
    (listener) => model.subscribe(listener),
    () => model.doc,
  );
  const [sheet, setSheet] = useState(0);
  const root = useRef<HTMLDivElement>(null);
  const layers = useRef<Partial<Record<keyof StageDom, HTMLElement | null>>>({});
  const stage = useRef<Stage | null>(null);
  const pointers = useRef<PointerInput | null>(null);

  const input: StageInput = {
    writable,
    tools,
    native,
    holes,
    clipboard,
    isMine: props.isMine,
    peers: props.peers ?? NOBODY,
    railSide: props.railSide ?? "left",
    onSheet: setSheet,
    onWriting: props.onWriting,
    onPenSeen: props.onPenSeen,
    onSelection: props.onSelection,
    onSelectionBounds: props.onSelectionBounds,
    onSelectionLost: props.onSelectionLost,
    onGesture: props.onGesture,
    onNib: props.onNib,
    onRoom: props.onRoom,
    onSay: props.onSay,
    onView: props.onView,
    onTouch: props.onTouch,
    onComing: props.onComing,
    onPlaceText: props.onPlaceText,
  };
  const firstInput = useRef(input);
  const firstModel = useRef(model);

  useLayoutEffect(() => {
    const node = root.current;
    if (!node) {
      return;
    }
    const dom = { ...layers.current, root: node } as unknown as StageDom;
    const own = new Stage(dom, firstModel.current, firstInput.current);
    const pointer = new PointerInput(own);
    const detach = attachSurface(own, pointer);
    stage.current = own;
    pointers.current = pointer;
    return () => {
      detach();
      // What is under the pen is written down before the page goes.
      own.close();
      stage.current = null;
      pointers.current = null;
    };
  }, []);

  useLayoutEffect(() => {
    if (stage.current && stage.current.page !== model) {
      stage.current.setModel(model);
      pointers.current?.finishAll();
    }
    firstModel.current = model;
  }, [model]);

  useLayoutEffect(() => {
    const { penOnly } = firstInput.current.tools;
    firstInput.current = input;
    stage.current?.setInput(input);
    if (input.tools.penOnly && !penOnly) {
      pointers.current?.restTouches();
    }
  });

  useLayoutEffect(() => forgetForeignClip(model, clipboard), [model, clipboard]);

  useImperativeHandle(
    ref,
    (): SurfaceHandle => ({
      fitWidth: () => stage.current?.fitWidth(),
      zoomTo: (scale) => stage.current?.zoomTo(scale),
      scrollBy: (dx, dy) => stage.current?.scrollBy(dx, dy),
      scrollToElement: (id) => stage.current?.scrollToElement(id),
      select: (ids) => stage.current?.select(ids),
      duplicateSelection: () => stage.current?.duplicateSelection(),
      deleteSelection: () => stage.current?.deleteSelection(),
      recolourSelection: (ink) => stage.current?.recolourSelection(ink),
      changeRows: (rows) => (stage.current ? changeRows(stage.current, rows) : 0),
      finishGesture: () => pointers.current?.finishAll(),
      cancelGesture: () => pointers.current?.abort() ?? false,
      penIsDown: () => {
        const holder = stage.current?.gesture?.holder;
        return holder?.by === "pointer" && holder.type === "pen";
      },
      toPage: (clientX, clientY) => {
        const own = stage.current;
        if (!own) {
          return { x: 0, y: 0 };
        }
        const at = own.local(clientX, clientY);
        return own.toPage(at.x, at.y);
      },
    }),
    [],
  );

  const layer = (name: keyof StageDom) => (node: HTMLElement | null) => {
    layers.current[name] = node;
  };
  const height = Math.max(sheet, doc.bands.length * BAND_HEIGHT);
  return (
    // biome-ignore lint/a11y/useSemanticElements: no element of HTML is a sheet to write on.
    <div
      ref={root}
      role="region"
      aria-label="Writing area"
      // biome-ignore lint/a11y/noNoninteractiveTabindex: the page scrolls, zooms and undoes by keys.
      tabIndex={0}
      className={cn(
        "touch-callout-none relative size-full select-none overflow-clip overscroll-contain outline-none focus-visible:outline-2 focus-visible:outline-ring focus-visible:-outline-offset-2",
        className,
      )}
      style={{ touchAction: "none" }}
    >
      <div
        ref={layer("sheet")}
        style={{
          ...PAGE,
          overflow: "hidden",
          pointerEvents: "none",
          background: "var(--kb-paper, var(--background))",
        }}
      >
        <Paper template={doc.meta.template} width={doc.meta.width} height={height} />
      </div>
      <div ref={layer("marks")} style={FILL} />
      <div
        ref={layer("world")}
        // Words and pictures take a press only for the text tool; every other tool works on them from here.
        style={{ ...PAGE, pointerEvents: tools.tool === "text" ? "auto" : "none" }}
      >
        {children}
      </div>
      <div ref={layer("inks")} style={FILL} />
      <canvas ref={layer("wet")} style={GLASS} />
      <div ref={layer("front")} style={PAGE}>
        {front}
      </div>
      <canvas ref={layer("overlay")} style={GLASS} />
      <div ref={layer("notes")} aria-hidden="true" style={FILL} />
      <div ref={layer("spoken")} aria-live="polite" className="sr-only" />
    </div>
  );
}
