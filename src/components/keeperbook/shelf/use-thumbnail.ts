import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { PaperTheme } from "@/lib/keeperbook/page-style";
import type { PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import {
  createThumbnailStudio,
  type DrawThumbnail,
  type Thumbnail,
  thumbnailWidth,
} from "@/lib/keeperbook/thumbnail";

/** One for the window: thumbnails stay while a page is open over the shelf. */
const studio = createThumbnailStudio();

const keyOf = (page: PageEntry, theme: PaperTheme, width: number) =>
  JSON.stringify([page.server, page.domain, page.drive, page.id, page.revision, theme, width]);

/**
 * What is measured and watched for a picture: its tile. The browser skips the inside of a tile that is out of sight,
 * and asking there would make it lay out every one.
 */
const tileOf = (picture: Element): Element => picture.closest("li") ?? picture;

/** Calls `onNear` when `element` comes into sight or close to it, and `onGone` when it leaves. */
function watchNear(element: Element, onNear: () => void, onGone: () => void): () => void {
  if (typeof IntersectionObserver === "undefined") {
    onNear();
    return onGone;
  }
  const observer = new IntersectionObserver(
    (entries) => (entries[entries.length - 1].isIntersecting ? onNear() : onGone()),
    // The margin counts only for the box that scrolls, not for one around it.
    { root: element.closest("main"), rootMargin: "240px 0px" },
  );
  observer.observe(element);
  return () => {
    observer.disconnect();
    onGone();
  };
}

export interface ShownThumbnail {
  /** Address of the picture; the one before stays until the next is drawn. */
  readonly url: string | null;
  readonly thumbnail: Thumbnail | null;
  /** The page's text is not on this device. */
  readonly missing: boolean;
}

/** The page's thumbnail, drawn once `target` comes into sight and dropped when it leaves before. */
export function useThumbnail(
  target: RefObject<Element | null>,
  shelf: Shelf,
  page: PageEntry,
  theme: PaperTheme,
  draw: DrawThumbnail,
): ShownThumbnail {
  const [width, setWidth] = useState<number | null>(null);
  const [thumbnail, setThumbnail] = useState<Thumbnail | null>(null);
  const [missing, setMissing] = useState(false);
  const [url, setUrl] = useState<string | null>(null);
  const latest = useRef(page);
  latest.current = page;
  const key = keyOf(page, theme, width ?? 0);

  // Before the first paint: what was drawn already is there at once.
  useLayoutEffect(() => {
    if (target.current === null) {
      return;
    }
    const next = thumbnailWidth(tileOf(target.current).clientWidth, window.devicePixelRatio);
    setWidth(next);
    setThumbnail((shown) => shown ?? studio.peek(keyOf(latest.current, theme, next)));
  }, [target, theme]);

  useEffect(() => {
    const element = target.current;
    if (element === null || width === null) {
      return;
    }
    const current = latest.current;
    const source = {
      text: () => shelf.pageText(current),
      picture: async (src: string) => (await shelf.pageImage?.(current, src)) ?? null,
    };
    let waiting: AbortController | null = null;
    let near = false;
    let whole = false;
    const order = () => {
      if (!near || waiting !== null || whole) {
        return;
      }
      const gone = new AbortController();
      waiting = gone;
      studio
        .order({ key, draw: (signal) => draw(source, theme, width, signal) }, gone.signal)
        .then((next) => {
          if (gone.signal.aborted) {
            return;
          }
          waiting = null;
          whole = next?.whole === true;
          setMissing(next === null);
          if (next !== null) {
            setThumbnail(next);
          }
        })
        .catch((error: unknown) => {
          if (!gone.signal.aborted) {
            waiting = null;
            logFailure("keeperbook.thumbnail")(error);
          }
        });
    };
    const stopWatching = watchNear(
      tileOf(element),
      () => {
        near = true;
        order();
      },
      () => {
        near = false;
        waiting?.abort();
        waiting = null;
      },
    );
    // A change on the shelf may have brought what was missing.
    const stopListening = shelf.subscribe(order);
    return () => {
      stopListening();
      stopWatching();
    };
  }, [target, key, shelf, theme, width, draw]);

  useEffect(() => {
    if (thumbnail === null) {
      return;
    }
    const address = URL.createObjectURL(thumbnail.image);
    setUrl(address);
    return () => URL.revokeObjectURL(address);
  }, [thumbnail]);

  return { url, thumbnail, missing };
}
