import { useEffect } from "react";
import { editCounts, followEdits } from "@/lib/close-edits";
import { logFailure } from "@/lib/failure";
import { windowReportEdits } from "@/lib/ipc/client";

/** Send the initial zero too. Serialize changes so an old reply cannot clear a newer edit. */
export function useCloseReport() {
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let last: ReturnType<typeof editCounts> | undefined;
    let pending = Promise.resolve();
    const report = () => {
      const counts = editCounts();
      if (last?.files === counts.files && last.drafts === counts.drafts) return;
      last = counts;
      pending = pending
        .then(() => windowReportEdits(counts.files, counts.drafts))
        .catch((error) => {
          last = undefined;
          logFailure("window.reportEdits")(error);
        });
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
      scheduled = false;
      stop();
    };
  }, []);
}
