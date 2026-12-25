import type { PointerInput } from "./pointer-input";
import type { LooseElement } from "./selection-ops";
import type { Stage } from "./stage";
import { ZOOM_STEP } from "./view";

/** Pixels an arrow key moves the page. */
const ARROW = 60;
const CLIP_TYPE = "application/x-keeperbook-clip";

/**
 * What was copied. The system's clipboard gets only a token: any page can write to it, and what it holds never
 * becomes part of a page (INV-2). Pictures and words from elsewhere are the text layer's.
 */
let clip: {
  readonly token: string;
  readonly loose: readonly LooseElement[];
  pasted: number;
} | null = null;

const isEditing = (target: EventTarget | null) =>
  target instanceof Element &&
  target.closest("input,textarea,select,[contenteditable]:not([contenteditable=false])") !== null;

/** Safari's own pinch of a trackpad. */
interface PinchEvent extends Event {
  readonly scale: number;
  readonly clientX: number;
  readonly clientY: number;
}

/** Listens to everything the page takes; answers how to stop. */
export function attachSurface(stage: Stage, pointers: PointerInput): () => void {
  const { root } = stage.dom;
  const leave = new AbortController();
  const { signal } = leave;
  const on = <K extends keyof HTMLElementEventMap>(
    name: K,
    listener: (event: HTMLElementEventMap[K]) => void,
  ) => root.addEventListener(name, listener, { signal, passive: false });

  on("pointerdown", (e) => pointers.down(e));
  on("pointermove", (e) => pointers.move(e));
  on("pointerup", (e) => pointers.up(e));
  on("pointercancel", (e) => pointers.cancel(e));
  on("pointerleave", (e) => pointers.leave(e));
  on("lostpointercapture", (e) => pointers.up(e));
  on("contextmenu", (e) => {
    // The pen's button and a long touch raise it; a text box keeps its own.
    if (!isEditing(e.target)) {
      e.preventDefault();
    }
  });
  on("dragstart", (e) => e.preventDefault());

  on("wheel", (e) => {
    e.preventDefault();
    if (stage.gesture) {
      return;
    }
    const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? stage.height : 1;
    if (e.ctrlKey || e.metaKey) {
      const by = Math.max(-30, Math.min(30, e.deltaY * unit));
      const at = stage.local(e.clientX, e.clientY);
      stage.zoomTo(stage.view.scale * Math.exp(-by * 0.01), at.x, at.y);
    } else if (e.shiftKey && e.deltaX === 0) {
      stage.scrollBy(e.deltaY * unit, 0);
    } else {
      stage.scrollBy(e.deltaX * unit, e.deltaY * unit);
    }
  });

  let pinchFrom = 1;
  const pinch = (name: string, listener: (event: PinchEvent) => void) =>
    root.addEventListener(
      name,
      (event) => {
        event.preventDefault();
        if (!stage.gesture) {
          listener(event as PinchEvent);
        }
      },
      { signal, passive: false },
    );
  pinch("gesturestart", () => {
    pinchFrom = stage.view.scale;
  });
  pinch("gesturechange", (e) => {
    const at = stage.local(e.clientX, e.clientY);
    stage.zoomTo(pinchFrom * e.scale, at.x, at.y);
  });

  on("keydown", (e) => {
    if (e.defaultPrevented || isEditing(e.target)) {
      return;
    }
    if (key(e)) {
      e.preventDefault();
    }
  });
  const spaceUp = (e: KeyboardEvent) => {
    if (e.key === " ") {
      pointers.space = false;
    }
  };
  window.addEventListener("keyup", spaceUp, { signal });

  const key = (e: KeyboardEvent): boolean => {
    const name = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (e.ctrlKey || e.metaKey) {
      switch (name) {
        case "z":
          if (e.shiftKey) {
            stage.redo();
          } else {
            stage.undo();
          }
          return true;
        case "a":
          if (stage.input.tools.tool === "lasso" && !stage.gesture) {
            stage.select(stage.doc.elements.keys());
          }
          return true;
        case "d":
          stage.duplicateSelection();
          return true;
        default:
          return false;
      }
    }
    if (e.altKey) {
      return false;
    }
    switch (name) {
      case "Escape":
        if (pointers.abort()) {
          return true;
        }
        if (stage.selected.size > 0) {
          stage.select([]);
          return true;
        }
        return false;
      case " ":
        pointers.space = true;
        return true;
      case "Delete":
      case "Backspace":
        stage.deleteSelection();
        return true;
      default:
        return !stage.gesture && moveByKey(stage, name);
    }
  };

  on("copy", (e) => copy(e));
  on("cut", (e) => {
    if (copy(e)) {
      stage.deleteSelection();
    }
  });
  const copy = (e: ClipboardEvent): boolean => {
    if (isEditing(e.target) || stage.selected.size === 0 || !e.clipboardData) {
      return false;
    }
    clip = { token: crypto.randomUUID(), loose: stage.selectedLoose(), pasted: 0 };
    e.clipboardData.setData(CLIP_TYPE, clip.token);
    e.preventDefault();
    return true;
  };
  on("paste", (e) => {
    if (isEditing(e.target) || !clip || e.clipboardData?.getData(CLIP_TYPE) !== clip.token) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    clip.pasted += 1;
    stage.paste(clip.loose, clip.pasted);
  });

  // A stroke goes on without the focus; only keys are lost with it.
  window.addEventListener(
    "blur",
    () => {
      pointers.space = false;
    },
    { signal },
  );
  document.addEventListener(
    "visibilitychange",
    () => {
      const hidden = document.visibilityState === "hidden";
      if (hidden) {
        pointers.space = false;
        pointers.finishAll();
      }
      stage.setHidden(hidden);
    },
    { signal },
  );

  const size = new ResizeObserver(() => stage.resize());
  size.observe(root);
  // Light and dark are a class or an attribute somewhere above, or the system's choice.
  const theme = new MutationObserver(() => stage.recolour());
  for (let node: Element | null = root; node; node = node.parentElement) {
    theme.observe(node, { attributes: true, attributeFilter: ["class", "style", "data-theme"] });
  }
  const dark = window.matchMedia?.("(prefers-color-scheme: dark)");
  const recolour = () => stage.recolour();
  dark?.addEventListener("change", recolour);

  return () => {
    leave.abort();
    size.disconnect();
    theme.disconnect();
    dark?.removeEventListener("change", recolour);
  };
}

function moveByKey(stage: Stage, name: string): boolean {
  const most = stage.height * 0.9;
  switch (name) {
    case "ArrowUp":
      stage.scrollBy(0, -ARROW);
      return true;
    case "ArrowDown":
      stage.scrollBy(0, ARROW);
      return true;
    case "ArrowLeft":
      stage.scrollBy(-ARROW, 0);
      return true;
    case "ArrowRight":
      stage.scrollBy(ARROW, 0);
      return true;
    case "PageUp":
      stage.scrollBy(0, -most);
      return true;
    case "PageDown":
      stage.scrollBy(0, most);
      return true;
    case "Home":
      stage.scrollBy(0, Number.MIN_SAFE_INTEGER);
      return true;
    case "End":
      stage.scrollBy(0, Number.MAX_SAFE_INTEGER);
      return true;
    case "+":
    case "=":
      stage.zoomTo(stage.view.scale * ZOOM_STEP);
      return true;
    case "-":
      stage.zoomTo(stage.view.scale / ZOOM_STEP);
      return true;
    case "0":
      stage.fitWidth();
      return true;
    default:
      return false;
  }
}
