/**
 * The journey art's pixel work (RJ/AD-9; journey E02 S1): slicing the thread's sprite sheets,
 * defringing the cut-outs, trimming them to their alpha bounds, resampling, and the halo bound the
 * asset check holds every cut-out to.
 *
 * Pure functions over decoded RGBA (`scripts/lib/png-alpha.ts`), so the derivation
 * (`scripts/journey-art.ts`), its tests and `check:art-provenance` measure the same pixels the same
 * way. No npm image dependency: encoding to AVIF and WebP is `avifenc` and `cwebp`, outside this
 * module.
 *
 * The art itself is never repainted, recoloured or regenerated here. What changes is the matte
 * residue the generator left around each object: pixels under 8/255 alpha whose colour is pure
 * red, green or yellow (the halos), the one-pixel antialiased rim, and the colour of rim pixels,
 * which is taken from the solid art beside them.
 */
import type { Png } from "./png-alpha";

/** Alpha below this is the generator's matte residue, not art: at most 3 % opacity, and where the halos live. */
export const NOISE_FLOOR = 8;
/** Alpha at or above this is solid art whose colour a rim pixel may borrow. */
export const SOLID = 240;
/** How far from transparency a pixel counts as rim, for colour decontamination (Chebyshev, px). */
export const EDGE_REACH = 2;
/** How far the edge colour is carried under fully transparent pixels, so lossy chroma never pulls in black or a halo. */
export const BLEED = 4;

/**
 * The halo hue bound: an edge pixel this vivid, of any hue, is matte residue, not art.
 *
 * HSV saturation and value, measured on the sources (2026-12-19): of the 16,330 edge pixels of the
 * fifteen sliced cut-outs at saturation ≥ 0.8 and value ≥ 150, 16,256 are at or above this bound,
 * nearly all pure red, green or yellow under 8/255 alpha; after {@link defringe} none is. The
 * nearest art is the outcrops' scarlet maple and the floor's golden grass at saturation 0.80–0.81,
 * which the bound leaves alone.
 */
export const HALO = { saturation: 0.9, value: 150 } as const;

/** One sprite sheet and the names of its cells, row-major. */
export interface SheetSpec {
  source: string;
  kind: "boulder" | "floor" | "calico";
  cols: number;
  rows: number;
  names: readonly string[];
}

/** The four sheets: eight boulders (four river rocks, four outcrops), four floor strips, three calico poses. */
export const SHEETS: readonly SheetSpec[] = [
  {
    source: "river-rocks.png",
    kind: "boulder",
    cols: 2,
    rows: 2,
    names: ["rock-water", "rock-fern", "rock-lichen", "rock-grass"],
  },
  {
    source: "outcrops.png",
    kind: "boulder",
    cols: 2,
    rows: 2,
    names: ["outcrop-water", "outcrop-pine", "outcrop-rust", "outcrop-maple"],
  },
  {
    source: "forest-floor.png",
    kind: "floor",
    cols: 2,
    rows: 2,
    names: ["floor-pine", "floor-fern", "floor-leaves", "floor-lichen"],
  },
  {
    source: "calico.png",
    kind: "calico",
    cols: 3,
    rows: 1,
    names: ["calico-back", "calico-look", "calico-loaf"],
  },
];

/** The three landscapes, one per depth (RJ/AD-9). */
export const LANDSCAPES = [
  { source: "bend.png", name: "bend" },
  { source: "bridge.png", name: "bridge" },
  { source: "falls.png", name: "falls" },
] as const;

/** Whole-canvas alpha sprites (defringed without trimming so sprite cell coordinates stay exact). */
export const SPRITES = [
  { source: "spike-poses.png", name: "spike-poses" },
  { source: "spike-walk.png", name: "spike-walk" },
  { source: "spike-leap.png", name: "spike-leap" },
  { source: "spike-pine.png", name: "spike-pine" },
] as const;

/** Landscape widths: AVIF and WebP at both, PNG at the first only. */
export const LANDSCAPE_WIDTHS = [1672, 1024] as const;

const rgba = (width: number, height: number): Png => ({
  width,
  height,
  pixels: new Uint8Array(width * height * 4),
  colourType: 6,
});

