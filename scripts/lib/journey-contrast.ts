/**
 * The river map's label contrast, measured on the derived art (journey E02 S5; E02-REQ-45, OKR-7,
 * RJ/AD-12): every word on the map is cream ink on a scrim over the art, and the scrim a slot names
 * (`slots.json`) must keep that ink at 4.5:1 or more over the brightest pixel under the label.
 *
 * A pixel is composited as the view stacks it (river.css; EXPERIENCE.md › Art and layering):
 *
 *   landscape (the 1672 px PNG) · Chart's shade (`--river-scrim-strong`, normal) · the light
 *   (multiplied; Soft shade spares the open water and the lit windows, as its mask does, taken
 *   hard-edged) · every lantern's glow at its lit worst case (screen-blended, river.css
 *   `.journey-lantern[data-lit]`) · the slot's cut-out (its alpha, at the slot's box) · the
 *   label's scrim (normal)
 *
 * The mask's feather leaves pixels just outside the polygon partly unshaded, which the hard edge
 * does not model; Original, with no overlay at all, bounds both shaded lights from above, and is
 * measured too.
 *
 * and the label's box is the most it may be (`LABEL_MAX_WIDTH` of its stone wide,
 * `LABEL_MAX_HEIGHT` of the stage tall), so a shorter label only sits over fewer of the pixels
 * measured. Pure functions over decoded RGBA (`png-alpha.ts`); the colours are read from
 * `src/index.css`, so the tokens and the measurement cannot drift apart.
 */
import type { Png } from "./png-alpha";

export type Rgb = [number, number, number];

/** A colour with alpha, its channels 0–255 and its alpha 0–1. */
export interface Rgba {
  rgb: Rgb;
  alpha: number;
}

/** The token `--<name>` of `css`'s first theme block, as a colour (hex or `rgba()`). */
export function readToken(css: string, name: string): Rgba {
  const match = new RegExp(`--${name}:\\s*([^;]+);`).exec(css);
  if (match === null) throw new Error(`no token --${name}`);
  const value = match[1].trim();
  const hex = /^#([0-9a-f]{6})$/i.exec(value);
  if (hex !== null) {
    const n = Number.parseInt(hex[1], 16);
    return { rgb: [(n >> 16) & 255, (n >> 8) & 255, n & 255], alpha: 1 };
  }
  const rgba = /^rgba\(\s*([\d.]+),\s*([\d.]+),\s*([\d.]+),\s*([\d.]+)\s*\)$/.exec(value);
  if (rgba === null) throw new Error(`--${name} is neither a hex nor an rgba(): ${value}`);
  return {
    rgb: [Number(rgba[1]), Number(rgba[2]), Number(rgba[3])],
    alpha: Number(rgba[4]),
  };
}

const linear = (c: number) => {
  const v = c / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
};

