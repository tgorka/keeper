import { type Box, boxesTouch, growBox, unionBox } from "@/lib/keeperbook/ink/geometry";
import type { StrokeElement } from "@/lib/keeperbook/types";
import { type Ctx, drawStroke } from "./paint";
import type { View } from "./view";

/** A stroke at its place on the page. */
export interface PlacedStroke {
  readonly stroke: StrokeElement;
  readonly x: number;
  readonly y: number;
  readonly box: Box;
}

export interface InkSource {
  /** The strokes of this layer that touch the area, in drawing order. */
  strokesIn(area: Box): readonly PlacedStroke[];
  colour(ink: string): string;
}

export interface Viewport {
  readonly view: View;
  readonly width: number;
  readonly height: number;
  /** Device pixels for one CSS pixel. */
  readonly ratio: number;
}

/** Edge of a tile in device pixels. */
export const TILE = 512;
/** Beyond these the tiles of another zoom are too coarse, or too many, to stand in. */
const COARSEST = 1.9;
const FINEST = 0.55;
/** Tiles kept around the visible ones. */
const MARGIN = 1;

interface Tile {
  /** Only where there is ink: most of a page, and nearly all of its highlights, is empty. */
  sheet: { readonly canvas: HTMLCanvasElement; readonly ctx: Ctx } | null;
  readonly column: number;
  readonly row: number;
  readonly area: Box;
  /** What must be drawn again; `null` when the tile is right. */
  stale: Box | null;
}

/** The tiles of one zoom. */
class TileSet {
  readonly host: HTMLDivElement;
  readonly tiles = new Map<string, Tile>();
  private ratio = 1;

  constructor(
    /** Device pixels for one page unit. */
    readonly raster: number,
    parent: HTMLElement,
    private readonly source: InkSource,
    private readonly spare: HTMLCanvasElement[],
  ) {
    this.host = parent.ownerDocument.createElement("div");
    this.host.style.cssText = "position:absolute;left:0;top:0;transform-origin:0 0";
    parent.append(this.host);
  }

  /** Moves the tiles under the view and makes those that are missing. Whole device pixels keep them sharp. */
  place(port: Viewport, dx: number, dy: number, by: number): void {
    const { view, ratio } = port;
    this.ratio = ratio;
    const own = (view.scale * ratio * by) / this.raster;
    const snap = (v: number) => (own === 1 ? Math.round(v * ratio) / ratio : v);
    const left = snap((dx - view.x) * view.scale);
    const top = snap((dy - view.y) * view.scale);
    this.host.style.transform = `translate(${left}px,${top}px) scale(${own})`;
    const size = TILE / this.raster;
    const x0 = (view.x - dx) / by;
    const y0 = (view.y - dy) / by;
    const c0 = Math.floor(x0 / size);
    const r0 = Math.floor(y0 / size);
    const c1 = Math.floor((x0 + port.width / view.scale / by) / size);
    const r1 = Math.floor((y0 + port.height / view.scale / by) / size);
    for (const [key, tile] of this.tiles) {
      if (
        tile.column < c0 - MARGIN - 1 ||
        tile.column > c1 + MARGIN + 1 ||
        tile.row < r0 - MARGIN - 1 ||
        tile.row > r1 + MARGIN + 1
      ) {
        this.release(tile);
        this.tiles.delete(key);
      }
    }
    for (let row = r0 - MARGIN; row <= r1 + MARGIN; row += 1) {
      for (let column = c0 - MARGIN; column <= c1 + MARGIN; column += 1) {
        const key = `${column}:${row}`;
        if (!this.tiles.has(key)) {
          this.tiles.set(key, this.make(column, row));
        }
      }
    }
  }

  private make(column: number, row: number): Tile {
    const size = TILE / this.raster;
    const area = {
      x0: column * size,
      y0: row * size,
      x1: (column + 1) * size,
      y1: (row + 1) * size,
    };
    return { sheet: null, column, row, area, stale: area };
  }

