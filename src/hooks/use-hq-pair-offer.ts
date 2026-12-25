import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { listenHqPairOffer } from "@/lib/ipc/client";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { wizardStore } from "@/lib/stores/wizard";

/**
 * A scanned pairing QR opened keeper (`keeper://agents/pair`): Rust checked and kept the
 * link, and Settings › Agents server asks the person to confirm it. This only opens that
 * section; the offer itself arrives in the section's status stream.
 *
 * The first-run setup would lie in front of it, so it steps aside for this session and is
 * back at the next start if nothing was paired. Not while bridges are being connected.
 */
export function useHqPairOffer(): void {
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listenHqPairOffer(() => {
      settingsUiStore.getState().revealSection("agents-server");
      primaryViewStore.getState().setView("settings");
      const { active, step, finish } = wizardStore.getState();
      if (active && step !== "discovery") finish();
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(logFailure("hq.listenPairOffer"));
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}
