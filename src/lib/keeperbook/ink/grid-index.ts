import { type Box, boxesTouch } from "./geometry";

const CELL = 160;
/** Boxes over more cells than this are kept apart and looked at every time. */
const MOST_CELLS = 256;

/** Finds what lies in a part of the page without looking at every element. */
export class GridIndex {
  private readonly boxes = new Map<string, Box>();
  private readonly cells = new Map<number, Set<string>>();
  private readonly large = new Set<string>();

  get size(): number {
    return this.boxes.size;
  }

  box(id: string): Box | undefined {
    return this.boxes.get(id);
  }

  clear(): void {
    this.boxes.clear();
    this.cells.clear();
    this.large.clear();
  }

  set(id: string, box: Box): void {
    this.delete(id);
    this.boxes.set(id, box);
    const keys = this.keys(box);
    if (keys === null) {
      this.large.add(id);
      return;
    }
    for (const key of keys) {
      const cell = this.cells.get(key);
      if (cell) {
        cell.add(id);
      } else {
        this.cells.set(key, new Set([id]));
      }
    }
  }

  delete(id: string): void {
    const box = this.boxes.get(id);
    if (!box) {
      return;
    }
    this.boxes.delete(id);
    if (this.large.delete(id)) {
      return;
    }
    for (const key of this.keys(box) ?? []) {
      this.cells.get(key)?.delete(id);
    }
  }

  /** Ids of everything whose box touches the given one, in no order. */
  query(box: Box): Set<string> {
    const found = new Set<string>();
    const take = (id: string) => {
      const own = this.boxes.get(id);
      if (own && boxesTouch(own, box)) {
        found.add(id);
      }
    };
    const keys = this.keys(box);
    if (keys === null) {
      for (const id of this.boxes.keys()) {
        take(id);
      }
      return found;
    }
    for (const key of keys) {
      for (const id of this.cells.get(key) ?? []) {
        take(id);
      }
    }
    for (const id of this.large) {
      take(id);
    }
    return found;
  }

  private keys(box: Box): number[] | null {
    const c0 = Math.floor(box.x0 / CELL);
    const c1 = Math.floor(box.x1 / CELL);
    const r0 = Math.floor(box.y0 / CELL);
    const r1 = Math.floor(box.y1 / CELL);
    if (!((c1 - c0 + 1) * (r1 - r0 + 1) <= MOST_CELLS)) {
      return null;
    }
    const keys: number[] = [];
    for (let r = r0; r <= r1; r += 1) {
      for (let c = c0; c <= c1; c += 1) {
        keys.push(r * 4096 + c + 2048);
      }
    }
    return keys;
  }
}
