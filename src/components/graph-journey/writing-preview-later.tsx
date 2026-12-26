import { type ComponentProps, useEffect, useState, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import type { Atlas } from "./atlas";
import { pressedPart } from "./pressed";
import type { Finder } from "./use-finder";
import type { rowCounts, WritingPreview } from "./writing-preview";

export const PREVIEW = pressedPart("the preview", () => import("./writing-preview"));
const failed = logFailure("journey.previewLoad");

function afterPaint(run: () => void) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const frame = requestAnimationFrame(() => {
    timer = setTimeout(run);
  });
  return () => {
    cancelAnimationFrame(frame);
    clearTimeout(timer);
  };
}

/** Only a wide map with a row to show mounts this. The list draws first and
 * still works when the preview cannot load. */
export function LaterWritingPreview(props: ComponentProps<typeof WritingPreview>) {
  const Preview = useSyncExternalStore(PREVIEW.subscribe, PREVIEW.get);
  useEffect(() => {
    if (!PREVIEW.get()) return afterPaint(() => void PREVIEW.load().catch(failed));
  }, []);
  return Preview && <Preview.WritingPreview {...props} />;
}

/** Even with a warm preview chunk, let a newly arrived page paint before
 * asking the replica. A late answer cannot replace a new filter's counts. */
export function useRowLinks(atlas: Atlas | null, { hits, first, slow }: Finder["results"]) {
  const [counts, show] = useState<Awaited<ReturnType<typeof rowCounts>>>();
  useEffect(() => {
    if (!atlas || !first || slow.length || !hits.some((hit) => hit.node.kind !== "Collection"))
      return;
    let live = true;
    const cancel = afterPaint(async () => {
      try {
        if (!PREVIEW.get()) await PREVIEW.load();
        if (!live) return;
        const answer = await PREVIEW.get()?.rowCounts(atlas, first, hits);
        if (live) show(answer);
      } catch (error) {
        failed(error);
        if (live) show({ first, unavailable: true, button: () => null });
      }
    });
    return () => {
      live = false;
      cancel();
    };
  }, [atlas, hits, first, slow.length]);
  return atlas && counts?.first === first ? counts : undefined;
}
