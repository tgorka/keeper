import type { Box } from "@/lib/keeperbook/ink/geometry";
import type { PagePeer } from "@/lib/keeperbook/types";
import { PEER_PATHS, type PeerSign, peerSigns } from "./peer-mark";
import type { Stage } from "./stage";

const NAME_MS = 1800;
const FADE_MS = 160;
const IDLE_MS = 5000;
const SVG = "http://www.w3.org/2000/svg";

interface Note {
  peer: PagePeer;
  sign: PeerSign;
  readonly mark: SVGSVGElement;
  readonly name: HTMLSpanElement;
  timers: number[];
  shown: boolean;
}

/** Where each of the others worked last: a small sign, and for a moment their name beside it (design §5). */
export class PeerNotes {
  private readonly notes = new Map<string, Note>();
  private signs: Map<string, PeerSign> = new Map();

  constructor(
    private readonly host: HTMLElement,
    private readonly stage: Stage,
  ) {
    this.update(stage.input.peers);
  }

  update(peers: readonly PagePeer[]): void {
    this.signs = peerSigns(peers, this.signs);
    const here = new Set(peers.map((p) => p.clientId));
    for (const [client, note] of this.notes) {
      if (!here.has(client)) {
        this.remove(client, note);
      }
    }
    for (const peer of peers) {
      const sign = this.signs.get(peer.actorId);
      if (!sign) {
        continue;
      }
      const note = this.notes.get(peer.clientId) ?? this.make(peer, sign);
      const moved = note.peer.elementId !== peer.elementId || !this.notes.has(peer.clientId);
      note.peer = peer;
      note.name.textContent = peer.name;
      this.notes.set(peer.clientId, note);
      if (moved && peer.elementId !== null) {
        this.wake(note);
      } else if (peer.elementId === null) {
        this.hide(note);
      }
    }
    this.stage.redrawOverlay();
  }

  /** Someone works on the element they were at already. */
  changed(touched: ReadonlySet<string> | null): void {
    for (const note of this.notes.values()) {
      if (note.peer.elementId !== null && touched?.has(note.peer.elementId)) {
        this.wake(note);
      }
    }
  }

  private make(peer: PagePeer, sign: PeerSign): Note {
    const doc = this.host.ownerDocument;
    const mark = doc.createElementNS(SVG, "svg");
    mark.setAttribute("viewBox", "-2 -2 12 12");
    mark.setAttribute("aria-hidden", "true");
    mark.style.cssText = "position:absolute;left:0;top:0;width:12px;height:12px;display:none";
    const path = doc.createElementNS(SVG, "path");
    path.setAttribute("d", PEER_PATHS[sign.shape]);
    path.setAttribute("fill-rule", "evenodd");
    path.style.cssText = `fill:var(--kb-ink-${sign.ink},currentColor);stroke:var(--kb-paper,var(--background));stroke-width:4;paint-order:stroke;stroke-linejoin:round`;
    mark.append(path);
    const name = doc.createElement("span");
    name.className = "font-semibold text-title";
    name.style.cssText = `position:absolute;left:0;top:0;display:none;padding:4px 8px;border-radius:5px;white-space:nowrap;background:var(--kb-paper,var(--background));color:var(--kb-ink-${sign.ink},currentColor);transition:opacity ${FADE_MS}ms`;
    this.host.append(mark, name);
    return { peer, sign, mark, name, timers: [], shown: false };
  }

  private wake(note: Note): void {
    for (const timer of note.timers) {
      window.clearTimeout(timer);
    }
    note.shown = true;
    note.name.style.opacity = "1";
    note.name.style.transitionDuration = this.stage.calm ? "0s" : "";
    note.name.dataset.shown = "";
    note.timers = [
      window.setTimeout(() => {
        note.name.style.opacity = "0";
      }, NAME_MS),
      window.setTimeout(() => {
        delete note.name.dataset.shown;
        this.stage.redrawOverlay();
      }, NAME_MS + FADE_MS),
      window.setTimeout(() => this.hide(note), IDLE_MS),
    ];
    this.stage.redrawOverlay();
  }

  private hide(note: Note): void {
    note.shown = false;
    note.mark.style.display = "none";
    note.name.style.display = "none";
  }

  /** Puts the signs where the page stands now; names turn to the inside and do not cover each other. */
  place(): void {
    const { view, width, height } = this.stage;
    const taken: Box[] = [];
    for (const note of this.notes.values()) {
      if (!note.shown || note.peer.elementId === null) {
        continue;
      }
      const at = this.lastPlace(note.peer.elementId);
      const x = at ? (at.x - view.x) * view.scale : -1;
      const y = at ? (at.y - view.y) * view.scale : -1;
      if (!at || x < 0 || y < 0 || x > width || y > height) {
        note.mark.style.display = "none";
        note.name.style.display = "none";
        continue;
      }
      note.mark.style.display = "";
      note.mark.style.transform = `translate(${x - 6}px, ${y - 6}px)`;
      if (note.name.dataset.shown === undefined) {
        note.name.style.display = "none";
        continue;
      }
      note.name.style.display = "";
      const w = note.name.offsetWidth;
      const h = note.name.offsetHeight;
      const left = x + 12 + w > width ? x - 12 - w : x + 12;
      let top = y - 12 - h < 0 ? y + 12 : y - 12 - h;
      for (const box of taken) {
        if (left < box.x1 && left + w > box.x0 && top < box.y1 && top + h > box.y0) {
          top = box.y1 + 4;
        }
      }
      taken.push({ x0: left, y0: top, x1: left + w, y1: top + h });
      note.name.style.transform = `translate(${Math.max(0, left)}px, ${top}px)`;
    }
  }

  /** The end of a stroke, the upper right corner of anything else. */
  private lastPlace(id: string): { x: number; y: number } | null {
    const element = this.stage.doc.elements.get(id);
    if (!element) {
      return null;
    }
    const top = this.stage.layout.top(element.band) + element.y;
    if (element.type !== "stroke") {
      return { x: element.x + element.w, y: top };
    }
    const n = element.points.length;
    return {
      x: element.x + (element.points[n - 2] ?? 0) / 10,
      y: top + (element.points[n - 1] ?? 0) / 10,
    };
  }

  private remove(client: string, note: Note): void {
    for (const timer of note.timers) {
      window.clearTimeout(timer);
    }
    note.mark.remove();
    note.name.remove();
    this.notes.delete(client);
  }

  close(): void {
    for (const [client, note] of this.notes) {
      this.remove(client, note);
    }
  }
}