/** A rectangle of a raster, copied. */
export function crop(png: Png, x: number, y: number, width: number, height: number): Png {
  const out = rgba(width, height);
  for (let row = 0; row < height; row++) {
    const from = ((y + row) * png.width + x) * 4;
    out.pixels.set(png.pixels.subarray(from, from + width * 4), row * width * 4);
  }
  return out;
}

/** One cell of a sheet, before any cleanup. */
export interface Cell {
  name: string;
  x: number;
  y: number;
  png: Png;
}

/**
 * Cut a sheet into its grid cells. The prompts asked for a strict grid with transparent gutters, so
 * the cut lines must cross no art: a pixel at or above {@link NOISE_FLOOR} on a cut line throws,
 * naming it, rather than slicing an object in two.
 */
export function sliceGrid(sheet: Png, spec: SheetSpec): Cell[] {
  if (spec.names.length !== spec.cols * spec.rows) {
    throw new Error(
      `${spec.source}: ${spec.names.length} names for ${spec.cols}×${spec.rows} cells`,
    );
  }
  const xs = Array.from({ length: spec.cols + 1 }, (_, i) =>
    Math.round((i * sheet.width) / spec.cols),
  );
  const ys = Array.from({ length: spec.rows + 1 }, (_, i) =>
    Math.round((i * sheet.height) / spec.rows),
  );
  const alpha = (x: number, y: number) => sheet.pixels[(y * sheet.width + x) * 4 + 3];
  for (const x of xs.slice(1, -1)) {
    for (let y = 0; y < sheet.height; y++) {
      if (alpha(x, y) >= NOISE_FLOOR) {
        throw new Error(`${spec.source}: the cut at x=${x} crosses art at y=${y}`);
      }
    }
  }
  for (const y of ys.slice(1, -1)) {
    for (let x = 0; x < sheet.width; x++) {
      if (alpha(x, y) >= NOISE_FLOOR) {
        throw new Error(`${spec.source}: the cut at y=${y} crosses art at x=${x}`);
      }
    }
  }
  const cells: Cell[] = [];
  for (let row = 0; row < spec.rows; row++) {
    for (let col = 0; col < spec.cols; col++) {
      const x = xs[col];
      const y = ys[row];
      cells.push({
        name: spec.names[row * spec.cols + col],
        x,
        y,
        png: crop(sheet, x, y, xs[col + 1] - x, ys[row + 1] - y),
      });
    }
  }
  return cells;
}

/**
 * Remove the matte residue and the rim's contamination:
 *
 * 1. alpha under {@link NOISE_FLOOR} becomes 0 (the halos);
 * 2. alpha is eroded by one pixel (the minimum over each 3×3 neighbourhood, outside the raster
 *    counting as transparent);
 * 3. each remaining partly transparent pixel within {@link EDGE_REACH} of transparency takes the
 *    mean colour of the solid pixels (alpha ≥ {@link SOLID}) within the same reach, when it has any;
 * 4. fully transparent pixels carry the nearest visible colour for {@link BLEED} pixels and black
 *    beyond, so a lossy encoder's chroma never drags a halo or black back into the rim.
 */
