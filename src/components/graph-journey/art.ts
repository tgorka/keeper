/**
 * The journey's art (RJ/AD-9, INV-15): the AVIF and WebP files of `src/assets/graph-journey/`,
 * reached only from this lazy chunk. PNG fallbacks are never imported, so Vite emits none (WebKit
 * on every target decodes AVIF and WebP), and the calico is not imported until it has a place on
 * the map (journey E02 S5). File names are `<name>.<width>.<format>` (`scripts/journey-art.sh`).
 */
// Through the `@/` alias, not `/src/…`: a root-absolute glob is read from Vite's root, which is
// `web-extension/` in the keeper web extension's build, and would find no art there.
const FILES = import.meta.glob<string>(
  [
    "@/assets/graph-journey/*.avif",
    "@/assets/graph-journey/*.webp",
    "!@/assets/graph-journey/calico-*",
  ],
  { eager: true, query: "?url", import: "default" },
);

export type ArtFormat = "avif" | "webp";

export interface ArtVariant {
  width: number;
  format: ArtFormat;
  url: string;
}

const BY_NAME = new Map<string, ArtVariant[]>();
for (const [path, url] of Object.entries(FILES)) {
  const match = /\/([a-z-]+)\.(\d+)\.(avif|webp)$/.exec(path);
  if (match === null) continue;
  const variants = BY_NAME.get(match[1]) ?? [];
  variants.push({ width: Number(match[2]), format: match[3] as ArtFormat, url });
  BY_NAME.set(match[1], variants);
}
for (const variants of BY_NAME.values()) variants.sort((a, b) => a.width - b.width);

/** An image's sources: one `srcset` per format, widest last, and the WebP fallback's URL. */
export interface ArtSources {
  avif: string;
  webp: string;
  fallback: string;
}

/** The sources of art `name`, or `null` when the folder has none by that name. */
export function artSources(name: string): ArtSources | null {
  const variants = BY_NAME.get(name);
  if (variants === undefined) return null;
  const srcset = (format: ArtFormat) =>
    variants
      .filter((variant) => variant.format === format)
      .map((variant) => `${variant.url} ${variant.width}w`)
      .join(", ");
  const webp = variants.filter((variant) => variant.format === "webp");
  const fallback = webp[webp.length - 1]?.url ?? "";
  return { avif: srcset("avif"), webp: srcset("webp"), fallback };
}

const preloaded = new Set<string>();

/**
 * Start fetching a landscape before the person travels to it (RJ/AD-9 delivery): its widest AVIF,
 * the variant the `<picture>` picks on every target.
 */
export function preloadArt(name: string): void {
  if (preloaded.has(name) || typeof Image === "undefined") return;
  const variants = BY_NAME.get(name)?.filter((variant) => variant.format === "avif");
  const widest = variants?.[variants.length - 1];
  if (widest === undefined) return;
  preloaded.add(name);
  const image = new Image();
  image.decoding = "async";
  image.src = widest.url;
}
