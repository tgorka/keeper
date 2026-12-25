import type { PageTemplate } from "../types";

/** A small picture of the top of a page. */
export interface Thumbnail {
  readonly image: Blob;
  /** The paper it is written on, for the words below the picture. */
  readonly template: PageTemplate;
  /** Whether everything on it was at hand; a picture may still be on its way to this device. */
  readonly whole: boolean;
}

export interface ThumbnailOrder {
  /** Names the page, its revision and the theme: the same key is the same picture. */
  readonly key: string;
  readonly draw: (signal: AbortSignal) => Promise<Thumbnail | null>;
}

/**
 * Where thumbnails are made: a few at a time, the latest wish first, none that nobody waits for any more. It
 * keeps the finished ones in memory up to a bound. They are not kept on disk: the page's text is on this device
 * anyway and drawing it takes milliseconds, while a stored picture of a private page would outlive a sign-out.
 */
export interface ThumbnailStudio {
  /** The finished picture, at once. */
  peek(key: string): Thumbnail | null;
  /** `null` when the page's text is not on this device. Rejects with the signal's reason once it is aborted. */
  order(order: ThumbnailOrder, signal: AbortSignal): Promise<Thumbnail | null>;
}

export interface StudioLimits {
  readonly atOnce: number;
  /** Bytes of encoded pictures kept in memory. */
  readonly bytes: number;
}

export const STUDIO_LIMITS: StudioLimits = { atOnce: 2, bytes: 24 * 1024 * 1024 };

interface Waiting {
  readonly signal: AbortSignal;
  readonly run: () => Promise<void>;
}

export function createThumbnailStudio(limits: StudioLimits = STUDIO_LIMITS): ThumbnailStudio {
  /** Oldest use first. */
  const kept = new Map<string, Thumbnail>();
  let bytes = 0;
  let busy = 0;
  const waiting: Waiting[] = [];

  const peek = (key: string): Thumbnail | null => {
    const found = kept.get(key);
    if (found === undefined) {
      return null;
    }
    kept.delete(key);
    kept.set(key, found);
    return found;
  };

  const forget = (key: string) => {
    const found = kept.get(key);
    if (found !== undefined) {
      kept.delete(key);
      bytes -= found.image.size;
    }
  };

  const keep = (key: string, thumbnail: Thumbnail) => {
    forget(key);
    kept.set(key, thumbnail);
    bytes += thumbnail.image.size;
    for (const oldest of kept.keys()) {
      if (bytes <= limits.bytes || oldest === key) {
        break;
      }
      forget(oldest);
    }
  };

  const next = () => {
    while (busy < limits.atOnce) {
      // What was asked for last is what the person looks at now.
      const job = waiting.pop();
      if (job === undefined) {
        return;
      }
      if (job.signal.aborted) {
        continue;
      }
      busy += 1;
      void job.run().finally(() => {
        busy -= 1;
        next();
      });
    }
  };

  return {
    peek,
    order: ({ key, draw }, signal) =>
      new Promise((resolve, reject) => {
        if (signal.aborted) {
          reject(signal.reason);
          return;
        }
        const done = peek(key);
        if (done?.whole) {
          resolve(done);
          return;
        }
        signal.addEventListener("abort", () => reject(signal.reason), { once: true });
        waiting.push({
          signal,
          run: async () => {
            try {
              const thumbnail = await draw(signal);
              if (thumbnail !== null) {
                keep(key, thumbnail);
              }
              resolve(thumbnail);
            } catch (error) {
              reject(error);
            }
          },
        });
        next();
      }),
  };
}