  /** The tile's canvas, empty when it is new. */
  private open(tile: Tile): Ctx | null {
    if (tile.sheet) {
      return tile.sheet.ctx;
    }
    const canvas = this.spare.pop() ?? this.host.ownerDocument.createElement("canvas");
    // Setting the size clears a used one.
    canvas.width = TILE;
    canvas.height = TILE;
    const edge = TILE / this.ratio;
    canvas.style.cssText = `position:absolute;left:${tile.column * edge}px;top:${tile.row * edge}px;width:${edge}px;height:${edge}px`;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return null;
    }
    this.host.append(canvas);
    tile.sheet = { canvas, ctx };
    return ctx;
  }

  private release(tile: Tile): void {
    if (tile.sheet) {
      tile.sheet.canvas.remove();
      this.spare.push(tile.sheet.canvas);
      tile.sheet = null;
    }
  }

  /** Draws a stroke on top of what is there. Tiles waiting to be drawn will take it with the rest. */
  add(placed: PlacedStroke): void {
    const colour = this.source.colour(placed.stroke.ink);
    for (const tile of this.tiles.values()) {
      if (!boxesTouch(tile.area, placed.box)) {
        continue;
      }
      if (tile.stale !== null) {
        tile.stale = unionBox(tile.stale, placed.box);
        continue;
      }
      const ctx = this.open(tile);
      if (ctx) {
        this.at(tile, ctx, placed);
        drawStroke(ctx, placed.stroke, colour);
      }
    }
  }

  invalidate(area: Box | null): void {
    for (const tile of this.tiles.values()) {
      if (area === null) {
        tile.stale = tile.area;
      } else if (boxesTouch(tile.area, area)) {
        tile.stale = tile.stale ? unionBox(tile.stale, area) : area;
      }
    }
  }

  /** Draws what is stale in sight, then around it while there is time. Answers whether something is left. */
  flush(seen: Box, until: number): boolean {
    let left = false;
    for (const near of [true, false]) {
      for (const tile of this.tiles.values()) {
        if (tile.stale === null || boxesTouch(tile.area, seen) !== near) {
          continue;
        }
        if (!near && performance.now() >= until) {
          left = true;
          continue;
        }
        this.draw(tile);
      }
    }
    return left;
  }

  private at(tile: Tile, ctx: Ctx, placed: PlacedStroke): void {
    const r = this.raster;
    ctx.setTransform(r, 0, 0, r, placed.x * r - tile.column * TILE, placed.y * r - tile.row * TILE);
  }

  private draw(tile: Tile): void {
    const stale = tile.stale;
    tile.stale = null;
    if (!stale) {
      return;
    }
    // Whole pixels, one more all round: the edge of the cut must not show.
    const px = (v: number, from: number) => v * this.raster - from * TILE;
    const x0 = Math.max(0, Math.floor(px(stale.x0, tile.column)) - 1);
    const y0 = Math.max(0, Math.floor(px(stale.y0, tile.row)) - 1);
    const x1 = Math.min(TILE, Math.ceil(px(stale.x1, tile.column)) + 1);
    const y1 = Math.min(TILE, Math.ceil(px(stale.y1, tile.row)) + 1);
    if (x1 <= x0 || y1 <= y0) {
      return;
    }
    const whole = x0 === 0 && y0 === 0 && x1 === TILE && y1 === TILE;
    const area = {
      x0: (x0 + tile.column * TILE) / this.raster,
      y0: (y0 + tile.row * TILE) / this.raster,
      x1: (x1 + tile.column * TILE) / this.raster,
      y1: (y1 + tile.row * TILE) / this.raster,
    };
    const strokes = this.source.strokesIn(area);
    if (strokes.length === 0 && (whole || !tile.sheet)) {
      this.release(tile);
      return;
    }
    const ctx = this.open(tile);
    if (!ctx) {
      return;
    }
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    if (!whole) {
      ctx.beginPath();
      ctx.rect(x0, y0, x1 - x0, y1 - y0);
      ctx.clip();
    }
    ctx.clearRect(x0, y0, x1 - x0, y1 - y0);
    for (const placed of strokes) {
      this.at(tile, ctx, placed);
      drawStroke(ctx, placed.stroke, this.source.colour(placed.stroke.ink));
    }
    ctx.restore();
  }

  remove(): void {
    for (const tile of this.tiles.values()) {
      this.release(tile);
    }
    this.tiles.clear();
    this.host.remove();
  }
}

/**
 * The dry ink of the visible part, in tiles: moving the page moves the tiles, a new stroke is drawn on those it touches, and
 * only what changed is drawn again. While one zooms, the tiles of the old zoom stand in, scaled.
 */
export class InkLayer {
  private set: TileSet | null = null;
  private port: Viewport | null = null;
  private readonly spare: HTMLCanvasElement[] = [];
  /** How this layer is displaced against the page, for things being dragged. */
  private shift = { dx: 0, dy: 0, by: 1 };

  constructor(
    private readonly host: HTMLElement,
    private readonly source: InkSource,
  ) {}

  displace(dx: number, dy: number, by = 1): void {
    this.shift = { dx, dy, by };
  }

  /** `settled`: the zoom rests, so the tiles must be sharp. */
  show(port: Viewport, settled: boolean): void {
    this.port = port;
    const raster = port.view.scale * port.ratio;
    const now = this.set ? raster / this.set.raster : 0;
    if (!this.set || now > COARSEST || now < FINEST || (settled && now !== 1)) {
      this.set?.remove();
      this.set = new TileSet(raster, this.host, this.source, this.spare);
    }
    this.set.place(port, this.shift.dx, this.shift.dy, this.shift.by);
    this.spare.length = Math.min(this.spare.length, 24);
  }

  /** Draws what is in sight and must be drawn; the rest until `until`. Answers whether something is left. */
  flush(until = 0): boolean {
    if (!this.set || !this.port) {
      return false;
    }
    const { view, width, height } = this.port;
    const { dx, dy, by } = this.shift;
    const x0 = (view.x - dx) / by;
    const y0 = (view.y - dy) / by;
    return this.set.flush(
      { x0, y0, x1: x0 + width / view.scale / by, y1: y0 + height / view.scale / by },
      until,
    );
  }

  add(placed: PlacedStroke): void {
    this.set?.add(placed);
  }

  invalidate(area: Box | null): void {
    this.set?.invalidate(area === null ? null : growBox(area, 1));
  }

  remove(): void {
    this.set?.remove();
    this.set = null;
    this.spare.length = 0;
  }
}
