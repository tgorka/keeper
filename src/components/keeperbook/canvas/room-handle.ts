import type { Stage } from "./stage";

const SIZE = 44;
/** How near to the page's edge the pointer must be, in pixels, on the desk and on the paper. */
const ON_DESK = 48;
const ON_PAPER = 20;
export const ROOM_HANDLE = "data-room-handle";

/**
 * A grip at the page's edge, beside the pointer, that makes room without changing the tool. It stands on the side away from
 * the tools. A pen sees it only where there is desk: over paper it would lie in the way of writing.
 */
export class RoomHandle {
  private readonly node: HTMLButtonElement;

  constructor(private readonly stage: Stage) {
    const { root } = stage.dom;
    this.node = root.ownerDocument.createElement("button");
    this.node.type = "button";
    this.node.tabIndex = -1;
    this.node.title = "Make room";
    this.node.setAttribute("aria-label", "Make room");
    this.node.setAttribute(ROOM_HANDLE, "");
    this.node.className =
      "absolute top-0 left-0 grid size-11 cursor-ns-resize place-items-center text-muted-foreground";
    this.node.style.display = "none";
    this.node.innerHTML =
      '<span class="grid size-7 place-items-center rounded-sm border border-border bg-card"><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3h18M3 21h18M12 6v12m-4-8 4-4 4 4m-8 4 4 4 4-4"/></svg></span>';
    root.append(this.node);
  }

  /** The pointer is at a place of the surface and nothing is held. */
  hover(type: string, x: number, y: number): void {
    const stage = this.stage;
    const { view, width, height } = stage;
    const right = stage.input.railSide === "left";
    const edge = ((right ? stage.doc.meta.width : 0) - view.x) * view.scale;
    const out = right ? x - edge : edge - x;
    const desk = right ? width - edge : edge;
    const near = type === "mouse" ? out > -ON_PAPER && out < ON_DESK : out > 0 && out < ON_DESK;
    if (
      !near ||
      !stage.input.writable ||
      stage.input.tools.tool === "hand" ||
      edge < 0 ||
      edge > width
    ) {
      this.hide();
      return;
    }
    // On the desk if there is any, else just inside the edge.
    const inset = Math.min(0, desk - SIZE);
    const left = right ? edge + inset : edge - SIZE - inset;
    const top = Math.max(0, Math.min(height - SIZE, y - SIZE / 2));
    this.node.style.transform = `translate(${left}px, ${top}px)`;
    this.node.style.display = "";
  }

  hide(): void {
    this.node.style.display = "none";
  }

  remove(): void {
    this.node.remove();
  }
}