export function defringe(png: Png): Png {
  const { width: w, height: h, pixels: src } = png;
  const n = w * h;
  const floored = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    const a = src[i * 4 + 3];
    floored[i] = a < NOISE_FLOOR ? 0 : a;
  }
  const alpha = new Uint8Array(n);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      let min = 255;
      for (let dy = -1; dy <= 1 && min > 0; dy++) {
        for (let dx = -1; dx <= 1; dx++) {
          const nx = x + dx;
          const ny = y + dy;
          const a = nx < 0 || ny < 0 || nx >= w || ny >= h ? 0 : floored[ny * w + nx];
          if (a < min) min = a;
        }
      }
      alpha[y * w + x] = min;
    }
  }
  const out = rgba(w, h);
  const px = out.pixels;
  px.set(src);
  for (let i = 0; i < n; i++) px[i * 4 + 3] = alpha[i];

  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const a = alpha[y * w + x];
      if (a === 0 || a >= SOLID) continue;
      let nearClear = false;
      let r = 0;
      let g = 0;
      let b = 0;
      let count = 0;
      for (let dy = -EDGE_REACH; dy <= EDGE_REACH; dy++) {
        for (let dx = -EDGE_REACH; dx <= EDGE_REACH; dx++) {
          const nx = x + dx;
          const ny = y + dy;
          if (nx < 0 || ny < 0 || nx >= w || ny >= h) {
            nearClear = true;
            continue;
          }
          const j = ny * w + nx;
          const na = alpha[j];
          if (na === 0) nearClear = true;
          else if (na >= SOLID) {
            r += src[j * 4];
            g += src[j * 4 + 1];
            b += src[j * 4 + 2];
            count++;
          }
        }
      }
      if (nearClear && count > 0) {
        const i = (y * w + x) * 4;
        px[i] = Math.round(r / count);
        px[i + 1] = Math.round(g / count);
        px[i + 2] = Math.round(b / count);
      }
    }
  }

  const coloured = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    if (alpha[i] > 0) coloured[i] = 1;
    else {
      px[i * 4] = 0;
      px[i * 4 + 1] = 0;
      px[i * 4 + 2] = 0;
    }
  }
  for (let pass = 0; pass < BLEED; pass++) {
    const next: number[] = [];
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const i = y * w + x;
        if (coloured[i]) continue;
        let r = 0;
        let g = 0;
        let b = 0;
        let count = 0;
        for (let dy = -1; dy <= 1; dy++) {
          for (let dx = -1; dx <= 1; dx++) {
            const nx = x + dx;
            const ny = y + dy;
            if (nx < 0 || ny < 0 || nx >= w || ny >= h) continue;
            const j = ny * w + nx;
            if (!coloured[j]) continue;
            r += px[j * 4];
            g += px[j * 4 + 1];
            b += px[j * 4 + 2];
            count++;
          }
        }
        if (count > 0) {
          px[i * 4] = Math.round(r / count);
          px[i * 4 + 1] = Math.round(g / count);
          px[i * 4 + 2] = Math.round(b / count);
          next.push(i);
        }
      }
    }
    for (const i of next) coloured[i] = 1;
  }
  return out;
}

/** The inclusive bounds of the pixels with any alpha, or `null` for an empty raster. */
export function alphaBounds(png: Png): { x0: number; y0: number; x1: number; y1: number } | null {
  let x0 = png.width;
  let y0 = png.height;
  let x1 = -1;
  let y1 = -1;
  for (let y = 0; y < png.height; y++) {
    for (let x = 0; x < png.width; x++) {
      if (png.pixels[(y * png.width + x) * 4 + 3] === 0) continue;
      if (x < x0) x0 = x;
      if (x > x1) x1 = x;
      if (y < y0) y0 = y;
      if (y > y1) y1 = y;
    }
  }
  return x1 < 0 ? null : { x0, y0, x1, y1 };
}

/** Crop to the alpha bounds; an empty cell throws. */
export function trim(png: Png, name: string): Png {
  const bounds = alphaBounds(png);
  if (bounds === null) throw new Error(`${name}: nothing left after defringe`);
  return crop(png, bounds.x0, bounds.y0, bounds.x1 - bounds.x0 + 1, bounds.y1 - bounds.y0 + 1);
}

/** Per output index, the source indices it covers and their weights (area coverage, summing to 1). */
function coverage(from: number, to: number): { index: number[]; weight: number[] }[] {
  const scale = from / to;
  return Array.from({ length: to }, (_, o) => {
    const start = o * scale;
    const end = (o + 1) * scale;
    const index: number[] = [];
    const weight: number[] = [];
    for (let s = Math.floor(start); s < Math.min(from, Math.ceil(end)); s++) {
      const part = Math.min(end, s + 1) - Math.max(start, s);
      if (part > 0) {
        index.push(s);
        weight.push(part / scale);
      }
    }
    return { index, weight };
  });
}

/**
 * Downsample by area averaging, with colour weighted by alpha so transparent pixels never darken
 * an edge. Where an output pixel has no alpha at all it keeps the plain mean colour (the bleed).
 */