/** WCAG 2.1 relative luminance. */
export function luminance([r, g, b]: Rgb): number {
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

/** WCAG 2.1 contrast ratio. */
export function contrast(a: Rgb, b: Rgb): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** `top` over `under`, normal blending. */
export function over(under: Rgb, top: Rgba): Rgb {
  const a = top.alpha;
  return [
    top.rgb[0] * a + under[0] * (1 - a),
    top.rgb[1] * a + under[1] * (1 - a),
    top.rgb[2] * a + under[2] * (1 - a),
  ];
}

/** `top` multiplied over `under` (`mix-blend-mode: multiply` of a translucent layer). */
export function multiply(under: Rgb, top: Rgba): Rgb {
  const a = top.alpha;
  return [
    under[0] * (1 - a + (a * top.rgb[0]) / 255),
    under[1] * (1 - a + (a * top.rgb[1]) / 255),
    under[2] * (1 - a + (a * top.rgb[2]) / 255),
  ];
}

/** A rectangle in art pixels. */
export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** The light over the landscape: a colour multiplied, and where it is masked out (art pixels). */
export interface LightLayer {
  colour: Rgba;
  /** Whether the light spares the pixel at (x, y): Soft shade's open water and windows. */
  spares?(x: number, y: number): boolean;
}

/**
 * A lantern's glow at its lit worst case, in art pixels: river.css draws it `r` × 2 wide, scaled
 * 1.45 when lit, at opacity 1, `radial-gradient(closest-side, lantern, lantern 35 % at 40 %,
 * transparent)`, screen-blended over what is under it.
 */
export interface Glow {
  x: number;
  y: number;
  /** The lit radius: the gradient's closest side. */
  radius: number;
  colour: Rgb;
}

/** The glow gradient's alpha at `t` of its radius: 1 at the centre, 0.35 at 40 %, 0 at the edge. */
export function glowAlpha(t: number): number {
  if (t <= 0.4) return 1 - 0.65 * (t / 0.4);
  if (t < 1) return 0.35 * (1 - (t - 0.4) / 0.6);
  return 0;
}

/** `top` at alpha `a` screen-blended over `under`. */
export function screen(under: Rgb, top: Rgb, a: number): Rgb {
  return [
    under[0] + (a * top[0] * (255 - under[0])) / 255,
    under[1] + (a * top[1] * (255 - under[1])) / 255,
    under[2] + (a * top[2] * (255 - under[2])) / 255,
  ];
}

/** One label to measure. */
export interface LabelSample {
  landscape: Png;
  /** Chart's darkened bend: a colour laid over the landscape before the light. */
  shade?: Rgba;
  light: LightLayer | null;
  /** The lanterns' glows, over the light and under the stones. */
  glows?: readonly Glow[];
  cutout?: { png: Png; box: Box };
  scrim: Rgba;
  label: Box;
}

/** The brightest composited pixel under the label, and the ink's contrast over it. */
export function sampleLabel(sample: LabelSample, ink: Rgb): { brightest: Rgb; ratio: number } {
  const { landscape, shade, light, glows = [], cutout, scrim, label } = sample;
  const x0 = Math.max(0, Math.floor(label.left));
  const y0 = Math.max(0, Math.floor(label.top));
  const x1 = Math.min(landscape.width, Math.ceil(label.left + label.width));
  const y1 = Math.min(landscape.height, Math.ceil(label.top + label.height));
  let brightest: Rgb = [0, 0, 0];
  let most = -1;
  for (let y = y0; y < y1; y += 1) {
    for (let x = x0; x < x1; x += 1) {
      const i = (y * landscape.width + x) * 4;
      let c: Rgb = [landscape.pixels[i], landscape.pixels[i + 1], landscape.pixels[i + 2]];
      if (shade !== undefined) c = over(c, shade);
      if (light !== null && light.spares?.(x + 0.5, y + 0.5) !== true) {
        c = multiply(c, light.colour);
      }
      for (const glow of glows) {
        const a = glowAlpha(Math.hypot(x + 0.5 - glow.x, y + 0.5 - glow.y) / glow.radius);
        if (a > 0) c = screen(c, glow.colour, a);
      }
      if (cutout !== undefined) {
        const { png, box } = cutout;
        const u = Math.floor(((x + 0.5 - box.left) / box.width) * png.width);
        const v = Math.floor(((y + 0.5 - box.top) / box.height) * png.height);
        if (u >= 0 && v >= 0 && u < png.width && v < png.height) {
          const j = (v * png.width + u) * 4;
          c = over(c, {
            rgb: [png.pixels[j], png.pixels[j + 1], png.pixels[j + 2]],
            alpha: png.pixels[j + 3] / 255,
          });
        }
      }
      c = over(c, scrim);
      const l = luminance(c);
      if (l > most) {
        most = l;
        brightest = c;
      }
    }
  }
  return { brightest, ratio: contrast(ink, brightest) };
}

/** Whether (x, y) is inside `polygon` (even-odd), all in one unit. */
export function insidePolygon(x: number, y: number, polygon: readonly (readonly number[])[]) {
  let inside = false;
  for (let i = 0, j = polygon.length - 1; i < polygon.length; j = i, i += 1) {
    const [xi, yi] = polygon[i];
    const [xj, yj] = polygon[j];
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}
