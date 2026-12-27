import { copyClip, readClip } from "./clipboard";
import type { PointerInput } from "./pointer-input";
import type { Stage } from "./stage";
import { ZOOM_STEP } from "./view";

/** Pixels an arrow key moves the page. */
const ARROW = 60;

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
  on("touchstart", (e) => pointers.touchStart(e));
  on("pointermove", (e) => pointers.move(e));
  on("pointerup", (e) => pointers.up(e));
  on("pointercancel", (e) => pointers.cancel(e));
  on("pointerleave", (e) => pointers.leave(e));
  on("lostpointercapture", (e) => pointers.lost(e));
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
    copyClip(e.clipboardData, stage.page, stage.input.clipboard, stage.selectedLoose());
    e.preventDefault();
    return true;
  };
  on("paste", (e) => {
    if (isEditing(e.target)) {
      return;
    }
    const { page } = stage;
    const { clipboard } = stage.input;
    const open = () =>
      !signal.aborted &&
      stage.page === page &&
      stage.input.writable &&
      stage.input.clipboard?.scope === clipboard?.scope;
    const pasted = readClip(e.clipboardData, page, clipboard, open);
    if (pasted.kind === "other") {
      // Pictures and words from elsewhere are the text layer's.
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    if (!stage.input.writable) {
      return;
    }
    if (pasted.kind === "refused") {
      stage.say("This was copied somewhere else and can’t be pasted here.");
    } else if (pasted.kind === "beside") {
      stage.paste(pasted.loose, pasted.times);
    } else {
      const comes = pasted.bring().then(async (brought) => {
        if (!brought) {
          return false;
        }
        const { loose, missing } = brought;
        // Only now, so that it does not end what the hand began meanwhile.
        let taken = false;
        await stage.whenFree(() => {
          taken = stage.pasteHere(loose);
          if (missing > 0) {
            const what = missing === 1 ? "A picture" : `${missing} pictures`;
            stage.say(`${what} could not be copied.`);
          }
        }, pasted.still);
        return taken && missing === 0;
      });
      stage.input.onComing?.(comes);
    }
  });

  // The browser scrolls a box to show a caret, also one that hides what does not fit. The page has a view of its own, and
  // everything on it is drawn by that alone.
  on("scroll", () => {
    root.scrollTop = 0;
    root.scrollLeft = 0;
  });
  let caretFrame = 0;
  let caretWaits = false;
  let sizeWaits = false;
  const nextFrame = () => {
    cancelAnimationFrame(caretFrame);
    caretFrame = requestAnimationFrame(follow);
  };
  /** One frame for both: the window's size comes first, and a view that is given back is not moved for the caret. */
  const follow = () => {
    if (sizeWaits) {
      sizeWaits = false;
      caretWaits = stage.windowResized();
      if (caretWaits) {
        // The stage has the new size on the screen a frame later.
        nextFrame();
      }
    } else if (caretWaits) {
      caretWaits = false;
      showCaret(stage);
    }
  };
  // Only at the person's own hand: when others type into the box, one who scrolled away stays there.
  for (const name of ["input", "keyup", "focusin"] as const) {
    on(name, () => {
      caretWaits = true;
      nextFrame();
    });
  }
  // The keyboard comes and goes: the stage measures itself, then the view is moved for the caret or given back.
  for (const target of [window, window.visualViewport]) {
    target?.addEventListener(
      "resize",
      () => {
        sizeWaits = true;
        nextFrame();
      },
      { signal },
    );
  }

  // First of all listeners, before the page's own keys: plus and minus zoom there.
  window.addEventListener(
    "keydown",
    (e) => {
      const { target } = e;
      // With the focus nowhere it may be somebody else's: the page around the surface knows.
      const here =
        (target instanceof Node && root.contains(target)) ||
        (target === document.body && (stage.input.isMine?.(target) ?? true));
      const plain = !e.ctrlKey && !e.metaKey && !e.altKey && !e.defaultPrevented;
      if (here && plain && !isEditing(target) && pointers.roomKey(e.key)) {
        e.preventDefault();
      }
    },
    { capture: true, signal },
  );
  on("focusout", () => pointers.dropKeyed());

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
    cancelAnimationFrame(caretFrame);
    leave.abort();
    size.disconnect();
    theme.disconnect();
    dark?.removeEventListener("change", recolour);
  };
}

/** Keeps the caret of a box that is written in above the keyboard and inside the page. */
function showCaret(stage: Stage): void {
  const selection = document.getSelection();
  const node = selection?.focusNode ?? null;
  const { front, world } = stage.dom;
  if (!selection || !node || !(front.contains(node) || world.contains(node))) {
    return;
  }
  const holder = node instanceof Element ? node : node.parentElement;
  if (!isEditing(holder)) {
    return;
  }
  const range = document.createRange();
  range.setStart(node, selection.focusOffset);
  // An empty line has no box of its own: the element before the caret stands for it.
  const before =
    node instanceof Element ? node.childNodes[Math.max(0, selection.focusOffset - 1)] : null;
  const place =
    range.getClientRects?.()[0] ??
    (before instanceof Element ? before : holder)?.getBoundingClientRect();
  if (place && place.height > 0) {
    stage.keepInSight(place);
  }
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
