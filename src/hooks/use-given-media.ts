import { useCallback } from "react";
import { releaseMediaElement } from "@/components/notes/editor/media-playback";
import { giveMedia } from "@/lib/playable-media";

/** The `ref` of an `<audio>` or a `<video>` that plays `src`; the element has no `src` of its own (`giveMedia`). */
export function useGivenMedia(src: string) {
  return useCallback(
    (element: HTMLMediaElement | null) => {
      if (element === null) return;
      const letGo = giveMedia(element, src);
      return () => {
        letGo();
        releaseMediaElement(element);
      };
    },
    [src],
  );
}
