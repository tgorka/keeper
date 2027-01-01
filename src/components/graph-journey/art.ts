import { platformStore } from "@/lib/stores/platform";

/**
 * The journey's art (RJ/AD-9, INV-15): the AVIF and WebP files of `src/assets/graph-journey/`,
 * reached only from this lazy chunk. PNG fallbacks are never imported, so Vite emits none (WebKit
 * on every target decodes AVIF and WebP); the calico's three poses are included since it has its
 * place on the map (journey E02 S5). File names are `<name>.<width>.<format>`
 * (`scripts/journey-art.sh`).
 */
// Through the `@/` alias, not `/src/…`: a root-absolute glob is read from Vite's root, which is
// `web-extension/` in the keeper web extension's build, and would find no art there.
const FILES = import.meta.glob<string>(
  ["@/assets/graph-journey/*.avif", "@/assets/graph-journey/*.webp"],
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

/**
 * Whether to skip AVIF and render the shipped WebP art directly.
 *
 * WebKitGTK 2.54+'s AVIF decoder (`libavif`/`dav1d`) leaks the decoded buffer on
 * glibc `[heap]` every time `MemoryPressureHandler` (30 s poll) discards and
 * re-decodes visible AVIF images (~24 MiB per cycle until the 16 GB process kill
 * threshold). WebP releases decoded buffers cleanly under the same purges, so
 * Linux desktop builds omit AVIF sources and serve the bundled WebP variants.
 */
export function preferWebpArt(): boolean {
  return platformStore.getState().desktop?.chord === "linux";
}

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
  return { avif: preferWebpArt() ? "" : srcset("avif"), webp: srcset("webp"), fallback };
}

const preloaded = new Set<string>();

/**
 * Start fetching a landscape before the person travels to it (RJ/AD-9 delivery): its widest AVIF
 * (or widest WebP on Linux desktop, where WebKitGTK's AVIF decoder leaks under memory pressure).
 */
export function preloadArt(name: string): void {
  const format: ArtFormat = preferWebpArt() ? "webp" : "avif";
  const key = `${format}:${name}`;
  if (preloaded.has(key) || typeof Image === "undefined") return;
  const variants = BY_NAME.get(name)?.filter((variant) => variant.format === format);
  const widest = variants?.[variants.length - 1];
  if (widest === undefined) return;
  preloaded.add(key);
  const image = new Image();
  image.decoding = "async";
  image.src = widest.url;
}