export function resize(png: Png, width: number, height: number): Png {
  if (width > png.width || height > png.height) {
    throw new Error(`resize only shrinks: ${png.width}×${png.height} → ${width}×${height}`);
  }
  const { width: w, height: h, pixels: src } = png;
  // Seven channels: r·a, g·a, b·a, a, r, g, b.
  const horizontal = new Float64Array(width * h * 7);
  const cols = coverage(w, width);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < width; x++) {
      const { index, weight } = cols[x];
      const o = (y * width + x) * 7;
      for (let k = 0; k < index.length; k++) {
        const i = (y * w + index[k]) * 4;
        const a = src[i + 3] * weight[k];
        horizontal[o] += src[i] * a;
        horizontal[o + 1] += src[i + 1] * a;
        horizontal[o + 2] += src[i + 2] * a;
        horizontal[o + 3] += a;
        horizontal[o + 4] += src[i] * weight[k];
        horizontal[o + 5] += src[i + 1] * weight[k];
        horizontal[o + 6] += src[i + 2] * weight[k];
      }
    }
  }
  const out = rgba(width, height);
  const rows = coverage(h, height);
  const sum = new Float64Array(7);
  for (let y = 0; y < height; y++) {
    const { index, weight } = rows[y];
    for (let x = 0; x < width; x++) {
      sum.fill(0);
      for (let k = 0; k < index.length; k++) {
        const o = (index[k] * width + x) * 7;
        for (let c = 0; c < 7; c++) sum[c] += horizontal[o + c] * weight[k];
      }
      const i = (y * width + x) * 4;
      const a = sum[3];
      const clamp = (v: number) => Math.max(0, Math.min(255, Math.round(v)));
      out.pixels[i + 3] = clamp(a);
      if (out.pixels[i + 3] > 0 && a > 0) {
        out.pixels[i] = clamp(sum[0] / a);
        out.pixels[i + 1] = clamp(sum[1] / a);
        out.pixels[i + 2] = clamp(sum[2] / a);
      } else {
        out.pixels[i] = clamp(sum[4]);
        out.pixels[i + 1] = clamp(sum[5]);
        out.pixels[i + 2] = clamp(sum[6]);
      }
    }
  }
  return out;
}

/** Whether a colour is as vivid as matte residue ({@link HALO}). */
export function isHaloColour(r: number, g: number, b: number): boolean {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  return max >= HALO.value && (max - min) / max >= HALO.saturation;
}

/** One edge pixel past the halo bound. */
export interface HaloPixel {
  x: number;
  y: number;
  rgba: [number, number, number, number];
}

/**
 * The edge pixels past the halo bound. An edge pixel is visible (alpha > 0) and either partly
 * transparent (alpha < 128) or beside transparency (an 8-neighbour at alpha 0, or the raster's
 * border).
 */
export function haloPixels(png: Png): HaloPixel[] {
  const { width: w, height: h, pixels: px } = png;
  const alphaAt = (x: number, y: number) =>
    x < 0 || y < 0 || x >= w || y >= h ? 0 : px[(y * w + x) * 4 + 3];
  const found: HaloPixel[] = [];
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4;
      const a = px[i + 3];
      if (a === 0) continue;
      let edge = a < 128;
      for (let dy = -1; dy <= 1 && !edge; dy++) {
        for (let dx = -1; dx <= 1 && !edge; dx++) {
          if (alphaAt(x + dx, y + dy) === 0) edge = true;
        }
      }
      if (edge && isHaloColour(px[i], px[i + 1], px[i + 2])) {
        found.push({ x, y, rgba: [px[i], px[i + 1], px[i + 2], a] });
      }
    }
  }
  return found;
}

/** A cut-out derived from its sheet: sliced, defringed, trimmed. */
export interface Cutout {
  name: string;
  kind: SheetSpec["kind"];
  source: string;
  png: Png;
}

/** Slice, defringe and trim every cell of a sheet. */
export function deriveCutouts(sheet: Png, spec: SheetSpec): Cutout[] {
  return sliceGrid(sheet, spec).map((cell) => ({
    name: cell.name,
    kind: spec.kind,
    source: spec.source,
    png: trim(defringe(cell.png), cell.name),
  }));
}

/** The half-size variant's dimensions: each side halved and rounded, never below one pixel. */
export const half = (png: { width: number; height: number }) => ({
  width: Math.max(1, Math.round(png.width / 2)),
  height: Math.max(1, Math.round(png.height / 2)),
});

/** A landscape's height at a width, keeping the source's aspect ratio. */
export const scaledHeight = (png: Png, width: number) =>
  Math.max(1, Math.round((png.height * width) / png.width));

