/**
 * Small pictures of pages, drawn on this device from the page's text. The text is read as data (KB/AD-10): nothing in
 * it runs, and nothing is loaded but pictures that lie on this device already, which the caller hands over.
 */
import { logFailure } from "@/lib/failure";
import { parsePage } from "../format";
import type { PaperTheme } from "../page-style";
import { PAGE_WIDTH } from "../types";
import { drawPage } from "./draw";
import { idle, pace } from "./pace";
import type { Thumbnail } from "./studio";
import { topOfPage } from "./top-of-page";

export {
  createThumbnailStudio,
  type Thumbnail,
  type ThumbnailOrder,
  type ThumbnailStudio,
} from "./studio";

/** Widths a thumbnail is drawn at, in device pixels: a few, so that a window that is resized redraws little. */
const WIDTHS = [240, 330, 480, 660] as const;
/** Height of what a thumbnail shows, as a part of the page's width. */
const CROP = 2 / 3;

/** The width to draw at for a tile of `cssWidth` on a screen of this density. */
export function thumbnailWidth(cssWidth: number, density: number): number {
  return WIDTHS.find((width) => width >= cssWidth * density) ?? WIDTHS[WIDTHS.length - 1];
}

export interface ThumbnailSource {
  /** The page's text, `null` while it is not on this device. */
  readonly text: () => Promise<string | null>;
  /** A picture of the page that is on this device, else `null`. */
  readonly picture: (src: string) => Promise<Blob | null>;
}

export type DrawThumbnail = (
  source: ThumbnailSource,
  theme: PaperTheme,
  /** One of {@link thumbnailWidth}'s answers. */
  width: number,
  signal: AbortSignal,
) => Promise<Thumbnail | null>;

/** Page units on paper: a pen of 2.4 units would be half a pixel on the shelf and could not be read. */
const FINEST = 2.8;

function widthOf(text: string): number {
  return Number(/<main\b[^>]*\bwidth:(\d{3,5})px/.exec(text)?.[1] ?? PAGE_WIDTH);
}

/** Answers `null` when the page's text is not here. Works in slices while the window is idle. */
export const drawThumbnail: DrawThumbnail = async (source, theme, width, signal) => {
  const text = await source.text();
  signal.throwIfAborted();
  if (text === null) {
    return null;
  }
  await idle();
  signal.throwIfAborted();
  const doc = parsePage(topOfPage(text, widthOf(text) * CROP));
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = Math.round(width * CROP);
  const ctx = canvas.getContext("2d", { alpha: false });
  if (ctx === null) {
    throw new Error("no canvas to draw a thumbnail on");
  }
  const scale = width / doc.meta.width;
  ctx.scale(scale, scale);
  const whole = await drawPage(ctx, doc, {
    theme,
    height: doc.meta.width * CROP,
    finest: (FINEST * doc.meta.width) / PAGE_WIDTH,
    picture: async (src) => {
      try {
        const blob = await source.picture(src);
        return blob === null ? null : await createImageBitmap(blob);
      } catch (error) {
        logFailure("keeperbook.thumbnailPicture")(error);
        return null;
      }
    },
    pace: pace(signal),
  });
  const image = await new Promise<Blob | null>((resolve) =>
    canvas.toBlob(resolve, "image/webp", 0.9),
  );
  // Gives the pixels back now rather than at the next collection.
  canvas.width = 0;
  if (image === null) {
    throw new Error("a thumbnail could not be encoded");
  }
  return { image, template: doc.meta.template, whole };
};
