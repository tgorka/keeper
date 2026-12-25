import { type ComponentProps, useEffect, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import { pressedPart } from "./pressed";
import type { WritingPreview } from "./writing-preview";

export const PREVIEW = pressedPart("the preview", () =>
  import("./writing-preview").then((module) => module.WritingPreview),
);
const failed = logFailure("journey.previewLoad");

/** Only a wide map with a row to show mounts this. The list draws first and
 * still works when the preview cannot load. */
export function LaterWritingPreview(props: ComponentProps<typeof WritingPreview>) {
  const Preview = useSyncExternalStore(PREVIEW.subscribe, PREVIEW.get);
  useEffect(() => {
    if (PREVIEW.get()) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(() => void PREVIEW.load().catch(failed));
    });
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, []);
  return Preview && <Preview {...props} />;
}
