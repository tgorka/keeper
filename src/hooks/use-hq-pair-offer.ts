import { type RefObject, useEffect, useRef } from "react";
import { logFailure } from "@/lib/failure";
import { hqStatusSubscribe, hqStatusUnsubscribe, listenHqPairOffer } from "@/lib/ipc/client";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { wizardStore } from "@/lib/stores/wizard";

/** Whether a link waits already: one that started keeper came before anything listened. */
async function offerWaits(): Promise<boolean> {
  let answer: (waits: boolean) => void = () => {};
  const first = new Promise<boolean>((resolve) => {
    answer = resolve;
  });
  const id = await hqStatusSubscribe((status) => answer(status.offer !== null));
  const waits = await first;
  await hqStatusUnsubscribe(id);
  return waits;
}

/**
 * A scanned pairing QR opened keeper (`keeper://agents/pair`): Rust checked and kept the
 * link, and Settings › Agents server asks the person to confirm it. This only opens that
 * section; the offer itself arrives in the section's status stream.
 *
 * The first-run setup would lie in front of it, so it steps aside for this session and is
 * back at the next start if nothing was paired. Not while bridges are being connected.
 *
 * Answers whether it asked, for a setup that has not begun yet.
 */
export function useHqPairOffer(): RefObject<boolean> {
  const asked = useRef(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const ask = () => {
      asked.current = true;
      settingsUiStore.getState().revealSection("agents-server");
      primaryViewStore.getState().setView("settings");
      const { active, step, finish } = wizardStore.getState();
      if (active && step !== "discovery") finish();
    };
    void listenHqPairOffer(ask)
      .then(async (fn) => {
        if (cancelled) {
          fn();
          return;
        }
        unlisten = fn;
        if ((await offerWaits()) && !cancelled) ask();
      })
      .catch(logFailure("hq.listenPairOffer"));
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
  return asked;
}