// ---------------------------------------------------------------------------
// Where the art lives, and what the derivation must produce (E02-REQ-04).
// ---------------------------------------------------------------------------

/** The sources, both prompts files and `PROVENANCE.md` (not bundled). */
export const SOURCE_DIR = "design/art/graph-journey";
/** The derived files and `assets.json`, imported only by the journey chunk (INV-15). */
export const ASSET_DIR = "src/assets/graph-journey";
/** The manifest's name inside {@link ASSET_DIR}. */
export const MANIFEST = "assets.json";
/** The provenance record's name inside {@link SOURCE_DIR}. */
export const PROVENANCE = "PROVENANCE.md";

/** Every source file the derivation reads: three landscapes, four sheets and four Spike sprites. */
export const SOURCES: readonly string[] = [
  ...LANDSCAPES.map((landscape) => landscape.source),
  ...SHEETS.map((sheet) => sheet.source),
  ...SPRITES.map((sprite) => sprite.source),
];

export type AssetKind = "landscape" | SheetSpec["kind"] | "sprite";
export type AssetFormat = "avif" | "webp" | "png";
/** Landscapes come at fixed widths; cut-outs at their trimmed natural size and at half of it. */
export type AssetVariant = "1672" | "1024" | "natural" | "half";

/** One derived file as `assets.json` lists it. */
export interface ManifestRow {
  /** `<name>.<width>.<format>`, relative to {@link ASSET_DIR}. */
  file: string;
  name: string;
  kind: AssetKind;
  format: AssetFormat;
  variant: AssetVariant;
  width: number;
  height: number;
  bytes: number;
  sha256: string;
  /** The source's file name inside {@link SOURCE_DIR}. */
  source: string;
  sourceSha256: string;
}

export interface Manifest {
  /** The command that wrote it. */
  generator: string;
  /** The encoders' own version lines, so a different encoder shows as a diff here. */
  encoders: { avifenc: string; cwebp: string };
  files: ManifestRow[];
}

/** One file the derivation must produce, before its size is known. */
export interface ExpectedAsset {
  name: string;
  kind: AssetKind;
  format: AssetFormat;
  variant: AssetVariant;
  source: string;
}

/**
 * The derived set: per landscape AVIF and WebP at 1672 and 1024 and PNG at 1672; per cut-out AVIF
 * and WebP at natural and half size and PNG at natural size.
 */
export function expectedAssets(): ExpectedAsset[] {
  const out: ExpectedAsset[] = [];
  for (const { name, source } of LANDSCAPES) {
    for (const format of ["avif", "webp"] as const) {
      for (const width of LANDSCAPE_WIDTHS) {
        out.push({ name, kind: "landscape", format, variant: `${width}`, source });
      }
    }
    out.push({ name, kind: "landscape", format: "png", variant: "1672", source });
  }
  for (const sheet of SHEETS) {
    for (const name of sheet.names) {
      for (const format of ["avif", "webp"] as const) {
        for (const variant of ["natural", "half"] as const) {
          out.push({ name, kind: sheet.kind, format, variant, source: sheet.source });
        }
      }
      out.push({ name, kind: sheet.kind, format: "png", variant: "natural", source: sheet.source });
    }
  }
  for (const { name, source } of SPRITES) {
    for (const format of ["avif", "webp", "png"] as const) {
      out.push({ name, kind: "sprite", format, variant: "natural", source });
    }
  }
  return out;
}

/** The file name of a variant: `<name>.<width>.<format>` (spine, Consistency conventions). */
export const assetFile = (name: string, width: number, format: AssetFormat) =>
  `${name}.${width}.${format}`;

/**
 * The first scene, an upper bound until S2's `slots.json` names the slots: the bend at 1672, all
 * eight boulders, the four floor strips and Spike's sprite sheets at natural size.
 */
export const FIRST_SCENE = {
  landscape: { name: "bend", variant: "1672" },
  cutouts: [
    ...SHEETS.filter((sheet) => sheet.kind !== "calico").flatMap((sheet) => sheet.names),
    ...SPRITES.map((sprite) => sprite.name),
  ],
} as const;

