import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { somethingWaits } from "@/lib/keeperbook/waits";

/**
 * Pages drawn without a connection in an earlier run are sent though nobody opens Keeperbook in this one. Nothing of
 * Keeperbook is loaded unless something waits; from its first use on it looks after that itself (`keep-sending.ts`).
 */
export function useKeeperbookWaiting(): void {
  useEffect(() => {
    somethingWaits()
      .then(async (waits) => {
        if (!waits) return;
        const { keepSending } = await import("@/components/keeperbook/keep-sending");
        keepSending();
      })
      .catch(logFailure("keeperbook.waiting"));
  }, []);
}
