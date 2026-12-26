import { useEffect } from "react";
import { editCounts, followEdits } from "@/lib/close-edits";
import { logFailure } from "@/lib/failure";
import { windowReportEdits } from "@/lib/ipc/client";

/** Include the initial zero. A failed report gets one retry unless a newer one replaces it. */
export function useCloseReport() {
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let last: ReturnType<typeof editCounts> | undefined;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    let pending = Promise.resolve();
    const send = (counts: ReturnType<typeof editCounts>, again: boolean) => {
      pending = pending.then(async () => {
        if (stopped) return;
        try {
          await windowReportEdits(counts.files, counts.drafts, counts.kinds);
        } catch (error) {
          logFailure("window.reportEdits")(error);
          if (stopped || last !== counts) return;
          if (again) retry = setTimeout(() => send(counts, false), 250);
          else last = undefined;
        }
      });
    };
    const report = () => {
      const counts = editCounts();
      if (
        last?.files === counts.files &&
        last.drafts === counts.drafts &&
        last.kinds.join() === counts.kinds.join()
      )
        return;
      clearTimeout(retry);
      last = counts;
      send(counts, true);
    };
    report();
    // A single render may move text from a composer into kept drafts.
    // Never send the transient zero between its two layout effects.
    let scheduled = false;
    const stop = followEdits(() => {
      if (scheduled) return;
      scheduled = true;
      queueMicrotask(() => {
        if (scheduled) report();
        scheduled = false;
      });
    });
    return () => {
      stopped = true;
      clearTimeout(retry);
      scheduled = false;
      stop();
    };
  }, []);
}