/** The first scene's bytes in one format, from the manifest; a missing row throws. */
export function firstSceneBytes(manifest: Manifest, format: "avif" | "webp"): number {
  const pick = (name: string, variant: AssetVariant) => {
    const rows = manifest.files.filter(
      (candidate) =>
        candidate.name === name && candidate.variant === variant && candidate.format === format,
    );
    if (rows.length !== 1) {
      throw new Error(
        `${MANIFEST}: ${rows.length === 0 ? "no" : `${rows.length}`} ${format} ${variant} row${rows.length === 1 ? "" : "s"} for ${name}, expected exactly one`,
      );
    }
    return rows[0].bytes;
  };
  return (
    pick(FIRST_SCENE.landscape.name, FIRST_SCENE.landscape.variant) +
    FIRST_SCENE.cutouts.reduce((sum, name) => sum + pick(name, "natural"), 0)
  );
}

/** The derived set's bytes, PNG fallbacks excluded (the spine's 6 MB budget). */
export const derivedBytes = (manifest: Manifest) =>
  manifest.files.filter((row) => row.format !== "png").reduce((sum, row) => sum + row.bytes, 0);

/**
 * The sha256 table of `PROVENANCE.md`: every table row whose first cell is a backticked `.png`
 * name and which carries a backticked 64-hex digest. A name listed twice with two digests throws.
 */
export function provenanceHashes(markdown: string): Map<string, string> {
  const hashes = new Map<string, string>();
  for (const line of markdown.split("\n")) {
    const row = /^\|\s*`([A-Za-z0-9._-]+\.png)`\s*\|(.*)$/.exec(line);
    if (row === null) continue;
    const digest = /`([0-9a-f]{64})`/.exec(row[2]);
    if (digest === null) continue;
    const known = hashes.get(row[1]);
    if (known !== undefined && known !== digest[1]) {
      throw new Error(`${PROVENANCE}: ${row[1]} is listed with two sha256 digests`);
    }
    hashes.set(row[1], digest[1]);
  }
  return hashes;
}

/** The container a file's magic bytes name, or `null` when it is none of the three. */
export function imageFormat(bytes: Uint8Array): AssetFormat | null {
  const ascii = (at: number, length: number) =>
    String.fromCharCode(...bytes.subarray(at, at + length));
  if (bytes.length >= 8 && bytes[0] === 0x89 && ascii(1, 3) === "PNG") return "png";
  if (bytes.length >= 12 && ascii(0, 4) === "RIFF" && ascii(8, 4) === "WEBP") return "webp";
  if (bytes.length >= 12 && ascii(4, 4) === "ftyp" && ascii(8, 4) === "avif") return "avif";
  return null;
}

/**
 * Width and height read from a PNG, WebP or AVIF header, so the manifest's sizes are checked
 * against the bytes rather than trusted. `null` when the header is not one of the three.
 */
export function imageSize(bytes: Uint8Array): { width: number; height: number } | null {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const ascii = (at: number, length: number) =>
    String.fromCharCode(...bytes.subarray(at, at + length));
  if (bytes.length >= 24 && bytes[0] === 0x89 && ascii(1, 3) === "PNG") {
    return { width: view.getUint32(16), height: view.getUint32(20) };
  }
  if (bytes.length >= 30 && ascii(0, 4) === "RIFF" && ascii(8, 4) === "WEBP") {
    const kind = ascii(12, 4);
    const u24 = (at: number) => bytes[at] | (bytes[at + 1] << 8) | (bytes[at + 2] << 16);
    if (kind === "VP8X") return { width: u24(24) + 1, height: u24(27) + 1 };
    if (kind === "VP8L") {
      const bits = view.getUint32(21, true);
      return { width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 };
    }
    if (kind === "VP8 ") {
      return {
        width: view.getUint16(26, true) & 0x3fff,
        height: view.getUint16(28, true) & 0x3fff,
      };
    }
    return null;
  }
  if (bytes.length >= 12 && ascii(4, 4) === "ftyp" && ascii(8, 4) === "avif") {
    // The first `ispe` property is the primary item's (the colour plane; alpha shares its size).
    for (let at = 12; at + 16 <= bytes.length; at++) {
      if (bytes[at] === 0x69 && ascii(at, 4) === "ispe") {
        return { width: view.getUint32(at + 8), height: view.getUint32(at + 12) };
      }
    }
  }
  return null;
}
